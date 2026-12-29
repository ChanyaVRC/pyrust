//! The host's view of the shim ABI: `HostVTable`, `ShimData` and the exception
//! variable names come from the shim's own `abi.rs`, so the two sides cannot
//! disagree about slot order or layout (only `SHIM_ABI_VERSION` guards against
//! a stale shim binary).
#![cfg(feature = "capi")]
#![allow(dead_code)]

use std::ffi::{c_char, c_int, c_long, c_longlong, c_ulong, c_ulonglong, c_void};

use super::bridge::Head;

type Obj = *mut Head;
type TypePtr = *mut c_void;
type Str = *const c_char;
type Def = *mut c_void;

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../pyrust-capi-shim/src/abi.rs"
));

macro_rules! host_vtable {
    ($(fn $name:ident => $slot:ident($($arg:ident: $ty:ty),*) -> $ret:ty, uninit: $fallback:expr;)*) => {
        /// Host implementations, one slot per shim export (filled in `api.rs`).
        #[repr(C)]
        pub struct HostVTable {
            $(pub $slot: extern "C" fn($($ty),*) -> $ret,)*
        }
    };
}
capi_table_entries!(host_vtable);

pub const VTABLE_LEN: usize = size_of::<HostVTable>() / size_of::<usize>();
