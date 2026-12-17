// ─── Constant tuple folding ────────────────────────────────────────────────────

use crate::bytecode::{Insn, InsnDesc};
use crate::optimizer::control_flow::{BytecodeCtx, SourceLocs, compact_with_locs};
use crate::optimizer::register_analysis::temp_reg_live_from_cfg;
use crate::value::Value;

/// Fold a sequence of `LoadConst` instructions feeding a `BuildTuple` into a
/// single `LoadConst` pointing to a pre-built tuple constant.
///
/// ## Pattern
///
/// ```text
/// LoadConst(base+0, c0)
/// LoadConst(base+1, c1)
/// ...
/// LoadConst(base+n-1, c_{n-1})
/// BuildTuple(dst, base, n)
/// ```
/// → replaced with a single `LoadConst(dst, tuple_pool_idx)` where
///   `consts[tuple_pool_idx]` is `Value::tuple([consts[c0], ..., consts[c_{n-1}]])`.
///
/// ## Guards
///
/// - Only `BuildTuple`, not `BuildList` (lists are mutable, tuples are immutable
///   constants and safe to deduplicate).
/// - `n >= 1 && n <= 16` — avoids unbounded look-back.
/// - All `base+j >= num_locals` — the element registers must be temporaries, not
///   named locals that could have been written by non-`LoadConst` instructions.
/// - `insns[i-n .. i]` are exactly `LoadConst(base+j, c_j)` for j in 0..n — the
///   look-back must be a perfect, contiguous, in-order match.
/// - Every deleted `LoadConst(base+j, c_j)` is verified dead after the
///   `BuildTuple` (including along back-edges and active exception handlers),
///   or overwritten by `dst == base+j`; live element loads are preserved.
pub(in crate::optimizer) fn pass_fold_const_tuple(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &[InsnDesc],
    num_locals: u32,
    consts: &mut Vec<Value>,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    let n = insns.len();
    if n < 2
        || !insns
            .iter()
            .any(|insn| matches!(insn, Insn::BuildTuple(_, _, argc) if (1..=16).contains(argc)))
    {
        return insns;
    }
    let mut transformed = insns;
    let mut keep = vec![true; n];
    // None of the instructions removed/replaced by a fold may be an incoming
    // jump target.  A one-element tuple whose element is a ternary is the
    // minimal counterexample: the then arm jumps directly over the else-arm's
    // LoadConst to the shared BuildTuple.  Folding the adjacent else constant
    // there would force `(else_value,)` onto both paths.
    let (is_jump_target, _, handler_stacks) = ctx.jump_targets_and_except_stacks(&transformed);
    let mut dropped_any = false;

    let mut i = 0;
    while i < n {
        if let Insn::BuildTuple(dst, base, argc) = transformed[i] {
            let argc = argc as usize;
            if (1..=16).contains(&argc)
                && i >= argc
                && !(i - argc..=i).any(|idx| is_jump_target[idx])
            {
                // Check that insns[i-argc .. i] are LoadConst(base+j, c_j) for j in 0..argc
                // and that all base+j >= num_locals.
                let mut all_match = true;
                let mut c_indices: Vec<u16> = Vec::with_capacity(argc);
                for j in 0..argc {
                    let slot = i - argc + j;
                    match transformed[slot] {
                        Insn::LoadConst(reg, c_idx)
                            if reg == base + j as u32 && reg >= num_locals =>
                        {
                            c_indices.push(c_idx);
                        }
                        _ => {
                            all_match = false;
                            break;
                        }
                    }
                }

                if all_match {
                    // Build the tuple value from the pooled constants.
                    let elems: Vec<Value> = c_indices
                        .iter()
                        .map(|&ci| consts[ci as usize].clone())
                        .collect();
                    let tuple_val = Value::tuple(elems);

                    // Intern the tuple in the const pool (always append — tuples are
                    // not deduplicated by intern_const_in_pool which only handles
                    // scalars, and identity equality on tuples is object-level).
                    if consts.len() < u16::MAX as usize {
                        // Only drop each element `LoadConst(base+j, _)` when
                        // its register is provably dead after `BuildTuple` (or
                        // overwritten by `LoadConst(dst, new_idx)` itself).
                        let mut can_drop = [false; 16];
                        for (j, drop_slot) in can_drop.iter_mut().take(argc).enumerate() {
                            let reg = base + j as u32;
                            *drop_slot = reg == dst
                                || !temp_reg_live_from_cfg(
                                    &transformed,
                                    descs,
                                    Some(&keep),
                                    handler_stacks,
                                    i + 1,
                                    reg,
                                );
                        }

                        let new_idx =
                            u16::try_from(consts.len()).expect("constant-pool limit checked above");
                        consts.push(tuple_val);

                        // Mark dead LoadConst predecessors as removed; keep any
                        // element register that remains live after BuildTuple.
                        for (j, &drop_slot) in can_drop.iter().take(argc).enumerate() {
                            if drop_slot {
                                keep[i - argc + j] = false;
                                dropped_any = true;
                            }
                        }
                        // Replace BuildTuple with LoadConst(dst, new_idx).
                        transformed[i] = Insn::LoadConst(dst, new_idx);
                        locs.clear_col(i);
                    }
                }
            }
        }
        i += 1;
    }
    if !dropped_any {
        return transformed;
    }
    let out = compact_with_locs(transformed, locs, &keep);
    ctx.invalidate_cfg();
    out
}
