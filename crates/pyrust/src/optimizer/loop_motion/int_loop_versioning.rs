// ─── Int-loop versioning ───────────────────────────────────────────────────────

mod analysis;
mod closed_form;
mod emitter;
mod types;

#[cfg(test)]
pub(in crate::optimizer) use analysis::stub_sync_sources;
pub(in crate::optimizer) use emitter::pass_int_loop_version;
pub(in crate::optimizer) use types::{INT_LOOP_LEN_HEADER_TRIPLE, replace_jump_offset};
#[cfg(test)]
pub(in crate::optimizer) use types::{
    IntLoopRegionInsn, IntLoopVersioningResult, LenHoistSafety, classify_int_loop_region_insn,
};
