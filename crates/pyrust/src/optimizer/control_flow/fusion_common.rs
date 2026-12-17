// ─── Shared helpers for late-stage fusion passes (#4154, #4163, #4187) ───────

use crate::bytecode::{Insn, InsnDesc};
use crate::optimizer::effects::{insn_may_raise, is_control_flow, is_terminator};
use crate::optimizer::register_analysis::{
    TempBitset, for_each_read, for_each_write, insn_reads_reg,
};

use super::ctx::BytecodeCtx;

/// Dynamic-handler bail guard shared by late-stage post-`exc_table` passes
/// (`pass_type_is_fusion`, `pass_builtin_call_fusion`, `pass_rotate_for_loops`).
#[inline]
pub(in crate::optimizer) fn fusion_has_dynamic_except_bail(
    insns: &[Insn],
    exc_table: &[u32],
    ctx: &mut BytecodeCtx,
) -> bool {
    exc_table.is_empty() && ctx.has_setup_except(insns)
}

/// Return a `0..=insns.len()` slice marking every branch target and, when
/// `exc_table` is non-empty, every exception-handler target.
///
/// Borrows `ctx`'s cached `is_jump_target` directly with zero allocation when
/// `exc_table` is empty.
pub(super) fn fusion_jump_targets<'a>(
    insns: &[Insn],
    exc_table: &[u32],
    ctx: &'a mut BytecodeCtx,
) -> std::borrow::Cow<'a, [bool]> {
    let base = ctx.is_jump_target(insns);
    if exc_table.is_empty() {
        return std::borrow::Cow::Borrowed(base);
    }
    let n = insns.len();
    let mut targets = base.to_vec();
    for &handler in exc_table {
        if handler != crate::bytecode::EXC_NO_HANDLER && (handler as usize) <= n {
            targets[handler as usize] = true;
        }
    }
    std::borrow::Cow::Owned(targets)
}

/// Block-local temp liveness pre-scan shared by late-stage fusion passes:
/// returns the bitset of temp registers (`r >= num_locals`) that may escape
/// across a control-flow or exception edge.
pub(super) fn compute_fusion_escaping_temps(
    insns: &[Insn],
    descs: &[InsnDesc],
    is_jump_target: &[bool],
    num_locals: u32,
) -> TempBitset {
    let mut defined_temps = TempBitset::new();
    let mut escaping_temps = TempBitset::new();
    for (idx, insn) in insns.iter().enumerate() {
        if idx == 0 || is_jump_target[idx] {
            defined_temps.clear();
        }
        for_each_read(insn, descs, |r| {
            if r >= num_locals && !defined_temps.contains((r - num_locals) as usize) {
                escaping_temps.insert((r - num_locals) as usize);
            }
        });
        if !matches!(
            insn,
            Insn::DeleteLocal(..) | Insn::MatchClassPositional(_) | Insn::CallInlineBinOp(..)
        ) {
            for_each_write(insn, descs, |w| {
                if w >= num_locals {
                    defined_temps.insert((w - num_locals) as usize);
                }
            });
        }
        if is_terminator(insn) || matches!(insn, Insn::Jump(_)) {
            defined_temps.clear();
        }
    }
    escaping_temps
}

/// Verify that no interior instruction in `(start..=end]` is a jump/handler
/// target and that the whole fused sequence shares one exception handler and
/// one source line.
#[inline]
pub(super) fn fusion_interior_ok(
    start: usize,
    end: usize,
    is_jump_target: &[bool],
    exc_table: &[u32],
    lineno_table: &[u32],
) -> bool {
    for k in (start + 1)..=end {
        if is_jump_target[k] {
            return false;
        }
        if !exc_table.is_empty() && exc_table[k] != exc_table[start] {
            return false;
        }
        if !lineno_table.is_empty() && lineno_table[k] != lineno_table[start] {
            return false;
        }
    }
    true
}

/// Returns `true` when temp register `r` (`>= num_locals`) is provably dead on
/// every path strictly after `after_pc`.
///
/// When `allow_escaping_overwrite` is `Some(exc_table)`, also recognizes
/// straight-line unconditional overwrites of a temp that happens to escape
/// elsewhere in the function (e.g., an SSA phi-copy temp reused after a fused
/// call via `Move(r, dst)`), as long as no read, jump target, control-flow
/// branch, or guarded raising instruction precedes the overwrite.  When `None`,
/// any escaping temp is conservatively treated as live.
#[allow(clippy::too_many_arguments)]
pub(super) fn fusion_temp_dead_after(
    insns: &[Insn],
    descs: &[InsnDesc],
    is_jump_target: &[bool],
    escaping_temps: &TempBitset,
    allow_escaping_overwrite: Option<&[u32]>,
    num_locals: u32,
    after_pc: usize,
    r: u32,
) -> bool {
    if r < num_locals {
        return false;
    }
    let escapes = escaping_temps.contains((r - num_locals) as usize);
    if escapes && allow_escaping_overwrite.is_none() {
        return false;
    }
    let exc_table = allow_escaping_overwrite.unwrap_or(&[]);
    for idx in (after_pc + 1)..insns.len() {
        if is_jump_target[idx] {
            return !escapes;
        }
        if insn_reads_reg(&insns[idx], descs, r) {
            return false;
        }
        if escapes
            && (is_control_flow(&insns[idx])
                || (insn_may_raise(&insns[idx])
                    && !exc_table.is_empty()
                    && exc_table[idx] != crate::bytecode::EXC_NO_HANDLER))
        {
            return false;
        }
        if !matches!(
            insns[idx],
            Insn::MatchClassPositional(_) | Insn::CallInlineBinOp(..)
        ) {
            let mut killed = false;
            for_each_write(&insns[idx], descs, |w| {
                if w == r {
                    killed = true;
                }
            });
            if killed {
                return true;
            }
        }
        if is_terminator(&insns[idx]) || matches!(insns[idx], Insn::Jump(_)) {
            return !escapes;
        }
    }
    !escapes
}
