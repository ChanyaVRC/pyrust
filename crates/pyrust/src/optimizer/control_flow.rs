// Control-flow analysis and rewriting helpers.

/// Extract the PC-relative jump field from an instruction, when present.
///
/// Delegates to the exhaustive single source of truth in
/// [`crate::bytecode::insn_meta::jump_offset`].
#[inline]
fn insn_jump_off(insn: &Insn) -> Option<i32> {
    crate::bytecode::insn_meta::jump_offset(insn)
}

include!("control_flow/ctx.rs");
include!("control_flow/exception_regions.rs");
include!("control_flow/exception_table.rs");
include!("control_flow/compaction.rs");
include!("control_flow/fusion_common.rs");
include!("control_flow/string_concat.rs");
include!("control_flow/cross_jumping.rs");
include!("control_flow/type_is_fusion.rs");
include!("control_flow/builtin_call_fusion.rs");
include!("control_flow/for_loop_rotation.rs");
