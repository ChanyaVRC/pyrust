// ─── Copy propagation ─────────────────────────────────────────────────────────

use crate::bytecode::{
    DictMergeKwCallDesc, Insn, InsnDesc, ListExtendCallDesc, MatchExceptStarDesc, NO_ASSERT_MSG,
    SetItemKwCallDesc, push_desc,
};
use crate::optimizer::control_flow::BytecodeCtx;
use crate::optimizer::effects::{debug_assert_no_late_stage_insns, may_invalidate_named_locals};
use crate::optimizer::register_analysis::{for_each_write, kwcall_name_subst};

/// Eliminate `Move(dst, src)` instructions by substituting `src` for all reads
/// of `dst` within the same basic block.
///
/// Algorithm (forward dataflow within basic blocks):
/// 1. Maintain a `copies` map: `dst → canonical_src`.
/// 2. At each jump target (instruction reachable from >1 predecessor), clear
///    `copies` — we cannot guarantee what was in `src` on all incoming paths.
/// 3. For each instruction: substitute reads of any key in `copies` with the
///    canonical source, kill entries whose key or value is overwritten, and
///    record new `Move(dst, src)` pairs.
///
/// After substitution, `Move(r, r)` becomes trivial and is removed by the
/// subsequent `pass_trivial_nop`.
///
/// Reference: GCC `-ftree-copy-prop`; Shi/Gregg/Beatty/Ertl *VEE'05*.
#[cfg(test)]
pub(in crate::optimizer) fn pass_copy_prop(
    insns: Vec<Insn>,
    descs: &mut Vec<InsnDesc>,
    num_locals: u32,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    pass_copy_prop_tracked(insns, descs, num_locals, ctx).0
}

