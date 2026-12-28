//! `pyrust_capi`: the dynamic library C extension modules resolve CPython
//! C-API symbols against (`python3.dll` forwards here on Windows).
//!
//! Only symbols listed here are exported. A missing `Py*` symbol makes the
//! extension fail to load (`ImportError`) instead of crashing later.
//! The host registers its implementations once with [`pyrust_capi_init`].
#![allow(non_snake_case, non_upper_case_globals)]

use core::cell::{Cell, UnsafeCell};
use core::ffi::{c_char, c_void};
use core::ptr;
use core::sync::atomic::{AtomicPtr, Ordering};

/// Immortal refcount (CPython 3.12 uses a larger sentinel; any value that
/// never reaches zero in practice is enough for a skeleton).
const IMMORTAL_REFCNT: isize = 0xFFFF_FFFF;

/// Layout of CPython 3.12 `struct _object`.
#[repr(C)]
pub struct PyObjectHead {
    pub ob_refcnt: Cell<isize>,
    pub ob_type: Cell<*mut c_void>,
}

/// Exported mutable data.
#[repr(transparent)]
pub struct ExportCell<T>(UnsafeCell<T>);

impl<T> ExportCell<T> {
    pub const fn get(&self) -> *mut T {
        self.0.get()
    }
}

// SAFETY: contents are initialized before any extension runs and are only
// read or written through raw pointers while the host holds the GIL.
unsafe impl<T> Sync for ExportCell<T> {}

#[unsafe(no_mangle)]
pub static _Py_NoneStruct: ExportCell<PyObjectHead> = ExportCell(UnsafeCell::new(PyObjectHead {
    ob_refcnt: Cell::new(IMMORTAL_REFCNT),
    // Filled in by the host (`NoneType`) after `pyrust_capi_init`.
    ob_type: Cell::new(ptr::null_mut()),
}));

/// Pointers to the exported data, handed to the host by [`pyrust_capi_init`].
#[repr(C)]
pub struct ShimData {
    pub abi_version: u32,
    pub none_struct: *mut PyObjectHead,
}

// SAFETY: immutable after construction; the pointee is covered by ExportCell.
unsafe impl Sync for ShimData {}

pub const SHIM_ABI_VERSION: u32 = 1;

static SHIM_DATA: ShimData = ShimData {
    abi_version: SHIM_ABI_VERSION,
    none_struct: _Py_NoneStruct.get(),
};

static VTABLE: AtomicPtr<HostVTable> = AtomicPtr::new(ptr::null_mut());

fn host() -> Option<&'static HostVTable> {
    // SAFETY: `pyrust_capi_init` requires the vtable to live for the rest of
    // the process, so a non-null pointer is always valid.
    unsafe { VTABLE.load(Ordering::Acquire).as_ref() }
}

/// Single source of truth: each entry yields a `HostVTable` slot and the
/// exported C function forwarding to it (`uninit` is returned before init).
macro_rules! capi_table {
    ($(fn $name:ident => $slot:ident($($arg:ident: $ty:ty),*) -> $ret:ty, uninit: $fallback:expr;)*) => {
        /// Host-provided implementations, one slot per exported function.
        #[repr(C)]
        pub struct HostVTable {
            $(pub $slot: extern "C" fn($($ty),*) -> $ret,)*
        }

        $(
            #[unsafe(no_mangle)]
            pub extern "C" fn $name($($arg: $ty),*) -> $ret {
                match host() {
                    Some(vtable) => (vtable.$slot)($($arg),*),
                    None => $fallback,
                }
            }
        )*
    };
}

capi_table! {
    fn Py_GetVersion => py_get_version() -> *const c_char,
        uninit: c"3.12.3 (PyRust C-API uninitialized)".as_ptr();
}

/// Registers the host vtable and returns the shim's data pointers; returns
/// null (leaving any earlier registration intact) if `vtable` is null.
///
/// # Safety
/// `vtable` must be null or point to a valid `HostVTable` that stays alive
/// and unmodified for the rest of the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pyrust_capi_init(vtable: *const HostVTable) -> *const ShimData {
    if vtable.is_null() {
        return ptr::null();
    }
    VTABLE.store(vtable.cast_mut(), Ordering::Release);
    &SHIM_DATA
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::ffi::CStr;
    use core::mem::{offset_of, size_of};

    extern "C" fn fake_version() -> *const c_char {
        c"fake".as_ptr()
    }

    #[test]
    fn object_head_matches_cpython_layout() {
        assert_eq!(size_of::<PyObjectHead>(), 2 * size_of::<usize>());
        assert_eq!(offset_of!(PyObjectHead, ob_refcnt), 0);
        assert_eq!(offset_of!(PyObjectHead, ob_type), size_of::<usize>());
    }

    // One test: the vtable is process-global, so the uninitialized phase must
    // run before registration.
    #[test]
    fn version_falls_back_until_init_then_forwards() {
        // SAFETY: the shim returns a NUL-terminated static string.
        let before = unsafe { CStr::from_ptr(Py_GetVersion()) };
        assert!(before.to_str().unwrap().starts_with("3.12.3"));

        // SAFETY: null is explicitly allowed.
        assert!(unsafe { pyrust_capi_init(ptr::null()) }.is_null());

        static VTABLE: HostVTable = HostVTable {
            py_get_version: fake_version,
        };
        // SAFETY: `VTABLE` is 'static.
        let data = unsafe { pyrust_capi_init(&VTABLE) };
        assert!(!data.is_null());
        // SAFETY: non-null `ShimData` pointing at statics.
        let data = unsafe { &*data };
        assert_eq!(data.abi_version, SHIM_ABI_VERSION);
        assert_eq!(data.none_struct, _Py_NoneStruct.get());
        // SAFETY: `none_struct` is `_Py_NoneStruct`; single-threaded test.
        assert_eq!(unsafe { (*data.none_struct).ob_refcnt.get() }, 0xFFFF_FFFF);

        // SAFETY: the registered callback returns a NUL-terminated string.
        let after = unsafe { CStr::from_ptr(Py_GetVersion()) };
        assert_eq!(after, c"fake");
    }
}
