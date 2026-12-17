// Register-use analysis and register-specializing passes.

mod constant_registers;
mod liveness;
mod reads;
mod writes;

pub(super) use constant_registers::pass_const_reg_prop;
pub(super) use liveness::{
    InlineBoolBuf, TempBitset, insn_is_back_edge, load_const_dead_after_use, scratch_dead_after,
    temp_reg_live_from_cfg,
};
#[cfg(test)]
pub(super) use liveness::{reg_is_read_before_next_write, slice_has_back_edge};
pub(super) use reads::{collect_reads, for_each_read, insn_reads_reg, kwcall_name_subst};
pub(super) use writes::{collect_writes, for_each_write, insn_writes_reg};
