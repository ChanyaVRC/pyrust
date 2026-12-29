//! Shared runtime plumbing for native-library (C ABI) bridges.

#[cfg(feature = "capi")]
mod abi;
#[cfg(feature = "capi")]
pub(crate) mod api;
#[cfg(feature = "capi")]
pub(crate) mod bridge;
#[cfg(feature = "capi")]
mod containers;
#[cfg(feature = "capi")]
mod errors;
#[cfg(feature = "capi")]
mod gil;
#[cfg(feature = "capi")]
pub(crate) mod heap;
pub(crate) mod lend;
pub(crate) mod loader;
#[cfg(feature = "capi")]
pub(crate) mod module;
