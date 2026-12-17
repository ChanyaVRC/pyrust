// Elimination and code-motion passes.

mod dead_stores;
mod pre;

pub(super) use dead_stores::pass_dead_store_elim;
pub(super) use pre::pass_pre;
