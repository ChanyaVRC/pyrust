// Loop motion, specialization, and small control-flow peepholes.

mod int_loop_versioning;
mod licm;
mod peepholes;

pub(super) use int_loop_versioning::{
    INT_LOOP_LEN_HEADER_TRIPLE, pass_int_loop_version, replace_jump_offset,
};
#[cfg(test)]
pub(super) use int_loop_versioning::{
    IntLoopRegionInsn, IntLoopVersioningResult, LenHoistSafety, classify_int_loop_region_insn,
    stub_sync_sources,
};
#[cfg(test)]
pub(super) use licm::collect_complete_loop_intervals;
pub(super) use licm::pass_licm;
pub(super) use peepholes::{pass_exit_inline, pass_not_invert};