pub(in crate::optimizer) fn pass_copy_prop_tracked(
    mut insns: Vec<Insn>,
    descs: &mut Vec<InsnDesc>,
    num_locals: u32,
    ctx: &mut BytecodeCtx,
) -> (Vec<Insn>, bool) {
    debug_assert_no_late_stage_insns(&insns, "pass_copy_prop");
    use std::collections::HashMap;

    let n = insns.len();
    if n == 0
        || !insns
            .iter()
            .any(|i| matches!(i, Insn::Move(d, s) if d != s))
    {
        return (insns, false);
    }

    // Step 1: reuse cached jump target indices from BytecodeCtx so we can reset
    // copies at block boundaries.  Copy propagation only substitutes register
    // operands and never alters CFG structure.
    let is_target = ctx.is_jump_target(&insns);

    // Step 2: in-place forward pass (zero Vec<Insn> allocation).
    let changed = std::cell::Cell::new(false);
    let s = |copies: &HashMap<u32, u32>, r: u32| -> u32 {
        if let Some(&canon) = copies.get(&r) {
            changed.set(true);
            canon
        } else {
            r
        }
    };

    let mut copies: HashMap<u32, u32> = HashMap::new();

    for (i, slot) in insns.iter_mut().enumerate() {
        if i == 0 || is_target[i] {
            copies.clear();
        }

        if copies.is_empty() {
            if let Insn::Move(dst, src) = &*slot
                && dst != src
            {
                copies.insert(*dst, *src);
            }
            continue;
        }

        // Substitute source registers in place.
        let insn = std::mem::replace(slot, Insn::ReturnNone);
        let insn = match insn {
            Insn::Move(dst, src) => Insn::Move(dst, s(&copies, src)),
            Insn::Return(src) => Insn::Return(s(&copies, src)),
            Insn::PrintExpr(v) => Insn::PrintExpr(s(&copies, v)),
            Insn::RaiseValue(v) => Insn::RaiseValue(s(&copies, v)),
            Insn::RaiseExceptStarResidual(v) => Insn::RaiseExceptStarResidual(s(&copies, v)),
            Insn::RaiseAssert(v) => Insn::RaiseAssert(if v == NO_ASSERT_MSG {
                NO_ASSERT_MSG
            } else {
                s(&copies, v)
            }),
            Insn::RaiseFrom(exc, cause) => Insn::RaiseFrom(s(&copies, exc), s(&copies, cause)),
            Insn::JumpIfFalse(cond, k) => Insn::JumpIfFalse(s(&copies, cond), k),
            Insn::JumpIfTrue(cond, k) => Insn::JumpIfTrue(s(&copies, cond), k),
            Insn::UnaryOp(dst, op, src) => Insn::UnaryOp(dst, op, s(&copies, src)),
            Insn::BinOp(dst, lhs, op, rhs) => {
                Insn::BinOp(dst, s(&copies, lhs), op, s(&copies, rhs))
            }
            Insn::BinOpInPlace(dst, lhs, op, rhs) => {
                Insn::BinOpInPlace(dst, s(&copies, lhs), op, s(&copies, rhs))
            }
            // For an augmented BinOpConst/BinOpImm (is_aug == true) the `lhs`
            // register is the in-place target (`x op= c`); do NOT copy-propagate
            // it, since the mutation must apply to that exact register.  Plain
            // (is_aug == false) fused ops are pure and may have lhs substituted.
            // The `is_aug` flag is carried through unchanged (issue #1874).
            Insn::BinOpConst(dst, lhs, op, c, is_aug) => {
                let new_lhs = if is_aug { lhs } else { s(&copies, lhs) };
                Insn::BinOpConst(dst, new_lhs, op, c, is_aug)
            }
            Insn::BinOpImm(dst, lhs, op, imm, is_aug) => {
                let new_lhs = if is_aug { lhs } else { s(&copies, lhs) };
                Insn::BinOpImm(dst, new_lhs, op, imm, is_aug)
            }
            Insn::CmpJumpIfFalse(lhs, op, rhs, k) => {
                Insn::CmpJumpIfFalse(s(&copies, lhs), op, s(&copies, rhs), k)
            }
            Insn::CmpJumpIfTrue(lhs, op, rhs, k) => {
                Insn::CmpJumpIfTrue(s(&copies, lhs), op, s(&copies, rhs), k)
            }
            Insn::CmpJumpIfFalseConst(lhs, op, c, k) => {
                Insn::CmpJumpIfFalseConst(s(&copies, lhs), op, c, k)
            }
            Insn::CmpJumpIfTrueConst(lhs, op, c, k) => {
                Insn::CmpJumpIfTrueConst(s(&copies, lhs), op, c, k)
            }
            // In-place mutation instructions: substitute only the VALUE arg, not the
            // container/receiver — substituting the receiver would redirect the
            // mutation to the original allocation (copy propagation is only valid for
            // reads; deep-copied containers are independent allocations).
            Insn::SetAdd(st, val) => Insn::SetAdd(st, s(&copies, val)),
            Insn::SumStep(cell, val) => Insn::SumStep(cell, s(&copies, val)),
            Insn::ListAppend(lst, val) => Insn::ListAppend(lst, s(&copies, val)),
            Insn::ListExtend(lst, src) => Insn::ListExtend(lst, s(&copies, src)),
            Insn::ListExtendCall(desc_idx) => {
                let old = *descs[desc_idx as usize].as_list_extend_call();
                let updated = ListExtendCallDesc {
                    list: old.list,
                    src: s(&copies, old.src),
                    name: kwcall_name_subst(old.name, |r| s(&copies, r)),
                };
                if updated == old {
                    Insn::ListExtendCall(desc_idx)
                } else {
                    Insn::ListExtendCall(push_desc(descs, InsnDesc::ListExtendCall(updated)))
                }
            }
            Insn::DictUpdate(dct, other) => Insn::DictUpdate(dct, s(&copies, other)),
            Insn::DictMergeKwCall(desc_idx) => {
                let old = *descs[desc_idx as usize].as_dict_merge_kw_call();
                let updated = DictMergeKwCallDesc {
                    dict: old.dict,
                    src: s(&copies, old.src),
                    name: kwcall_name_subst(old.name, |r| s(&copies, r)),
                };
                if updated == old {
                    Insn::DictMergeKwCall(desc_idx)
                } else {
                    Insn::DictMergeKwCall(push_desc(descs, InsnDesc::DictMergeKwCall(updated)))
                }
            }
            Insn::SetItemKwCall(desc_idx) => {
                let old = *descs[desc_idx as usize].as_set_item_kw_call();
                let updated = SetItemKwCallDesc {
                    dict: old.dict,
                    key: s(&copies, old.key),
                    val: s(&copies, old.val),
                    name: kwcall_name_subst(old.name, |r| s(&copies, r)),
                };
                if updated == old {
                    Insn::SetItemKwCall(desc_idx)
                } else {
                    Insn::SetItemKwCall(push_desc(descs, InsnDesc::SetItemKwCall(updated)))
                }
            }
            Insn::SetAttr(obj, n, val) => Insn::SetAttr(obj, n, s(&copies, val)),
            Insn::SetTypeVarAttr(obj, n, val) => Insn::SetTypeVarAttr(obj, n, s(&copies, val)),
            Insn::DeleteAttr(obj, n) => Insn::DeleteAttr(obj, n),
            Insn::SetItem(obj, idx, val) => Insn::SetItem(obj, s(&copies, idx), s(&copies, val)),
            Insn::DeleteItem(obj, idx) => Insn::DeleteItem(obj, s(&copies, idx)),
            Insn::GetAttr(dst, obj, n) => Insn::GetAttr(dst, s(&copies, obj), n),
            Insn::GetAttrForWith(dst, obj, n, me) => {
                Insn::GetAttrForWith(dst, s(&copies, obj), n, me)
            }
            Insn::ImportFromAttr(dst, obj, n) => Insn::ImportFromAttr(dst, s(&copies, obj), n),
            Insn::GetItem(dst, obj, idx) => Insn::GetItem(dst, s(&copies, obj), s(&copies, idx)),
            Insn::GetIter(slot, src) => Insn::GetIter(slot, s(&copies, src)),
            Insn::BuildListReserve(dst, src) => Insn::BuildListReserve(dst, s(&copies, src)),
            Insn::BuildDictReserve(dst, src) => Insn::BuildDictReserve(dst, s(&copies, src)),
            Insn::GetAwaitable(dst, src) => Insn::GetAwaitable(dst, s(&copies, src)),
            Insn::Unpack(dst, src, n) => Insn::Unpack(dst, s(&copies, src), n),
            Insn::UnpackEx {
                src,
                before,
                after,
                dst_base,
            } => Insn::UnpackEx {
                src: s(&copies, src),
                before,
                after,
                dst_base,
            },
            Insn::CheckLocal(r, n) => Insn::CheckLocal(s(&copies, r), n),
            Insn::MatchExcept(r, k) => Insn::MatchExcept(s(&copies, r), k),
            // MatchExceptStar writes BOTH `src` (the narrowed residual group)
            // and `dst` (the matched subgroup); only `r` (the exception type)
            // is a pure read operand.  Substituting `src` or `dst` would
            // redirect the in-place write onto an aliased register!
            Insn::MatchExceptStar(desc_idx, k) => {
                let old = *descs[desc_idx as usize].as_match_except_star();
                let updated = MatchExceptStarDesc {
                    type_reg: s(&copies, old.type_reg),
                    src_group: old.src_group,
                    matched_dst: old.matched_dst,
                };
                if updated == old {
                    Insn::MatchExceptStar(desc_idx, k)
                } else {
                    Insn::MatchExceptStar(push_desc(descs, InsnDesc::MatchExceptStar(updated)), k)
                }
            }
            // Only the `super` callee is a pure read; `func` / `recv` are the
            // two registers this instruction defines.
            Insn::LoadSuperMethod {
                func,
                recv,
                callee,
                name_idx,
            } => Insn::LoadSuperMethod {
                func,
                recv,
                callee: s(&copies, callee),
                name_idx,
            },
            // Only the context manager is a pure read; `dst` / `method` are the
            // two registers this instruction defines (#4033).
            Insn::LoadSpecialForWith {
                dst,
                method,
                obj,
                name_idx,
                proto,
            } => Insn::LoadSpecialForWith {
                dst,
                method,
                obj: s(&copies, obj),
                name_idx,
                proto,
            },
            Insn::StoreGlobal(n, src) => Insn::StoreGlobal(n, s(&copies, src)),
            Insn::StoreCell(n, src) => Insn::StoreCell(n, s(&copies, src)),
            Insn::SyncModuleGlobal(reg, name_idx) => {
                Insn::SyncModuleGlobal(s(&copies, reg), name_idx)
            }
            // Do NOT substitute `sent_reg`: VM `YieldFrom` clobbers
            // `regs[sent_reg]` in place (with `None` on yield and with the
            // caller's `.send(v)` payload on resume), so redirecting it onto
            // an aliased source register would corrupt that live variable.
            // Also avoid aliasing `iter_reg` onto `sent_reg`.
            Insn::YieldFrom {
                iter_reg,
                sent_reg,
                result_reg,
            } => {
                let new_iter = s(&copies, iter_reg);
                Insn::YieldFrom {
                    iter_reg: if new_iter == sent_reg {
                        iter_reg
                    } else {
                        new_iter
                    },
                    sent_reg,
                    result_reg,
                }
            }
            Insn::BuildConstKeyDict {
                dst,
                val_base,
                template_idx,
            } => {
                // Only a single-key literal reads one standalone register; multi-key
                // literals read a contiguous window that must stay aligned.
                let new_val_base =
                    if descs[template_idx as usize].as_const_key_dict().keys.len() == 1 {
                        s(&copies, val_base)
                    } else {
                        val_base
                    };
                Insn::BuildConstKeyDict {
                    dst,
                    val_base: new_val_base,
                    template_idx,
                }
            }
            // Call/BuildList/BuildTuple/etc. use a base register for a range of args;
            // do not substitute the base register as that would misalign the arg block.
            other => other,
        };

        // Python-reentry invalidation: a user callback can write a new value
        // directly into a module/exec fastlocal register (r < num_locals)
        // through a live namespace mirror.  This is not limited to explicit
        // Call instructions: arithmetic, comparison, attribute/item access,
        // iteration, formatting, hashing, and other protocols can all execute
        // Python code.  Any copy-propagation alias whose *key* is a named-local
        // register is therefore stale after such an instruction.
        //
        // We also evict entries whose *value* is a named local, because the
        // value register is the "canonical source" used in substitution; if
        // it was mutated by the callee, downstream reads that copy-prop
        // redirected to it would see the wrong (pre-call) value.
        //
        // Temporaries (r >= num_locals) are safe to retain — namespace aliases
        // cannot reach them.  Keep the effect classification shared with the
        // other named-local fact trackers so newly-added protocol opcodes are
        // barriers by default.
        if may_invalidate_named_locals(&insn) {
            copies.retain(|k, v| *k >= num_locals && *v >= num_locals);
        }

        // Kill map entries: any key or value naming a register written by
        // `insn` is stale after execution (covers single-, multi-, and
        // range-write opcodes including `YieldFrom.sent_reg`,
        // `MatchExceptStar`, `LoadSuperMethod`, `LoadSpecialForWith`,
        // `Unpack`, `UnpackEx`, `MatchClassPositional`, `LoadConst`, and
        // `Move`).
        for_each_write(&insn, descs, |dst| {
            copies.retain(|k, v| *k != dst && *v != dst);
        });
        // Move(dst, src): after killing stale aliases involving `dst` above,
        // record the new copy.
        if let Insn::Move(dst, src) = &insn {
            let canonical = *copies.get(src).unwrap_or(src);
            if dst != &canonical {
                copies.insert(*dst, canonical);
            }
        }

        *slot = insn;
    }
    (insns, changed.get())
}
