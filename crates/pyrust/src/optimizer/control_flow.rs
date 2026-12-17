// Control-flow analysis and rewriting helpers.

mod builtin_call_fusion;
mod compaction;
mod cross_jumping;
mod ctx;
mod dict_get_add_store_fusion;
mod exception_regions;
mod exception_table;
mod for_loop_rotation;
mod fusion_common;
mod string_concat;
mod type_is_fusion;

use crate::bytecode::Insn;

pub(super) use builtin_call_fusion::pass_builtin_call_fusion;
#[cfg(test)]
pub(super) use compaction::compact;
pub(super) use compaction::{
    BytecodeStream, EMPTY_CARET_SPAN, SourceLocs, SourceLocsBuilder, compact_with_locs,
    rewrite_offsets_with,
};
pub(super) use cross_jumping::pass_cross_jump;
pub(super) use ctx::BytecodeCtx;
pub(super) use dict_get_add_store_fusion::pass_dict_get_add_store_fusion;
#[cfg(test)]
pub(super) use exception_regions::analyze_active_handler_stacks;
pub(crate) use exception_table::EXC_NO_HANDLER;
pub(super) use exception_table::build_exc_table_with_locs;
#[cfg(test)]
pub(super) use exception_table::{build_exc_table, has_exception_handlers};
pub(super) use for_loop_rotation::pass_rotate_for_loops;
pub(super) use fusion_common::fusion_has_dynamic_except_bail;
#[cfg(test)]
pub(super) use string_concat::apply_str_regs_transfer;
pub(super) use string_concat::pass_concat_merge;
pub(super) use type_is_fusion::pass_type_is_fusion;

/// Extract the PC-relative jump field from an instruction, when present.
///
/// Delegates to the exhaustive single source of truth in
/// [`crate::bytecode::insn_meta::jump_offset`].
#[inline]
pub(super) fn insn_jump_off(insn: &Insn) -> Option<i32> {
    crate::bytecode::insn_meta::jump_offset(insn)
}
