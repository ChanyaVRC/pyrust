#![allow(clippy::needless_range_loop)]

mod constant_folding;
mod control_flow;
mod effects;
mod elimination;
mod inlining;
mod loop_motion;
mod pipeline;
mod propagation;
mod register_analysis;

pub(crate) use control_flow::EXC_NO_HANDLER;
pub(crate) use pipeline::optimize;

#[cfg(test)]
mod tests;
