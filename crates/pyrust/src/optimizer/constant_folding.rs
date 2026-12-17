// Constant-related optimizer passes, composed in pipeline order.

mod branch_folding;
mod comparison_jump_fusion;
mod dead_code;
mod jump_threading;

pub(super) use branch_folding::pass_const_branch_elim;
pub(super) use comparison_jump_fusion::pass_cmpjump_fusion;
pub(super) use dead_code::pass_dead_code;
pub(super) use jump_threading::pass_thread_jumps;
