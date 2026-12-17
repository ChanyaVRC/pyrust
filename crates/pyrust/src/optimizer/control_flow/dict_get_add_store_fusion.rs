// ─── Late-stage peephole fusion for `d[k] = d.get(k, default) + delta` (#4210) ─

use crate::ast::BinaryOp;
use crate::bytecode::{DictGetAddStoreDesc, Insn, InsnDesc, Reg, push_desc};

use super::compaction::{SourceLocs, compact_with_locs_and_exc_table};
use super::ctx::BytecodeCtx;
use super::fusion_common::{
    compute_fusion_escaping_temps, fusion_has_dynamic_except_bail, fusion_interior_ok,
    fusion_jump_targets, fusion_temp_dead_after,
};

#[inline]
fn match_get_call_method(
    insn: &Insn,
    names: &[pyrust_core::Symbol],
) -> Option<(Reg, Reg, u16, Reg)> {
    let Insn::CallMethod {
        dst,
        obj,
        name_idx,
        args_base,
        nargs: 2,
    } = *insn
    else {
        return None;
    };
    if names
        .get(name_idx as usize)
        .is_some_and(|s| s.as_str() == "get")
    {
        Some((dst, obj, name_idx, args_base))
    } else {
        None
    }
}

#[inline]
fn match_non_aug_add_delta(insn: &Insn, expected_lhs: Reg) -> Option<(Reg, u16, i16)> {
    match *insn {
        Insn::BinOpImm(dst, lhs, BinaryOp::Add, imm, false) if lhs == expected_lhs => {
            Some((dst, u16::MAX, imm))
        }
        Insn::BinOpConst(dst, lhs, BinaryOp::Add, cidx, false)
            if lhs == expected_lhs && cidx != u16::MAX =>
        {
            Some((dst, cidx, 0))
        }
        _ => None,
    }
}

