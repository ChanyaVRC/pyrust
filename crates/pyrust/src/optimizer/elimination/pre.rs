// ─── Partial Redundancy Elimination (PRE / Lazy Code Motion) ──────────────────

mod dataflow;
mod rewrite;
mod types;

pub(in crate::optimizer) use rewrite::pass_pre;
