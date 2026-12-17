// Data-flow propagation passes.

mod backedge_threading;
mod constant_pool;
mod copy;
mod loop_inversion;

pub(super) use backedge_threading::pass_thread_loop_exit_backedges;
pub(super) use constant_pool::{pass_compact_consts, pass_compact_descs};
#[cfg(test)]
pub(super) use copy::pass_copy_prop;
pub(super) use copy::pass_copy_prop_tracked;
pub(super) use loop_inversion::{pass_loop_inversion, pass_trivial_nop};
