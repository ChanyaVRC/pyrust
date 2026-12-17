// Constant-related optimizer passes, composed in pipeline order.

mod binop_const_fusion;
mod branch_folding;
mod comparison_jump_fusion;
mod dead_code;
mod jump_threading;
mod string_method_folding;
mod tuple_folding;

pub(super) use binop_const_fusion::pass_binop_const_fusion;
pub(super) use branch_folding::pass_const_branch_elim;
pub(super) use comparison_jump_fusion::pass_cmpjump_fusion;
pub(super) use dead_code::pass_dead_code;
pub(super) use jump_threading::pass_thread_jumps;
pub(super) use string_method_folding::pass_str_method_const_fold;
pub(super) use tuple_folding::pass_fold_const_tuple;
