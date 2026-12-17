// Register-use analysis and liveness helpers.

mod liveness;
mod reads;
mod writes;

pub(super) use liveness::{InlineBoolBuf, TempBitset, insn_is_back_edge, temp_reg_live_from_cfg};
#[cfg(test)]
pub(super) use liveness::{reg_is_read_before_next_write, scratch_dead_after, slice_has_back_edge};
pub(super) use reads::{collect_reads, for_each_read, insn_reads_reg, kwcall_name_subst};
pub(super) use writes::{collect_writes, for_each_write, insn_writes_reg};
