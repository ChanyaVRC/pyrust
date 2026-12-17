// ─── Peephole fusion for `type(x) is T` / `type(x) is not T` (#4154) ─────────

use crate::ast::BinaryOp;
use crate::bytecode::{Insn, InsnDesc};

use super::compaction::{SourceLocs, compact_with_locs_and_exc_table};
use super::ctx::BytecodeCtx;
use super::fusion_common::{
    compute_fusion_escaping_temps, fusion_has_dynamic_except_bail, fusion_interior_ok,
    fusion_jump_targets, fusion_temp_dead_after,
};

/// Fuse global `type(arg) is T` / `type(arg) is not T` expressions and
/// conditional branches into [`Insn::TypeIsGlobal`] / [`Insn::TypeIsGlobalJump`]
/// (#4154).
///
/// Runs right after source-table remapping and exception-table construction (and
/// before `pass_rotate_for_loops`) so:
/// - Exact same-line and same-exception-handler checks guarantee 100% CPython
///   traceback line and handler parity.
/// - Compaction updates jump offsets, `exc_table`, `lineno_table`, and
///   `col_table` in lockstep.
/// - Subsequent `pass_rotate_for_loops` still rotates enclosing `for` loops.
#[allow(clippy::too_many_arguments)]
pub(in crate::optimizer) fn pass_type_is_fusion(
    mut insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &[InsnDesc],
    names: &[pyrust_core::Symbol],
    num_locals: u32,
    exc_table: &mut Vec<u32>,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    let n = insns.len();
    if n < 4 || fusion_has_dynamic_except_bail(&insns, exc_table, ctx) {
        return insns;
    }
    if !names.iter().any(|name| name.as_str() == "type") {
        return insns;
    }

    let mut keep = vec![true; n];
    let mut fused_any = false;
    {
        let is_jump_target = fusion_jump_targets(&insns, exc_table, ctx);
        let escaping_temps =
            compute_fusion_escaping_temps(&insns, descs, &is_jump_target, num_locals);

        let mut i = 0usize;
        while i + 3 < n {
            let Insn::LoadGlobal(call_reg, type_name_idx) = insns[i] else {
                i += 1;
                continue;
            };
            if names
                .get(type_name_idx as usize)
                .is_none_or(|name| name.as_str() != "type")
            {
                i += 1;
                continue;
            }

            // Support both the 5-insn shape (`LoadGlobal type; Move arg; Call 1;
            // LoadGlobal T; BinOp/CmpJump`) and the 4-insn shape when `arg` was
            // already materialized directly in `call_reg + 1`.
            let (has_move, arg_reg, call_idx) = if i + 4 < n
                && let Insn::Move(arg_slot, src) = insns[i + 1]
                && arg_slot == call_reg + 1
                && src != call_reg
                && matches!(insns[i + 2], Insn::Call(c, 1) if c == call_reg)
            {
                (true, src, i + 2)
            } else if matches!(insns[i + 1], Insn::Call(c, 1) if c == call_reg) {
                (false, call_reg + 1, i + 1)
            } else {
                i += 1;
                continue;
            };

            let target_load_idx = call_idx + 1;
            let cmp_idx = call_idx + 2;
            if cmp_idx >= n {
                i += 1;
                continue;
            }
            let Insn::LoadGlobal(target_reg, target_name_idx) = insns[target_load_idx] else {
                i += 1;
                continue;
            };
            if target_reg == call_reg {
                i += 1;
                continue;
            }

            if !fusion_interior_ok(i, cmp_idx, &is_jump_target, exc_table, &locs.linenos) {
                i += 1;
                continue;
            }

            let temp_dead = |dst: Option<u32>, r: u32| -> bool {
                dst == Some(r)
                    || fusion_temp_dead_after(
                        &insns,
                        descs,
                        &is_jump_target,
                        &escaping_temps,
                        None,
                        num_locals,
                        cmp_idx,
                        r,
                    )
            };
            let temps_dead = |dst: Option<u32>| -> bool {
                temp_dead(dst, call_reg)
                    && (!has_move || temp_dead(dst, call_reg + 1))
                    && temp_dead(dst, target_reg)
            };

            let fused = match insns[cmp_idx] {
                Insn::BinOp(dst, lhs, op @ (BinaryOp::Is | BinaryOp::IsNot), rhs)
                    if lhs == call_reg && rhs == target_reg && temps_dead(Some(dst)) =>
                {
                    Some(Insn::TypeIsGlobal {
                        dst,
                        arg: arg_reg,
                        type_name_idx,
                        target_name_idx,
                        is_not: matches!(op, BinaryOp::IsNot),
                    })
                }
                Insn::CmpJumpIfFalse(lhs, op @ (BinaryOp::Is | BinaryOp::IsNot), rhs, offset)
                    if lhs == call_reg && rhs == target_reg && temps_dead(None) =>
                {
                    // CmpJumpIfFalse(Is) jumps when matched == false;
                    // CmpJumpIfFalse(IsNot) jumps when matched == true.
                    Some(Insn::TypeIsGlobalJump {
                        arg: arg_reg,
                        type_name_idx,
                        target_name_idx,
                        jump_if_match: matches!(op, BinaryOp::IsNot),
                        offset,
                    })
                }
                Insn::CmpJumpIfTrue(lhs, op @ (BinaryOp::Is | BinaryOp::IsNot), rhs, offset)
                    if lhs == call_reg && rhs == target_reg && temps_dead(None) =>
                {
                    // CmpJumpIfTrue(Is) jumps when matched == true;
                    // CmpJumpIfTrue(IsNot) jumps when matched == false.
                    Some(Insn::TypeIsGlobalJump {
                        arg: arg_reg,
                        type_name_idx,
                        target_name_idx,
                        jump_if_match: matches!(op, BinaryOp::Is),
                        offset,
                    })
                }
                _ => None,
            };

            if let Some(fused_insn) = fused {
                for k in keep.iter_mut().take(cmp_idx).skip(i) {
                    *k = false;
                }
                insns[cmp_idx] = fused_insn;
                locs.clear_col(cmp_idx);
                fused_any = true;
                i = cmp_idx + 1;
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