/// Fuse `d[k] = d.get(k, default) + delta` into [`Insn::DictGetAddStore`] (#4210).
///
/// Runs in the late-stage fusion group right after `pass_builtin_call_fusion`
/// (with finalized `exc_table`, `lineno_table`, and `col_table`) and before
/// `pass_rotate_for_loops` so:
/// - Exact same-line, same-exception-handler, and no-interior-jump-target
///   checks preserve 100% CPython traceback line and handler parity.
/// - Every eliminated intermediate temp register (`r_get`, `r_sum`, and any
///   absorbed `Move` argument slots) is proved dead after `SetItem`.
/// - Compaction updates jump offsets, `exc_table`, `lineno_table`, and
///   `col_table` in lockstep.
/// - Enclosing `for` loops still rotate cleanly to `ForIterBack`.
#[allow(clippy::too_many_arguments)]
pub(in crate::optimizer) fn pass_dict_get_add_store_fusion(
    mut insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &mut Vec<InsnDesc>,
    names: &[pyrust_core::Symbol],
    num_locals: u32,
    exc_table: &mut Vec<u32>,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    let n = insns.len();
    if n < 3 || fusion_has_dynamic_except_bail(&insns, exc_table, ctx) {
        return insns;
    }
    if !names.iter().any(|name| name.as_str() == "get") {
        return insns;
    }

    let mut keep = vec![true; n];
    let mut fused_any = false;
    {
        let is_jump_target = fusion_jump_targets(&insns, exc_table, ctx);
        let escaping_temps =
            compute_fusion_escaping_temps(&insns, descs, &is_jump_target, num_locals);

        let mut i = 0usize;
        while i + 2 < n {
            let temp_dead = |end_idx: usize, r: Reg| -> bool {
                fusion_temp_dead_after(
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

            // Shape C (5 insns):
            //   [i]   Move(args_base, key_reg)
            //   [i+1] Move(args_base + 1, default_reg)
            //   [i+2] CallMethod(r_get, dict_reg, "get", args_base, 2)
            //   [i+3] BinOpImm|BinOpConst(r_sum, r_get, Add, delta, false)
            //   [i+4] SetItem(dict_reg, key_reg, r_sum)
            if i + 4 < n
                && let Insn::Move(arg0_dst, key_reg) = insns[i]
                && let Insn::Move(arg1_dst, default_reg) = insns[i + 1]
                && let Some((r_get, dict_reg, method_name_idx, args_base)) =
                    match_get_call_method(&insns[i + 2], names)
                && arg0_dst == args_base
                && arg1_dst == args_base + 1
                && let Some((r_sum, delta_const_idx, delta_imm)) =
                    match_non_aug_add_delta(&insns[i + 3], r_get)
                && matches!(
                    insns[i + 4],
                    Insn::SetItem(so, sk, sv) if so == dict_reg && sk == key_reg && sv == r_sum
                )
                && default_reg != arg0_dst
                && arg0_dst != dict_reg
                && arg0_dst != key_reg
                && arg0_dst != default_reg
                && arg1_dst != dict_reg
                && arg1_dst != key_reg
                && arg1_dst != default_reg
                && r_get != dict_reg
                && r_get != key_reg
                && r_get != default_reg
                && r_sum != dict_reg
                && r_sum != key_reg
                && r_sum != default_reg
                && fusion_interior_ok(i, i + 4, &is_jump_target, exc_table, &locs.linenos)
                && temp_dead(i + 4, arg0_dst)
                && temp_dead(i + 4, arg1_dst)
                && temp_dead(i + 4, r_get)
                && temp_dead(i + 4, r_sum)
            {
                let desc_idx = push_desc(
                    descs,
                    InsnDesc::DictGetAddStore(DictGetAddStoreDesc {
                        dict_reg,
                        key_reg,
                        default_reg,
                        method_name_idx,
                        delta_const_idx,
                        delta_imm,
                    }),
                );
                keep[i] = false;
                keep[i + 1] = false;
                keep[i + 2] = false;
                keep[i + 3] = false;
                insns[i + 4] = Insn::DictGetAddStore(desc_idx);
                fused_any = true;
                i += 5;
                continue;
            }

            // Shape D (5 insns, keeping unhoisted `LoadConst`/`LoadNone` at [i+1]):
            //   [i]   Move(args_base, key_reg)
            //   [i+1] LoadConst(args_base + 1, _) | LoadNone(args_base + 1)
            //   [i+2] CallMethod(r_get, dict_reg, "get", args_base, 2)
            //   [i+3] BinOpImm|BinOpConst(r_sum, r_get, Add, delta, false)
            //   [i+4] SetItem(dict_reg, key_reg, r_sum)
            if i + 4 < n
                && let Insn::Move(arg0_dst, key_reg) = insns[i]
                && let Some(arg1_dst) = match insns[i + 1] {
                    Insn::LoadConst(d, _) | Insn::LoadNone(d) => Some(d),
                    _ => None,
                }
                && let Some((r_get, dict_reg, method_name_idx, args_base)) =
                    match_get_call_method(&insns[i + 2], names)
                && arg0_dst == args_base
                && arg1_dst == args_base + 1
                && let Some((r_sum, delta_const_idx, delta_imm)) =
                    match_non_aug_add_delta(&insns[i + 3], r_get)
                && matches!(
                    insns[i + 4],
                    Insn::SetItem(so, sk, sv) if so == dict_reg && sk == key_reg && sv == r_sum
                )
                && arg0_dst != dict_reg
                && arg0_dst != key_reg
                && arg1_dst != dict_reg
                && arg1_dst != key_reg
                && r_get != dict_reg
                && r_get != key_reg
                && r_get != arg1_dst
                && r_sum != dict_reg
                && r_sum != key_reg
                && r_sum != arg1_dst
                && fusion_interior_ok(i, i + 4, &is_jump_target, exc_table, &locs.linenos)
                && temp_dead(i + 4, arg0_dst)
                && temp_dead(i + 4, r_get)
                && temp_dead(i + 4, r_sum)
            {
                let desc_idx = push_desc(
                    descs,
                    InsnDesc::DictGetAddStore(DictGetAddStoreDesc {
                        dict_reg,
                        key_reg,
                        default_reg: arg1_dst,
                        method_name_idx,
                        delta_const_idx,
                        delta_imm,
                    }),
                );
                keep[i] = false;
                // keep[i + 1] stays true so the default constant is loaded before DictGetAddStore.
                keep[i + 2] = false;
                keep[i + 3] = false;
                insns[i + 4] = Insn::DictGetAddStore(desc_idx);
                fused_any = true;
                i += 5;
                continue;
            }

            // Shape A (4 insns, hoisted default already in `args_base + 1`):
            //   [i]   Move(args_base, key_reg)
            //   [i+1] CallMethod(r_get, dict_reg, "get", args_base, 2)
            //   [i+2] BinOpImm|BinOpConst(r_sum, r_get, Add, delta, false)
            //   [i+3] SetItem(dict_reg, key_reg, r_sum)
            if i + 3 < n
                && let Insn::Move(arg0_dst, key_reg) = insns[i]
                && let Some((r_get, dict_reg, method_name_idx, args_base)) =
                    match_get_call_method(&insns[i + 1], names)
                && arg0_dst == args_base
                && let Some((r_sum, delta_const_idx, delta_imm)) =
                    match_non_aug_add_delta(&insns[i + 2], r_get)
                && matches!(
                    insns[i + 3],
                    Insn::SetItem(so, sk, sv) if so == dict_reg && sk == key_reg && sv == r_sum
                )
                && arg0_dst != dict_reg
                && arg0_dst != key_reg
                && r_get != dict_reg
                && r_get != key_reg
                && r_get != args_base + 1
                && r_sum != dict_reg
                && r_sum != key_reg
                && r_sum != args_base + 1
                && fusion_interior_ok(i, i + 3, &is_jump_target, exc_table, &locs.linenos)
                && temp_dead(i + 3, arg0_dst)
                && temp_dead(i + 3, r_get)
                && temp_dead(i + 3, r_sum)
            {
                let desc_idx = push_desc(
                    descs,
                    InsnDesc::DictGetAddStore(DictGetAddStoreDesc {
                        dict_reg,
                        key_reg,
                        default_reg: args_base + 1,
                        method_name_idx,
                        delta_const_idx,
                        delta_imm,
                    }),
                );
                keep[i] = false;
                keep[i + 1] = false;
                keep[i + 2] = false;
                insns[i + 3] = Insn::DictGetAddStore(desc_idx);
                fused_any = true;
                i += 4;
                continue;
            }

            // Shape B (3 insns, key already in `args_base`, default in `args_base + 1`):
            //   [i]   CallMethod(r_get, dict_reg, "get", args_base, 2)
            //   [i+1] BinOpImm|BinOpConst(r_sum, r_get, Add, delta, false)
            //   [i+2] SetItem(dict_reg, args_base, r_sum)
            if let Some((r_get, dict_reg, method_name_idx, args_base)) =
                match_get_call_method(&insns[i], names)
                && let Some((r_sum, delta_const_idx, delta_imm)) =
                    match_non_aug_add_delta(&insns[i + 1], r_get)
                && matches!(
                    insns[i + 2],
                    Insn::SetItem(so, sk, sv) if so == dict_reg && sk == args_base && sv == r_sum
                )
                && r_get != dict_reg
                && r_get != args_base
                && r_get != args_base + 1
                && r_sum != dict_reg
                && r_sum != args_base
                && r_sum != args_base + 1
                && fusion_interior_ok(i, i + 2, &is_jump_target, exc_table, &locs.linenos)
                && temp_dead(i + 2, r_get)
                && temp_dead(i + 2, r_sum)
            {
                let desc_idx = push_desc(
                    descs,
                    InsnDesc::DictGetAddStore(DictGetAddStoreDesc {
                        dict_reg,
                        key_reg: args_base,
                        default_reg: args_base + 1,
                        method_name_idx,
                        delta_const_idx,
                        delta_imm,
                    }),
                );
                keep[i] = false;
                keep[i + 1] = false;
                insns[i + 2] = Insn::DictGetAddStore(desc_idx);
                fused_any = true;
                i += 3;
                continue;
            }

            i += 1;
        }
    }

    if !fused_any {
        return insns;
    }

    let out = compact_with_locs_and_exc_table(insns, locs, exc_table, &keep);
    ctx.invalidate_cfg();
    out
}
