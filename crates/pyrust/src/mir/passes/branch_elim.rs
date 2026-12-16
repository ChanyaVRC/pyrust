//! Constant and redundant branch elimination (`mir_const_branch_elim`).
//!
//! Replaces any `Terminator::Branch` whose condition is a compile-time constant
//! (or whose `then` and `else` edges are identical and whose condition is a
//! pure primitive) with an unconditional `Terminator::Jump`, pruning any blocks
//! that become unreachable.

use super::super::ir::{MirFn, Terminator, mir_const_truthy};
use super::{MirPipelineCtx, prune_unreachable_blocks};

/// Simplify constant and degenerate conditional branches and prune unreachable
/// blocks.
#[allow(dead_code)]
pub fn mir_const_branch_elim(func: &mut MirFn) {
    if func.blocks.is_empty() {
        return;
    }
    let mut ctx = MirPipelineCtx::new();
    ctx.ensure_types(func);
    run_const_branch_elim(func, &mut ctx);
}

/// Internal constant-branch-elimination pass using cached `val_types` from
/// [`MirPipelineCtx`]. Returns `true` if any branch was simplified (and
/// unreachable blocks were pruned).
pub(super) fn run_const_branch_elim(func: &mut MirFn, ctx: &mut MirPipelineCtx) -> bool {
    if func.blocks.is_empty() {
        return false;
    }
    let has_branch = func
        .blocks
        .iter()
        .any(|block| matches!(block.term, Terminator::Branch { .. }));
    if !has_branch {
        return false;
    }

    ctx.ensure_types(func);
    let types = &func.val_types;
    let mut changed = false;

    for block in &mut func.blocks {
        if let Terminator::Branch {
            cond,
            then_bb,
            then_args,
            else_bb,
            else_args,
        } = &block.term
        {
            let cond_ty = &types[cond.0 as usize];
            if let Some(const_val) = cond_ty.as_const()
                && let Some(taken) = mir_const_truthy(const_val)
            {
                let (target, args) = if taken {
                    (*then_bb, then_args.clone())
                } else {
                    (*else_bb, else_args.clone())
                };
                block.term = Terminator::Jump { target, args };
                changed = true;
            } else if then_bb == else_bb
                && then_args == else_args
                && cond_ty.is_pure_truthy_primitive()
            {
                block.term = Terminator::Jump {
                    target: *then_bb,
                    args: then_args.clone(),
                };
                changed = true;
            }
        }
    }

    if changed {
        prune_unreachable_blocks(func);
    }
    changed
}
