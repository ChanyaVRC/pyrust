// ─── Peephole fusion for global unary builtins & `isinstance` (#4163) ────────

use crate::bytecode::{CallSuperMethodDesc, Insn, InsnDesc, push_desc};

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
        "type" => Some(Insn::UNARY_BUILTIN_TYPE),
        "range" => Some(Insn::UNARY_BUILTIN_RANGE),
        "callable" => Some(Insn::UNARY_BUILTIN_CALLABLE),
        _ => None,
    }
}

/// Fuse global unary builtin calls (`abs`, `len`, `id`, `bool`, `ord`, `chr`,
/// `str`, `set`, `type`, `range`, `callable`) into [`Insn::CallGlobalUnary`],
/// global `isinstance(x, T0)` / `isinstance(x, (T0, T1))` into
/// [`Insn::IsInstanceGlobal`], global `issubclass(Cls, Base)` into
/// [`Insn::IsSubclassGlobal`], `LoadGlobal("super") + LoadSuperMethod +
/// [Move/LoadConst*] + CallSuperMethod [+ Move]` into a single fused
/// [`Insn::CallSuperMethod`] (#4246), and `Move* + Call(0..=2) [+ Move]` into
/// [`Insn::CallReg`] (#4163, #4210, #4221, #4233).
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
    descs: &mut Vec<InsnDesc>,
    names: &[pyrust_core::Symbol],
    num_locals: u32,
    exc_table: &mut Vec<u32>,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    let n = insns.len();
    if n < 2 || fusion_has_dynamic_except_bail(&insns, exc_table, ctx) {
        return insns;
    }

    // Zero-allocation pre-scan: skip allocating `keep`, `is_jump_target`, and
    // `escaping_temps` unless the stream actually contains a fusible global
    // builtin call, `LoadSuperMethod`, or a `Move + Call(0..=2)` candidate.
    let has_global_builtin_name = names.iter().any(|name| {
        matches!(name.as_str(), "isinstance" | "issubclass")
            || unary_builtin_expected_tag(name.as_str()).is_some()
    });
    let mut has_candidate = false;
    for idx in 1..n {
        if matches!(insns[idx], Insn::LoadSuperMethod { .. }) {
            has_candidate = true;
            break;
        }
        if let Insn::Call(_, argc) = insns[idx] {
            if has_global_builtin_name && matches!(argc, 1 | 2) {
                has_candidate = true;
                break;
            }
            if argc <= 2 && matches!(insns[idx - 1], Insn::Move(..)) {
                has_candidate = true;
                break;
            }
        }
    }
    if !has_candidate {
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
            // `(call_idx, end_idx, fused_insn)`
            let mut extra_keep: [Option<usize>; 2] = [None, None];
            let mut pending_super: Option<(usize, usize, CallSuperMethodDesc)> = None;
            let matched: Option<(usize, usize, Insn)> = {
                let descs_ref: &[InsnDesc] = descs;
                let temp_dead = |end_idx: usize, dst: u32, r: u32| -> bool {
                    r == dst
                        || fusion_temp_dead_after(
                            &insns,
                            descs_ref,
                            &is_jump_target,
                            &escaping_temps,
                            Some(exc_table.as_slice()),
                            num_locals,
                            end_idx,
                            r,
                        )
                };

                match insns[i] {
                    Insn::LoadGlobal(fn_reg, fn_name_idx) => {
                        let Some(fn_name) = names.get(fn_name_idx as usize).map(|s| s.as_str())
                        else {
                            i += 1;
                            continue;
                        };
                        if fn_name == "super"
                            && i + 2 < n
                            && let Insn::LoadSuperMethod {
                                func: sup_func,
                                recv: sup_recv,
                                callee: sup_callee,
                                name_idx: method_name_idx,
                            } = insns[i + 1]
                            && sup_callee == fn_reg
                        {
                            let try_trailing_super_move =
                                |call_idx: usize, call_dst: u32| -> (usize, u32) {
                                    if call_idx + 1 < n
                                        && let Insn::Move(final_dst, t_src) = insns[call_idx + 1]
                                        && t_src == call_dst
                                        && fusion_interior_ok(
                                            i,
                                            call_idx + 1,
                                            &is_jump_target,
                                            exc_table,
                                            &locs.linenos,
                                        )
                                        && temp_dead(call_idx + 1, final_dst, call_dst)
                                    {
                                        (call_idx + 1, final_dst)
                                    } else {
                                        (call_idx, call_dst)
                                    }
                                };
                            let matches_super_call = |desc: CallSuperMethodDesc| -> bool {
                                desc.fused_super_name_idx.is_none()
                                    && desc.func == sup_func
                                    && desc.recv == sup_recv
                                    && desc.name_idx == method_name_idx
                            };
                            let not_sup_reg =
                                |r: u32| r != fn_reg && r != sup_func && r != sup_recv;
                            let sup_temps_dead = |end_idx: usize, dst: u32| -> bool {
                                temp_dead(end_idx, dst, fn_reg)
                                    && temp_dead(end_idx, dst, sup_func)
                                    && temp_dead(end_idx, dst, sup_recv)
                            };

                            if let Insn::CallSuperMethod(desc_idx) = insns[i + 2]
                                && let desc = *descs_ref[desc_idx as usize].as_call_super_method()
                                && matches_super_call(desc)
                                && (desc.args_base..desc.args_base + u32::from(desc.nargs))
                                    .all(not_sup_reg)
                                && fusion_interior_ok(
                                    i,
                                    i + 2,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                            {
                                // Shape SM0 (3 insns -> 1 insn):
                                //   LoadGlobal super; LoadSuperMethod; CallSuperMethod [+ Move]
                                let (end_idx, dst) = try_trailing_super_move(i + 2, desc.dst);
                                if sup_temps_dead(end_idx, dst) {
                                    pending_super = Some((
                                        i + 2,
                                        end_idx,
                                        CallSuperMethodDesc {
                                            dst,
                                            func: 0,
                                            recv: 0,
                                            args_base: desc.args_base,
                                            nargs: desc.nargs,
                                            name_idx: method_name_idx,
                                            fused_super_name_idx: Some(fn_name_idx),
                                        },
                                    ));
                                }
                            } else if i + 3 < n
                                && let Insn::Move(arg_dst, arg0) = insns[i + 2]
                                && let Insn::CallSuperMethod(desc_idx) = insns[i + 3]
                                && let desc = *descs_ref[desc_idx as usize].as_call_super_method()
                                && matches_super_call(desc)
                                && desc.nargs == 1
                                && arg_dst == desc.args_base
                                && not_sup_reg(arg_dst)
                                && not_sup_reg(arg0)
                                && fusion_interior_ok(
                                    i,
                                    i + 3,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                            {
                                // Shape SM1 (4 insns -> 1 insn, Move elided):
                                //   LoadGlobal super; LoadSuperMethod; Move(args_base, arg0); CallSuperMethod(1) [+ Move]
                                let (end_idx, dst) = try_trailing_super_move(i + 3, desc.dst);
                                if sup_temps_dead(end_idx, dst) && temp_dead(end_idx, dst, arg_dst)
                                {
                                    pending_super = Some((
                                        i + 3,
                                        end_idx,
                                        CallSuperMethodDesc {
                                            dst,
                                            func: 0,
                                            recv: 0,
                                            args_base: arg0,
                                            nargs: 1,
                                            name_idx: method_name_idx,
                                            fused_super_name_idx: Some(fn_name_idx),
                                        },
                                    ));
                                }
                            } else if i + 3 < n
                                && let Insn::LoadConst(arg_dst, _) = insns[i + 2]
                                && arg_dst >= num_locals
                                && let Insn::CallSuperMethod(desc_idx) = insns[i + 3]
                                && let desc = *descs_ref[desc_idx as usize].as_call_super_method()
                                && matches_super_call(desc)
                                && desc.nargs == 1
                                && arg_dst == desc.args_base
                                && not_sup_reg(arg_dst)
                                && fusion_interior_ok(
                                    i,
                                    i + 3,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                            {
                                // Shape SM1c (4 insns -> 2 insns, pure LoadConst kept):
                                //   LoadGlobal super; LoadSuperMethod; LoadConst(temp, c); CallSuperMethod(1) [+ Move]
                                let (end_idx, dst) = try_trailing_super_move(i + 3, desc.dst);
                                if sup_temps_dead(end_idx, dst) && temp_dead(end_idx, dst, arg_dst)
                                {
                                    extra_keep[0] = Some(i + 2);
                                    pending_super = Some((
                                        i + 3,
                                        end_idx,
                                        CallSuperMethodDesc {
                                            dst,
                                            func: 0,
                                            recv: 0,
                                            args_base: arg_dst,
                                            nargs: 1,
                                            name_idx: method_name_idx,
                                            fused_super_name_idx: Some(fn_name_idx),
                                        },
                                    ));
                                }
                            } else if i + 4 < n
                                && let Insn::Move(a0_dst, arg0) = insns[i + 2]
                                && let Insn::Move(a1_dst, arg1) = insns[i + 3]
                                && arg1 == arg0 + 1
                                && let Insn::CallSuperMethod(desc_idx) = insns[i + 4]
                                && let desc = *descs_ref[desc_idx as usize].as_call_super_method()
                                && matches_super_call(desc)
                                && desc.nargs == 2
                                && a0_dst == desc.args_base
                                && a1_dst == desc.args_base + 1
                                && not_sup_reg(a0_dst)
                                && not_sup_reg(a1_dst)
                                && not_sup_reg(arg0)
                                && not_sup_reg(arg1)
                                && arg1 != a0_dst
                                && fusion_interior_ok(
                                    i,
                                    i + 4,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                            {
                                // Shape SM2a (5 insns -> 1 insn, contiguous arg0/arg0+1 Moves elided):
                                //   LoadGlobal super; LoadSuperMethod; Move(a0, r); Move(a1, r+1); CallSuperMethod(2) [+ Move]
                                let (end_idx, dst) = try_trailing_super_move(i + 4, desc.dst);
                                if sup_temps_dead(end_idx, dst)
                                    && temp_dead(end_idx, dst, a0_dst)
                                    && temp_dead(end_idx, dst, a1_dst)
                                {
                                    pending_super = Some((
                                        i + 4,
                                        end_idx,
                                        CallSuperMethodDesc {
                                            dst,
                                            func: 0,
                                            recv: 0,
                                            args_base: arg0,
                                            nargs: 2,
                                            name_idx: method_name_idx,
                                            fused_super_name_idx: Some(fn_name_idx),
                                        },
                                    ));
                                }
                            } else if i + 4 < n
                                && let Insn::CallSuperMethod(desc_idx) = insns[i + 4]
                                && let desc = *descs_ref[desc_idx as usize].as_call_super_method()
                                && matches_super_call(desc)
                                && desc.nargs == 2
                                && let pure_temp_write = |insn: &Insn, expected_dst: u32| -> bool {
                                    expected_dst >= num_locals
                                        && not_sup_reg(expected_dst)
                                        && match *insn {
                                            Insn::Move(d, src) => {
                                                d == expected_dst && not_sup_reg(src)
                                            }
                                            Insn::LoadConst(d, _) => d == expected_dst,
                                            _ => false,
                                        }
                                }
                                && pure_temp_write(&insns[i + 2], desc.args_base)
                                && pure_temp_write(&insns[i + 3], desc.args_base + 1)
                                && fusion_interior_ok(
                                    i,
                                    i + 4,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                            {
                                // Shape SM2b (5 insns -> 3 insns, pure temp arg setup kept):
                                //   LoadGlobal super; LoadSuperMethod; Move/LoadConst x2; CallSuperMethod(2) [+ Move]
                                let (end_idx, dst) = try_trailing_super_move(i + 4, desc.dst);
                                if sup_temps_dead(end_idx, dst)
                                    && temp_dead(end_idx, dst, desc.args_base)
                                    && temp_dead(end_idx, dst, desc.args_base + 1)
                                {
                                    extra_keep[0] = Some(i + 2);
                                    extra_keep[1] = Some(i + 3);
                                    pending_super = Some((
                                        i + 4,
                                        end_idx,
                                        CallSuperMethodDesc {
                                            dst,
                                            func: 0,
                                            recv: 0,
                                            args_base: desc.args_base,
                                            nargs: 2,
                                            name_idx: method_name_idx,
                                            fused_super_name_idx: Some(fn_name_idx),
                                        },
                                    ));
                                }
                            }
                            None
                        } else if fn_name == "isinstance" {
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
                                && fusion_interior_ok(
                                    i,
                                    i + 7,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                                && temp_dead(i + 7, call_reg, fn_reg)
                                && temp_dead(i + 7, call_reg, t_base)
                                && temp_dead(i + 7, call_reg, t_base2)
                                && temp_dead(i + 7, call_reg, tup_reg)
                                && temp_dead(i + 7, call_reg, call_reg + 1)
                                && temp_dead(i + 7, call_reg, call_reg + 2)
                            {
                                Some((
                                    i + 7,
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
                                && fusion_interior_ok(
                                    i,
                                    i + 5,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                                && temp_dead(i + 5, fn_reg, t_base)
                                && temp_dead(i + 5, fn_reg, t_base2)
                                && temp_dead(i + 5, fn_reg, fn_reg + 1)
                                && temp_dead(i + 5, fn_reg, fn_reg + 2)
                            {
                                // Shape IT2a (6 insns): Move arg before LoadGlobal T0/T1 + BuildTuple.
                                Some((
                                    i + 5,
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
                                && fusion_interior_ok(
                                    i,
                                    i + 5,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                                && temp_dead(i + 5, fn_reg, t_base)
                                && temp_dead(i + 5, fn_reg, t_base2)
                                && temp_dead(i + 5, fn_reg, fn_reg + 1)
                                && temp_dead(i + 5, fn_reg, fn_reg + 2)
                            {
                                // Shape IT2b (6 insns): LoadGlobal T0/T1 + BuildTuple before Move arg.
                                Some((
                                    i + 5,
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
                                && fusion_interior_ok(
                                    i,
                                    i + 3,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                                && temp_dead(i + 3, fn_reg, fn_reg + 1)
                                && temp_dead(i + 3, fn_reg, fn_reg + 2)
                            {
                                // Shape I1 (4 insns): LoadGlobal isinstance; LoadGlobal T0; Move arg; Call 2.
                                Some((
                                    i + 3,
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
                                && fusion_interior_ok(
                                    i,
                                    i + 3,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                                && temp_dead(i + 3, fn_reg, fn_reg + 1)
                                && temp_dead(i + 3, fn_reg, fn_reg + 2)
                            {
                                // Shape I2 (4 insns): LoadGlobal isinstance; Move arg; LoadGlobal T0; Call 2.
                                Some((
                                    i + 3,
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
                                && fusion_interior_ok(
                                    i,
                                    i + 2,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                                && temp_dead(i + 2, fn_reg, fn_reg + 2)
                            {
                                // Shape I3 (3 insns): arg already materialized in `fn_reg + 1`.
                                Some((
                                    i + 2,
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
                        } else if fn_name == "issubclass" {
                            if i + 3 < n
                                && let Insn::LoadGlobal(cls_reg, cls_idx) = insns[i + 1]
                                && cls_reg == fn_reg + 1
                                && let Insn::LoadGlobal(base_reg, base_idx) = insns[i + 2]
                                && base_reg == fn_reg + 2
                                && matches!(insns[i + 3], Insn::Call(c, 2) if c == fn_reg)
                                && fusion_interior_ok(
                                    i,
                                    i + 3,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                            {
                                // Shape S1 (4 insns): LoadGlobal issubclass; LoadGlobal Cls; LoadGlobal Base; Call 2.
                                let (end_idx, dst) = if i + 4 < n
                                    && let Insn::Move(final_dst, m_src) = insns[i + 4]
                                    && m_src == fn_reg
                                    && fusion_interior_ok(
                                        i,
                                        i + 4,
                                        &is_jump_target,
                                        exc_table,
                                        &locs.linenos,
                                    )
                                    && temp_dead(i + 4, final_dst, fn_reg)
                                {
                                    (i + 4, final_dst)
                                } else {
                                    (i + 3, fn_reg)
                                };
                                if temp_dead(end_idx, dst, fn_reg + 1)
                                    && temp_dead(end_idx, dst, fn_reg + 2)
                                {
                                    Some((
                                        i + 3,
                                        end_idx,
                                        Insn::IsSubclassGlobal {
                                            dst,
                                            fn_name_idx,
                                            cls_idx,
                                            base_idx,
                                        },
                                    ))
                                } else {
                                    None
                                }
                            } else if i + 6 < n
                                && let Insn::LoadGlobal(cls_reg, cls_idx) = insns[i + 1]
                                && cls_reg != fn_reg
                                && let Insn::LoadGlobal(base_reg, base_idx) = insns[i + 2]
                                && base_reg != fn_reg
                                && base_reg != cls_reg
                                && let Insn::Move(call_reg, m_fn) = insns[i + 3]
                                && m_fn == fn_reg
                                && call_reg != cls_reg
                                && call_reg != base_reg
                                && let Insn::Move(c1, m_cls) = insns[i + 4]
                                && c1 == call_reg + 1
                                && m_cls == cls_reg
                                && c1 != base_reg
                                && let Insn::Move(c2, m_base) = insns[i + 5]
                                && c2 == call_reg + 2
                                && m_base == base_reg
                                && matches!(insns[i + 6], Insn::Call(c, 2) if c == call_reg)
                                && fusion_interior_ok(
                                    i,
                                    i + 6,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                            {
                                // Shape S2 (7 insns): LoadGlobal x3; Move x3; Call 2.
                                let (end_idx, dst) = if i + 7 < n
                                    && let Insn::Move(final_dst, m_src) = insns[i + 7]
                                    && m_src == call_reg
                                    && fusion_interior_ok(
                                        i,
                                        i + 7,
                                        &is_jump_target,
                                        exc_table,
                                        &locs.linenos,
                                    )
                                    && temp_dead(i + 7, final_dst, call_reg)
                                {
                                    (i + 7, final_dst)
                                } else {
                                    (i + 6, call_reg)
                                };
                                if temp_dead(end_idx, dst, fn_reg)
                                    && temp_dead(end_idx, dst, cls_reg)
                                    && temp_dead(end_idx, dst, base_reg)
                                    && temp_dead(end_idx, dst, call_reg + 1)
                                    && temp_dead(end_idx, dst, call_reg + 2)
                                {
                                    Some((
                                        i + 6,
                                        end_idx,
                                        Insn::IsSubclassGlobal {
                                            dst,
                                            fn_name_idx,
                                            cls_idx,
                                            base_idx,
                                        },
                                    ))
                                } else {
                                    None
                                }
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
                                && fusion_interior_ok(
                                    i,
                                    i + 2,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                                && temp_dead(i + 2, fn_reg, fn_reg + 1)
                            {
                                // Shape U1 (3 insns): LoadGlobal f; Move arg; Call 1.
                                Some((
                                    i + 2,
                                    i + 2,
                                    Insn::CallGlobalUnary {
                                        dst: fn_reg,
                                        arg,
                                        name_idx: fn_name_idx,
                                        expected_tag,
                                    },
                                ))
                            } else if expected_tag == Insn::UNARY_BUILTIN_RANGE
                                && i + 2 < n
                                && let Insn::LoadConst(arg_dst, _) = insns[i + 1]
                                && arg_dst == fn_reg + 1
                                && arg_dst >= num_locals
                                && matches!(insns[i + 2], Insn::Call(c, 1) if c == fn_reg)
                                && fusion_interior_ok(
                                    i,
                                    i + 2,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                            {
                                // Shape U4 (3 insns -> 2 insns, `range(<const>)` only):
                                //   LoadGlobal(fn_reg, range); LoadConst(fn_reg + 1, c); Call(fn_reg, 1)
                                // -> LoadConst(fn_reg + 1, c); CallGlobalUnary { dst: fn_reg, arg: fn_reg + 1, .. }
                                // Covers constant-arg calls such as `range(1)` inside loop-bearing callees (#4233).
                                // `LoadConst` into temp `fn_reg + 1` is pure and infallible, so keeping it
                                // before `CallGlobalUnary` preserves exact `NameError` / shadowing behavior.
                                extra_keep[0] = Some(i + 1);
                                Some((
                                    i + 2,
                                    i + 2,
                                    Insn::CallGlobalUnary {
                                        dst: fn_reg,
                                        arg: fn_reg + 1,
                                        name_idx: fn_name_idx,
                                        expected_tag,
                                    },
                                ))
                            } else if matches!(insns[i + 1], Insn::Call(c, 1) if c == fn_reg)
                                && fusion_interior_ok(
                                    i,
                                    i + 1,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                            {
                                // Shape U2 (2 insns): arg already in `fn_reg + 1`.
                                Some((
                                    i + 1,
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
                                && fusion_interior_ok(
                                    i,
                                    i + 3,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                                && temp_dead(i + 3, call_reg, fn_reg)
                                && temp_dead(i + 3, call_reg, call_reg + 1)
                            {
                                // Shape U3 (4 insns): LoadGlobal fn_reg; Move call_reg; Move arg; Call 1.
                                Some((
                                    i + 3,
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
                        }
                    }
                    Insn::Move(m0_dst, m0_src) => {
                        let try_trailing_move = |call_idx: usize, w0: u32| -> (usize, u32) {
                            if call_idx + 1 < n
                                && let Insn::Move(final_dst, t_src) = insns[call_idx + 1]
                                && t_src == w0
                                && u16::try_from(final_dst).is_ok()
                                && fusion_interior_ok(
                                    i,
                                    call_idx + 1,
                                    &is_jump_target,
                                    exc_table,
                                    &locs.linenos,
                                )
                                && temp_dead(call_idx + 1, final_dst, w0)
                            {
                                (call_idx + 1, final_dst)
                            } else {
                                (call_idx, w0)
                            }
                        };
                        if i + 3 < n
                            && m0_dst >= num_locals
                            && let Insn::Move(w1, arg0) = insns[i + 1]
                            && w1 == m0_dst + 1
                            && arg0 != m0_dst
                            && let Insn::Move(w2, arg1) = insns[i + 2]
                            && w2 == m0_dst + 2
                            && arg1 != m0_dst
                            && arg1 != w1
                            && matches!(insns[i + 3], Insn::Call(c, 2) if c == m0_dst)
                            && fusion_interior_ok(
                                i,
                                i + 3,
                                &is_jump_target,
                                exc_table,
                                &locs.linenos,
                            )
                        {
                            // Shape CR2: Move(w0, func); Move(w1, arg0); Move(w2, arg1); Call(w0, 2) [+ Move].
                            let (end_idx, dst) = try_trailing_move(i + 3, m0_dst);
                            if let (Ok(dst16), Ok(func16), Ok(arg0_16), Ok(arg1_16)) = (
                                u16::try_from(dst),
                                u16::try_from(m0_src),
                                u16::try_from(arg0),
                                u16::try_from(arg1),
                            ) && temp_dead(end_idx, dst, w1)
                                && temp_dead(end_idx, dst, w2)
                            {
                                Some((
                                    i + 3,
                                    end_idx,
                                    Insn::CallReg {
                                        dst: dst16,
                                        func: func16,
                                        arg0: arg0_16,
                                        arg1: arg1_16,
                                        argc: 2,
                                    },
                                ))
                            } else {
                                None
                            }
                        } else if i + 2 < n
                            && m0_dst >= num_locals
                            && let Insn::Move(w1, arg0) = insns[i + 1]
                            && w1 == m0_dst + 1
                            && arg0 != m0_dst
                            && matches!(insns[i + 2], Insn::Call(c, 1) if c == m0_dst)
                            && fusion_interior_ok(
                                i,
                                i + 2,
                                &is_jump_target,
                                exc_table,
                                &locs.linenos,
                            )
                        {
                            // Shape CR1: Move(w0, func); Move(w1, arg0); Call(w0, 1) [+ Move].
                            let (end_idx, dst) = try_trailing_move(i + 2, m0_dst);
                            if let (Ok(dst16), Ok(func16), Ok(arg0_16)) = (
                                u16::try_from(dst),
                                u16::try_from(m0_src),
                                u16::try_from(arg0),
                            ) && temp_dead(end_idx, dst, w1)
                            {
                                Some((
                                    i + 2,
                                    end_idx,
                                    Insn::CallReg {
                                        dst: dst16,
                                        func: func16,
                                        arg0: arg0_16,
                                        arg1: 0,
                                        argc: 1,
                                    },
                                ))
                            } else {
                                None
                            }
                        } else if m0_dst >= num_locals
                            && let Insn::Call(c, argc @ 0..=2) = insns[i + 1]
                            && c == m0_dst
                            && fusion_interior_ok(
                                i,
                                i + 1,
                                &is_jump_target,
                                exc_table,
                                &locs.linenos,
                            )
                        {
                            // Shape CR0/CR1b/CR2b: Move(w0, func); Call(w0, 0|1|2) [+ Move]
                            // (handles 0-arg `g()` and 1/2-arg calls whose args were
                            // computed directly into `w0 + 1` / `w0 + 2`, e.g. `add(i & 255)`).
                            let (end_idx, dst) = try_trailing_move(i + 1, m0_dst);
                            let arg0 = if argc >= 1 { m0_dst + 1 } else { 0 };
                            let arg1 = if argc >= 2 { m0_dst + 2 } else { 0 };
                            if let (Ok(dst16), Ok(func16), Ok(arg0_16), Ok(arg1_16)) = (
                                u16::try_from(dst),
                                u16::try_from(m0_src),
                                u16::try_from(arg0),
                                u16::try_from(arg1),
                            ) {
                                Some((
                                    i + 1,
                                    end_idx,
                                    Insn::CallReg {
                                        dst: dst16,
                                        func: func16,
                                        arg0: arg0_16,
                                        arg1: arg1_16,
                                        argc,
                                    },
                                ))
                            } else {
                                None
                            }
                        } else if i + 2 < n
                            && m0_dst > num_locals
                            && let Some(w0) = m0_dst.checked_sub(1)
                            && m0_src != w0
                            && let Insn::Move(w2, arg1) = insns[i + 1]
                            && w2 == w0 + 2
                            && arg1 != w0
                            && arg1 != m0_dst
                            && matches!(insns[i + 2], Insn::Call(c, 2) if c == w0)
                            && fusion_interior_ok(
                                i,
                                i + 2,
                                &is_jump_target,
                                exc_table,
                                &locs.linenos,
                            )
                        {
                            // Shape CR2a: callee already in temp `w0`; Move(w1, arg0); Move(w2, arg1); Call(w0, 2) [+ Move].
                            let (end_idx, dst) = try_trailing_move(i + 2, w0);
                            if let (Ok(dst16), Ok(func16), Ok(arg0_16), Ok(arg1_16)) = (
                                u16::try_from(dst),
                                u16::try_from(w0),
                                u16::try_from(m0_src),
                                u16::try_from(arg1),
                            ) && temp_dead(end_idx, dst, m0_dst)
                                && temp_dead(end_idx, dst, w2)
                            {
                                Some((
                                    i + 2,
                                    end_idx,
                                    Insn::CallReg {
                                        dst: dst16,
                                        func: func16,
                                        arg0: arg0_16,
                                        arg1: arg1_16,
                                        argc: 2,
                                    },
                                ))
                            } else {
                                None
                            }
                        } else if m0_dst > num_locals
                            && !(i > 0
                                && is_len_deopt_target
                                    .as_ref()
                                    .is_some_and(|marks| marks[i - 1]))
                            && let Some(w0) = m0_dst.checked_sub(1)
                            && m0_src != w0
                            && matches!(insns[i + 1], Insn::Call(c, 1) if c == w0)
                            && fusion_interior_ok(
                                i,
                                i + 1,
                                &is_jump_target,
                                exc_table,
                                &locs.linenos,
                            )
                        {
                            // Shape CR1a: callee already in temp `w0`; Move(w1, arg0); Call(w0, 1) [+ Move].
                            // Kept fused after 2-layout profitability audit (#4233): skipping CR1a regressed
                            // 1-arg `@dataclass` construction (`dc_default_init` +13.0% on L2) without winning
                            // on L2 for `call1`/`call_bigframe`/`regs16` once F3's single-clone CallReg landed.
                            let (end_idx, dst) = try_trailing_move(i + 1, w0);
                            if let (Ok(dst16), Ok(func16), Ok(arg0_16)) =
                                (u16::try_from(dst), u16::try_from(w0), u16::try_from(m0_src))
                                && temp_dead(end_idx, dst, m0_dst)
                            {
                                Some((
                                    i + 1,
                                    end_idx,
                                    Insn::CallReg {
                                        dst: dst16,
                                        func: func16,
                                        arg0: arg0_16,
                                        arg1: 0,
                                        argc: 1,
                                    },
                                ))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            };

            let resolved = match matched {
                Some(hit) => Some(hit),
                None => pending_super.map(|(call_idx, end_idx, desc)| {
                    let new_idx = push_desc(descs, InsnDesc::CallSuperMethod(desc));
                    (call_idx, end_idx, Insn::CallSuperMethod(new_idx))
                }),
            };

            if let Some((call_idx, end_idx, fused_insn)) = resolved {
                for (k, slot) in keep.iter_mut().enumerate().take(end_idx + 1).skip(i) {
                    if k != call_idx && Some(k) != extra_keep[0] && Some(k) != extra_keep[1] {
                        *slot = false;
                    }
                }
                insns[call_idx] = fused_insn;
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
