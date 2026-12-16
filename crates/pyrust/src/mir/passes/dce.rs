//! Dead SSA instruction, dead block-parameter, and unreachable-block
//! elimination (`mir_dce`).
//!
//! Removes any pure, proven non-raising `MirInst` whose `def` has zero uses in
//! the SSA use-def graph (iterating to fixpoint to catch cascading dead chains),
//! strips unused block parameters, and compacts unreachable basic blocks.

use smallvec::SmallVec;

use super::super::ir::{
    BlockId, MirFn, MirOp, MirType, Val, is_proven_non_raising_binop, is_proven_non_raising_unary,
};
use super::{MirPipelineCtx, prune_unreachable_blocks};

/// True when `op` is pure, non-reentrant, and incapable of raising an exception
/// so removing it when its `def` has 0 uses preserves exact Python semantics.
fn is_pure_removable_op(op: &MirOp, types: &[MirType]) -> bool {
    match op {
        MirOp::Const(_) | MirOp::Copy(_) | MirOp::BuildTuple(_) | MirOp::BuildList(_) => true,
        MirOp::BinOp {
            op,
            lhs,
            rhs,
            is_inplace: false,
        } => {
            let lt = &types[lhs.0 as usize];
            let rt = &types[rhs.0 as usize];
            is_proven_non_raising_binop(*op, lt, rt)
        }
        MirOp::UnaryOp { op, arg } => {
            let at = &types[arg.0 as usize];
            is_proven_non_raising_unary(*op, at)
        }
        _ => false,
    }
}

/// Prune unreachable blocks, dead pure SSA instructions, and dead block params.
#[allow(dead_code)]
pub fn mir_dce(func: &mut MirFn) {
    let mut ctx = MirPipelineCtx::new();
    run_dce(func, &mut ctx);
}

/// Internal DCE pass reusing cached `val_types` and CFG reachability from
/// [`MirPipelineCtx`]. Returns `(cfg_changed, converged)`.
///
/// Deleting zero-use pure instructions and zero-use block parameters leaves the
/// inferred [`MirType`] of every surviving SSA [`Val`] unchanged, and resets
/// removed values' slots to [`MirType::Unknown`], keeping `func.val_types`
/// identical to a fresh `infer_mir_types(func)`.
pub(super) fn run_dce(func: &mut MirFn, ctx: &mut MirPipelineCtx) -> (bool, bool) {
    if func.blocks.is_empty() {
        return (false, true);
    }
    let cfg_changed = if ctx.is_cfg_pruned() {
        false
    } else {
        let pruned = prune_unreachable_blocks(func);
        if pruned {
            ctx.invalidate_cfg();
        }
        ctx.mark_cfg_pruned();
        pruned
    };
    ctx.ensure_types(func);

    let nvals = func.next_val as usize;
    if nvals == 0 {
        return (cfg_changed, true);
    }

    let mut converged = false;
    let mut removed_vals: SmallVec<[Val; 8]> = SmallVec::new();
    for _ in 0..16 {
        let mut use_count = vec![0u32; nvals];
        for block in &func.blocks {
            for inst in &block.instrs {
                inst.for_each_use(|u| use_count[u.0 as usize] += 1);
            }
            block.term.for_each_use(|u| use_count[u.0 as usize] += 1);
        }

        let mut changed = false;
        removed_vals.clear();

        // 1. Remove pure dead instructions.
        {
            let types = &func.val_types;
            for block in &mut func.blocks {
                let before = block.instrs.len();
                block.instrs.retain(|inst| {
                    if let Some(def) = inst.def
                        && use_count[def.0 as usize] == 0
                        && is_pure_removable_op(&inst.op, types)
                    {
                        removed_vals.push(def);
                        return false;
                    }
                    true
                });
                if block.instrs.len() != before {
                    changed = true;
                }
            }
        }
        for v in removed_vals.drain(..) {
            if let Some(slot) = func.val_types.get_mut(v.0 as usize) {
                *slot = MirType::Unknown;
            }
        }

        // 2. Remove unused block parameters (0 uses anywhere in instructions or
        //    terminators).
        let nb = func.blocks.len();
        let mut drop_param: Vec<Vec<bool>> = (0..nb)
            .map(|bi| {
                func.blocks[bi]
                    .params
                    .iter()
                    .map(|&p| use_count[p.0 as usize] == 0)
                    .collect()
            })
            .collect();

        // Only drop params that have 0 uses (including in outgoing edge args).
        let mut any_param_dropped = false;
        for bi in 0..nb {
            if drop_param[bi].iter().any(|&d| d) {
                any_param_dropped = true;
                let mut idx = 0usize;
                func.blocks[bi].params.retain(|&p| {
                    let keep = !drop_param[bi][idx];
                    idx += 1;
                    if !keep && let Some(slot) = func.val_types.get_mut(p.0 as usize) {
                        *slot = MirType::Unknown;
                    }
                    keep
                });
            }
        }
        if any_param_dropped {
            changed = true;
            for block in &mut func.blocks {
                block.term.for_each_edge_mut(|target: &mut BlockId, args| {
                    let ti = target.0 as usize;
                    if drop_param[ti].iter().any(|&d| d) {
                        let mut idx = 0usize;
                        args.retain(|_| {
                            let keep = !drop_param[ti][idx];
                            idx += 1;
                            keep
                        });
                    }
                });
            }
            // Clear `drop_param` reference cleanly before next iteration.
            drop_param.clear();
        }

        if !changed {
            converged = true;
            break;
        }
    }

    (cfg_changed, converged)
}
