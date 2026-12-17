use crate::bytecode::Insn;

/// Whether executing `insn` can invalidate optimizer facts about named-local
/// registers without an explicit write to those registers in the bytecode.
///
/// Delegates to the exhaustive single source of truth in
/// [`crate::bytecode::insn_meta::insn_effects`].
#[inline]
pub(super) fn may_invalidate_named_locals(insn: &Insn) -> bool {
    crate::bytecode::insn_meta::insn_effects(insn)
        .contains(crate::bytecode::insn_meta::InsnEffects::MAY_INVALIDATE_NAMED_LOCALS)
}

/// Instructions that only the late-stage guarded passes (`pass_int_loop_version`,
/// `pass_inline_leaf_binop`, `pass_type_is_fusion`, `pass_builtin_call_fusion`,
/// `pass_rotate_for_loops`) may produce.
#[inline]
pub(super) fn is_late_stage_guard_insn(insn: &Insn) -> bool {
    crate::bytecode::insn_meta::insn_effects(insn)
        .contains(crate::bytecode::insn_meta::InsnEffects::LATE_STAGE_GUARD)
}

/// Debug-build guard for passes that must run before the late-stage producers.
/// See [`is_late_stage_guard_insn`].
#[inline]
pub(super) fn debug_assert_no_late_stage_insns(insns: &[Insn], pass: &str) {
    if cfg!(debug_assertions)
        && let Some(found) = insns.iter().find(|insn| is_late_stage_guard_insn(insn))
    {
        panic!(
            "{pass} ran after a late-stage guarded pass: {found:?} in its input; \
             this pass does not model late-stage opcodes and would miscompile"
        );
    }
}

/// Whether `insn` ends a basic block (branches or terminates with no fallthrough).
#[inline]
pub(super) fn insn_ends_basic_block(insn: &Insn) -> bool {
    crate::bytecode::insn_meta::ends_basic_block(insn)
}

/// Conservative classifier for instructions that can raise an exception at
/// runtime (and therefore transfer control to the innermost active exception
/// handler when executed inside a `try` region).
#[inline]
pub(super) fn insn_may_raise(insn: &Insn) -> bool {
    crate::bytecode::insn_meta::insn_effects(insn)
        .contains(crate::bytecode::insn_meta::InsnEffects::MAY_RAISE)
}

/// Returns `true` for instructions that unconditionally terminate the current
/// execution path with no fallthrough: `Return`, `ReturnNone`, and `Raise*`.
#[inline]
pub(super) fn is_terminator(insn: &Insn) -> bool {
    crate::bytecode::insn_meta::insn_effects(insn)
        .contains(crate::bytecode::insn_meta::InsnEffects::TERMINATOR)
}

/// Does `insn` change control flow non-trivially? Used by dead-store analysis
/// to bail before incorrectly concluding that a later write kills an earlier
/// store along all paths.
#[inline]
pub(super) fn is_control_flow(insn: &Insn) -> bool {
    crate::bytecode::insn_meta::insn_effects(insn)
        .contains(crate::bytecode::insn_meta::InsnEffects::CONTROL_FLOW)
}
