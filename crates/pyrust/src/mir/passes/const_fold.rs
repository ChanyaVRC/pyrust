//! Direct SSA constant folding pass (`mir_const_fold`).
//!
//! Because every [`Val`] in SSA MIR has a single defining operation, constant
//! folding is a single RPO scan over basic blocks with zero ad-hoc register
//! invalidation.  Delegates arithmetic/unary evaluation to canonical
//! `pyrust_core::NumericOps` via [`eval_mir_binop`] / [`eval_mir_unary`],
//! preserving exact `i64` -> `BigInt` overflow promotion (`#421`).

use smallvec::SmallVec;

use crate::value::Value;

use super::super::ir::{
    BlockId, MirFn, MirOp, eval_mir_binop, eval_mir_unary, infer_mir_types, is_mir_pure_const,
};
use super::str_method_fold::{
    compute_local_bound_vals, eval_mir_str_method, foldable_str_method_call,
    has_foldable_str_method_call,
};
use super::{MirPipelineCtx, compute_rpo};

/// Fold `MirOp::BinOp`, `MirOp::UnaryOp`, pure `str` `CallMethod` calls, and
/// constant `MirOp::BuildTuple` whose SSA operands are defined by `MirOp::Const`.
#[allow(dead_code)]
pub fn mir_const_fold(func: &mut MirFn) {
    if func.blocks.is_empty() || func.next_val == 0 {
        return;
    }
    if func.blocks.len() == 1 {
        let entry = [func.entry];
        run_const_fold_rpo(func, &entry);
    } else {
        let rpo = compute_rpo(func);
        run_const_fold_rpo(func, &rpo);
    }
    infer_mir_types(func);
}

/// Internal constant-folding pass reusing cached RPO order from
/// [`MirPipelineCtx`]. Returns `true` if any instruction was folded.
pub(super) fn run_const_fold_with_ctx(func: &mut MirFn, ctx: &mut MirPipelineCtx) -> bool {
    if func.blocks.is_empty() || func.next_val == 0 {
        return false;
    }
    if func.blocks.len() == 1 {
        let entry = [func.entry];
        return run_const_fold_rpo(func, &entry);
    }
    let rpo = ctx.rpo(func);
    run_const_fold_rpo(func, rpo)
}

fn run_const_fold_rpo(func: &mut MirFn, rpo: &[BlockId]) -> bool {
    let nvals = func.next_val as usize;
    let has_build_tuple = func.blocks.iter().any(|block| {
        block
            .instrs
            .iter()
            .any(|inst| matches!(inst.op, MirOp::BuildTuple(_)))
    });
    let use_count: Vec<u32> = if has_build_tuple {
        let mut counts = vec![0u32; nvals];
        for block in &func.blocks {
            for inst in &block.instrs {
                inst.for_each_use(|u| counts[u.0 as usize] += 1);
            }
            block.term.for_each_use(|u| counts[u.0 as usize] += 1);
        }
        counts
    } else {
        Vec::new()
    };

    let local_bound: Vec<bool> = if has_foldable_str_method_call(func) {
        compute_local_bound_vals(func)
    } else {
        Vec::new()
    };
    let mut known_const: Vec<Option<Value>> = vec![None; nvals];
    let mut direct_const: Vec<bool> = vec![false; nvals];
    let mut changed = false;

    // Seed with existing `MirOp::Const` definitions in RPO order so chains like
    // `(1 + 2) * (3 + 4)` or `("a".upper(), "b".upper())` fold completely in a
    // single linear pass.
    let names = &func.names;
    let blocks = &mut func.blocks;
    for &bb in rpo {
        let block = &mut blocks[bb.0 as usize];
        for inst in &mut block.instrs {
            match &inst.op {
                MirOp::Const(v) if is_mir_pure_const(v) => {
                    if let Some(def) = inst.def {
                        known_const[def.0 as usize] = Some(v.clone());
                        direct_const[def.0 as usize] = true;
                    }
                }
                MirOp::Copy(src) => {
                    if let (Some(def), Some(v)) = (inst.def, known_const[src.0 as usize].clone()) {
                        known_const[def.0 as usize] = Some(v);
                    }
                }
                MirOp::BinOp {
                    op,
                    lhs,
                    rhs,
                    is_inplace: _,
                } => {
                    if let (Some(def), Some(lv), Some(rv)) = (
                        inst.def,
                        &known_const[lhs.0 as usize],
                        &known_const[rhs.0 as usize],
                    ) && let Some(folded) = eval_mir_binop(lv, *op, rv)
                        && is_mir_pure_const(&folded)
                    {
                        inst.op = MirOp::Const(folded.clone());
                        known_const[def.0 as usize] = Some(folded);
                        direct_const[def.0 as usize] = true;
                        changed = true;
                    }
                }
                MirOp::UnaryOp { op, arg } => {
                    if let (Some(def), Some(av)) = (inst.def, &known_const[arg.0 as usize])
                        && let Some(folded) = eval_mir_unary(*op, av)
                        && is_mir_pure_const(&folded)
                    {
                        inst.op = MirOp::Const(folded.clone());
                        known_const[def.0 as usize] = Some(folded);
                        direct_const[def.0 as usize] = true;
                        changed = true;
                    }
                }
                MirOp::BuildTuple(elems) => {
                    // Only fold literal constant tuples whose elements are
                    // single-use direct constants (not named locals like
                    // `a = 10; b = "hi"; return a, b`) so `co_consts` matches
                    // CPython's peephole tuple-constant folding exactly.
                    if let Some(def) = inst.def
                        && (1..=16).contains(&elems.len())
                        && elems.iter().all(|e| {
                            direct_const[e.0 as usize]
                                && use_count[e.0 as usize] == 1
                                && known_const[e.0 as usize].is_some()
                        })
                    {
                        let vals: Vec<Value> = elems
                            .iter()
                            .map(|e| known_const[e.0 as usize].clone().unwrap())
                            .collect();
                        let tuple_val = Value::tuple(vals);
                        inst.op = MirOp::Const(tuple_val.clone());
                        known_const[def.0 as usize] = Some(tuple_val);
                        direct_const[def.0 as usize] = true;
                        changed = true;
                    }
                }
                MirOp::SideEffectInsn { insn, uses, defs } => {
                    if !local_bound.is_empty()
                        && let Some(def) = inst.def
                        && defs.len() == 1
                        && defs[0] == def
                        && let Some((method, nargs)) = foldable_str_method_call(insn, names)
                        && uses.len() == 1 + nargs
                        && uses.iter().all(|u| !local_bound[u.0 as usize])
                        && let Some(obj_val) = &known_const[uses[0].0 as usize]
                        && obj_val.as_str().is_some()
                    {
                        let mut arg_vals: SmallVec<[Value; 4]> = SmallVec::with_capacity(nargs);
                        let mut all_const = true;
                        for u in &uses[1..] {
                            if let Some(av) = &known_const[u.0 as usize] {
                                arg_vals.push(av.clone());
                            } else {
                                all_const = false;
                                break;
                            }
                        }
                        if all_const
                            && let Some(folded) = eval_mir_str_method(method, obj_val, &arg_vals)
                            && is_mir_pure_const(&folded)
                        {
                            inst.op = MirOp::Const(folded.clone());
                            known_const[def.0 as usize] = Some(folded);
                            direct_const[def.0 as usize] = true;
                            changed = true;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    changed
}
