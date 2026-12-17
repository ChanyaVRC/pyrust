// ─── Peephole fusion for global unary builtins & `isinstance` (#4163) ────────

use crate::bytecode::{Insn, InsnDesc};

use super::compaction::{SourceLocs, compact_with_locs_and_exc_table};
use super::ctx::BytecodeCtx;
use super::fusion_common::{
    compute_fusion_escaping_temps, fusion_has_dynamic_except_bail, fusion_interior_ok,
    fusion_jump_targets, fusion_temp_dead_after,
};
use super::insn_jump_off;

#[inline]
fn unary_builtin_expected_tag(name: &str) -> Option<u8> {
    match name {
        "abs" => Some(Insn::UNARY_BUILTIN_ABS),
        "len" => Some(Insn::UNARY_BUILTIN_LEN),
        "id" => Some(Insn::UNARY_BUILTIN_ID),
        "bool" => Some(Insn::UNARY_BUILTIN_BOOL),
        "ord" => Some(Insn::UNARY_BUILTIN_ORD),
        "chr" => Some(Insn::UNARY_BUILTIN_CHR),
        "str" => Some(Insn::UNARY_BUILTIN_STR),
        "set" => Some(Insn::UNARY_BUILTIN_SET),
        _ => None,
    }
}

/// Fuse global unary builtin calls (`abs`, `len`, `id`, `bool`, `ord`, `chr`,
/// `str`, `set`) into [`Insn::CallGlobalUnary`] and global `isinstance(x, T0)`
/// / `isinstance(x, (T0, T1))` calls into [`Insn::IsInstanceGlobal`]
/// (#4163, #4210).
///
/// Runs right after `pass_type_is_fusion` (with finalized `exc_table`,
/// `lineno_table`, and `col_table`) and before `pass_rotate_for_loops` so:
/// - Exact same-line, same-exception-handler, and no-interior-jump-target
///   checks guarantee 100% CPython traceback line and handler parity.
/// - Compaction updates jump offsets, `exc_table`, `lineno_table`, and
///   `col_table` in lockstep.
/// - Subsequent `pass_rotate_for_loops` still rotates enclosing `for` loops.
#[allow(clippy::too_many_arguments)]
pub(in crate::optimizer) fn pass_builtin_call_fusion(
    mut insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &[InsnDesc],
    names: &[pyrust_core::Symbol],
    num_locals: u32,
    exc_table: &mut Vec<u32>,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    let n = insns.len();
    if n < 2 || fusion_has_dynamic_except_bail(&insns, exc_table, ctx) {
        return insns;
    }
    if !names.iter().any(|name| {
        name.as_str() == "isinstance" || unary_builtin_expected_tag(name.as_str()).is_some()
    }) {
        return insns;
    }

    // Track slow deopt targets of `JumpIfNotBuiltinLen` / `LenSeqOrExit` (which
    // only run when `len` was already rejected as non-builtin or non-sequence).
    // Allocate only when a `len` guard actually exists in the stream.
    let is_len_deopt_target: Option<Vec<bool>> = if names.iter().any(|s| s.as_str() == "len")
        && insns
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfNotBuiltinLen(..) | Insn::LenSeqOrExit(..)))
    {
        let mut marks = vec![false; n + 1];
        for (idx, insn) in insns.iter().enumerate() {
            if matches!(insn, Insn::JumpIfNotBuiltinLen(..) | Insn::LenSeqOrExit(..))
                && let Some(off) = insn_jump_off(insn)
            {
                let target = (idx as i64 + 1 + i64::from(off)) as usize;
                if target <= n {
                    marks[target] = true;
                }
            }
        }
        Some(marks)
    } else {
        None
    };

    let mut keep = vec![true; n];
    let mut fused_any = false;
    {
        let is_jump_target = fusion_jump_targets(&insns, exc_table, ctx);
        let escaping_temps =
            compute_fusion_escaping_temps(&insns, descs, &is_jump_target, num_locals);

        let mut i = 0usize;
        while i + 1 < n {
            let Insn::LoadGlobal(fn_reg, fn_name_idx) = insns[i] else {
                i += 1;
                continue;
            };
            let Some(fn_name) = names.get(fn_name_idx as usize).map(|s| s.as_str()) else {
                i += 1;
                continue;
            };

            let temp_dead = |end_idx: usize, dst: u32, r: u32| -> bool {
                r == dst
                    || fusion_temp_dead_after(
                        &insns,
                        descs,
                        &is_jump_target,
                        &escaping_temps,
                        Some(exc_table.as_slice()),
                        num_locals,
                        end_idx,
                        r,
                    )
            };

            let matched: Option<(usize, Insn)> = if fn_name == "isinstance" {
                // Shape IT1 (8 insns):
                //   LoadGlobal(fn_reg, isinstance)
                //   LoadGlobal(t_base, T0)
                //   LoadGlobal(t_base + 1, T1)
                //   BuildTuple(tup_reg, t_base, 2)
                //   Move(call_reg, fn_reg)
                //   Move(call_reg + 1, arg)
                //   Move(call_reg + 2, tup_reg)
                //   Call(call_reg, 2)
                if i + 7 < n
                    && let Insn::LoadGlobal(t_base, t0_idx) = insns[i + 1]
                    && let Insn::LoadGlobal(t_base2, t1_idx) = insns[i + 2]
                    && t_base2 == t_base + 1
                    && t1_idx != u16::MAX
                    && let Insn::BuildTuple(tup_reg, b_base, 2) = insns[i + 3]
                    && b_base == t_base
                    && let Insn::Move(call_reg, m_fn) = insns[i + 4]
                    && m_fn == fn_reg
                    && let Insn::Move(arg_dst, arg) = insns[i + 5]
                    && arg_dst == call_reg + 1
                    && let Insn::Move(tup_dst, m_tup) = insns[i + 6]
                    && tup_dst == call_reg + 2
                    && m_tup == tup_reg
                    && matches!(insns[i + 7], Insn::Call(c, 2) if c == call_reg)
                    && t_base != fn_reg
                    && t_base2 != fn_reg
                    && tup_reg != fn_reg
                    && tup_reg != call_reg
                    && tup_reg != call_reg + 1
                    && arg != fn_reg
                    && arg != t_base
                    && arg != t_base2
                    && arg != tup_reg
                    && arg != call_reg
                    && fusion_interior_ok(i, i + 7, &is_jump_target, exc_table, &locs.linenos)
                    && temp_dead(i + 7, call_reg, fn_reg)
                    && temp_dead(i + 7, call_reg, t_base)
                    && temp_dead(i + 7, call_reg, t_base2)
                    && temp_dead(i + 7, call_reg, tup_reg)
                    && temp_dead(i + 7, call_reg, call_reg + 1)
                    && temp_dead(i + 7, call_reg, call_reg + 2)
                {
                    Some((
                        i + 7,
                        Insn::IsInstanceGlobal {
                            dst: call_reg,
                            arg,
                            fn_name_idx,
                            t0_idx,
                            t1_idx,
                        },
                    ))
                } else if i + 5 < n
                    && let Insn::Move(arg_dst, arg) = insns[i + 1]
                    && arg_dst == fn_reg + 1
                    && arg != fn_reg
                    && let Insn::LoadGlobal(t_base, t0_idx) = insns[i + 2]
                    && t_base != fn_reg
                    && t_base != fn_reg + 1
                    && let Insn::LoadGlobal(t_base2, t1_idx) = insns[i + 3]
                    && t_base2 == t_base + 1
                    && t_base2 != fn_reg
                    && t_base2 != fn_reg + 1
                    && t1_idx != u16::MAX
                    && let Insn::BuildTuple(tup_dst, b_base, 2) = insns[i + 4]
                    && tup_dst == fn_reg + 2
                    && b_base == t_base
                    && matches!(insns[i + 5], Insn::Call(c, 2) if c == fn_reg)
                    && fusion_interior_ok(i, i + 5, &is_jump_target, exc_table, &locs.linenos)
                    && temp_dead(i + 5, fn_reg, t_base)
                    && temp_dead(i + 5, fn_reg, t_base2)
                    && temp_dead(i + 5, fn_reg, fn_reg + 1)
                    && temp_dead(i + 5, fn_reg, fn_reg + 2)
                {
                    // Shape IT2a (6 insns): Move arg before LoadGlobal T0/T1 + BuildTuple.
                    Some((
                        i + 5,
                        Insn::IsInstanceGlobal {
                            dst: fn_reg,
                            arg,
                            fn_name_idx,
                            t0_idx,
                            t1_idx,
                        },
                    ))
                } else if i + 5 < n
                    && let Insn::LoadGlobal(t_base, t0_idx) = insns[i + 1]
                    && t_base != fn_reg
                    && let Insn::LoadGlobal(t_base2, t1_idx) = insns[i + 2]
                    && t_base2 == t_base + 1
                    && t_base2 != fn_reg
                    && t1_idx != u16::MAX
                    && let Insn::BuildTuple(tup_dst, b_base, 2) = insns[i + 3]
                    && tup_dst == fn_reg + 2
                    && b_base == t_base
                    && let Insn::Move(arg_dst, arg) = insns[i + 4]
                    && arg_dst == fn_reg + 1
                    && arg != fn_reg
                    && arg != t_base
                    && arg != t_base2
                    && arg != fn_reg + 2
                    && matches!(insns[i + 5], Insn::Call(c, 2) if c == fn_reg)
                    && fusion_interior_ok(i, i + 5, &is_jump_target, exc_table, &locs.linenos)
                    && temp_dead(i + 5, fn_reg, t_base)
                    && temp_dead(i + 5, fn_reg, t_base2)
                    && temp_dead(i + 5, fn_reg, fn_reg + 1)
                    && temp_dead(i + 5, fn_reg, fn_reg + 2)
                {
                    // Shape IT2b (6 insns): LoadGlobal T0/T1 + BuildTuple before Move arg.
                    Some((
                        i + 5,
                        Insn::IsInstanceGlobal {
                            dst: fn_reg,
                            arg,
                            fn_name_idx,
                            t0_idx,
                            t1_idx,
                        },
                    ))
                } else if i + 3 < n
                    && let Insn::LoadGlobal(t0_reg, t0_idx) = insns[i + 1]
                    && t0_reg == fn_reg + 2
                    && let Insn::Move(arg_dst, arg) = insns[i + 2]
                    && arg_dst == fn_reg + 1
                    && arg != fn_reg
                    && arg != fn_reg + 2
                    && matches!(insns[i + 3], Insn::Call(c, 2) if c == fn_reg)
                    && fusion_interior_ok(i, i + 3, &is_jump_target, exc_table, &locs.linenos)
                    && temp_dead(i + 3, fn_reg, fn_reg + 1)
                    && temp_dead(i + 3, fn_reg, fn_reg + 2)
                {
                    // Shape I1 (4 insns): LoadGlobal isinstance; LoadGlobal T0; Move arg; Call 2.
                    Some((
                        i + 3,
                        Insn::IsInstanceGlobal {
                            dst: fn_reg,
                            arg,
                            fn_name_idx,
                            t0_idx,
                            t1_idx: u16::MAX,
                        },
                    ))
                } else if i + 3 < n
                    && let Insn::Move(arg_dst, arg) = insns[i + 1]
                    && arg_dst == fn_reg + 1
                    && arg != fn_reg
                    && let Insn::LoadGlobal(t0_reg, t0_idx) = insns[i + 2]
                    && t0_reg == fn_reg + 2
                    && matches!(insns[i + 3], Insn::Call(c, 2) if c == fn_reg)
                    && fusion_interior_ok(i, i + 3, &is_jump_target, exc_table, &locs.linenos)
                    && temp_dead(i + 3, fn_reg, fn_reg + 1)
                    && temp_dead(i + 3, fn_reg, fn_reg + 2)
                {
                    // Shape I2 (4 insns): LoadGlobal isinstance; Move arg; LoadGlobal T0; Call 2.
                    Some((
                        i + 3,
                        Insn::IsInstanceGlobal {
                            dst: fn_reg,
                            arg,
                            fn_name_idx,
                            t0_idx,
                            t1_idx: u16::MAX,
                        },
                    ))
                } else if i + 2 < n
                    && let Insn::LoadGlobal(t0_reg, t0_idx) = insns[i + 1]
                    && t0_reg == fn_reg + 2
                    && matches!(insns[i + 2], Insn::Call(c, 2) if c == fn_reg)
                    && fusion_interior_ok(i, i + 2, &is_jump_target, exc_table, &locs.linenos)
                    && temp_dead(i + 2, fn_reg, fn_reg + 2)
                {
                    // Shape I3 (3 insns): arg already materialized in `fn_reg + 1`.
                    Some((
                        i + 2,
                        Insn::IsInstanceGlobal {
                            dst: fn_reg,
                            arg: fn_reg + 1,
                            fn_name_idx,
                            t0_idx,
                            t1_idx: u16::MAX,
                        },
                    ))
                } else {
                    None
                }
            } else if let Some(expected_tag) = unary_builtin_expected_tag(fn_name)
                && !(expected_tag == Insn::UNARY_BUILTIN_LEN
                    && is_len_deopt_target.as_ref().is_some_and(|marks| marks[i]))
            {
                if i + 2 < n
                    && let Insn::Move(arg_dst, arg) = insns[i + 1]
                    && arg_dst == fn_reg + 1
                    && arg != fn_reg
                    && matches!(insns[i + 2], Insn::Call(c, 1) if c == fn_reg)
                    && fusion_interior_ok(i, i + 2, &is_jump_target, exc_table, &locs.linenos)
                    && temp_dead(i + 2, fn_reg, fn_reg + 1)
                {
                    // Shape U1 (3 insns): LoadGlobal f; Move arg; Call 1.
                    Some((
                        i + 2,
                        Insn::CallGlobalUnary {
                            dst: fn_reg,
                            arg,
                            name_idx: fn_name_idx,
                            expected_tag,
                        },
                    ))
                } else if matches!(insns[i + 1], Insn::Call(c, 1) if c == fn_reg)
                    && fusion_interior_ok(i, i + 1, &is_jump_target, exc_table, &locs.linenos)
                {
                    // Shape U2 (2 insns): arg already in `fn_reg + 1`.
                    Some((
                        i + 1,
                        Insn::CallGlobalUnary {
                            dst: fn_reg,
                            arg: fn_reg + 1,
                            name_idx: fn_name_idx,
                            expected_tag,
                        },
                    ))
                } else if i + 3 < n
                    && let Insn::Move(call_reg, m_fn) = insns[i + 1]
                    && m_fn == fn_reg
                    && let Insn::Move(arg_dst, arg) = insns[i + 2]
                    && arg_dst == call_reg + 1
                    && arg != fn_reg
                    && arg != call_reg
                    && matches!(insns[i + 3], Insn::Call(c, 1) if c == call_reg)
                    && fusion_interior_ok(i, i + 3, &is_jump_target, exc_table, &locs.linenos)
                    && temp_dead(i + 3, call_reg, fn_reg)
                    && temp_dead(i + 3, call_reg, call_reg + 1)
                {
                    // Shape U3 (4 insns): LoadGlobal fn_reg; Move call_reg; Move arg; Call 1.
                    Some((
                        i + 3,
                        Insn::CallGlobalUnary {
                            dst: call_reg,
                            arg,
                            name_idx: fn_name_idx,
                            expected_tag,
                        },
                    ))
                } else {
                    None
                }
            } else {
                None
            };

            if let Some((end_idx, fused_insn)) = matched {
                for k in keep.iter_mut().take(end_idx).skip(i) {
                    *k = false;
                }
                insns[end_idx] = fused_insn;
                fused_any = true;
                i = end_idx + 1;
            } else {
                i += 1;
            }
        }
    }

    if !fused_any {
        return insns;
    }

    let out = compact_with_locs_and_exc_table(insns, locs, exc_table, &keep);
    ctx.invalidate_cfg();
    out
}
