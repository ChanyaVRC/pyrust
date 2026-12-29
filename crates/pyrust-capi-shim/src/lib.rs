//! `pyrust_capi`: the dynamic library C extension modules resolve CPython
//! C-API symbols against (`python3.dll` forwards here on Windows).
//!
//! Only symbols listed here are exported. A missing `Py*` symbol makes the
//! extension fail to load (`ImportError`) instead of crashing later.
//! The host registers its implementations once with [`pyrust_capi_init`].
//!
//! Object layouts match CPython 3.12 on 64-bit targets byte-for-byte; the
//! reference-count fast paths, the immortal singletons and the static type
//! objects live here, everything that needs interpreter state goes through
//! the host vtable.
#![allow(non_snake_case, non_upper_case_globals)]

use core::cell::{Cell, UnsafeCell};
use core::ffi::{c_char, c_int, c_long, c_longlong, c_ulong, c_ulonglong, c_void};
use core::ptr;
use core::sync::atomic::{AtomicPtr, Ordering};

/// CPython 3.12 (64-bit) `_Py_IMMORTAL_REFCNT` is `UINT_MAX`; the inline
/// `Py_INCREF`/`Py_DECREF` of extensions treat a negative low half as immortal.
const IMMORTAL_REFCNT: isize = 0xFFFF_FFFF;

/// Layout of CPython 3.12 `struct _object`.
#[repr(C)]
pub struct PyObjectHead {
    pub ob_refcnt: Cell<isize>,
    pub ob_type: Cell<*mut PyTypeObject>,
}
type PyObject = PyObjectHead;

/// Layout of CPython 3.12 `PyVarObject`.
#[repr(C)]
pub struct PyVarHead {
    pub ob_base: PyObjectHead,
    pub ob_size: Cell<isize>,
}

type Dealloc = unsafe extern "C" fn(*mut PyObject);

/// CPython 3.12 `PyTypeObject` (64-bit); fields past `tp_flags` stay zero.
#[repr(C)]
pub struct PyTypeObject {
    pub ob_base: PyVarHead,
    pub tp_name: *const c_char,
    pub tp_basicsize: isize,
    pub tp_itemsize: isize,
    pub tp_dealloc: Option<Dealloc>,
    pub tp_vectorcall_offset: isize,
    pub tp_getattr: *mut c_void,
    pub tp_setattr: *mut c_void,
    pub tp_as_async: *mut c_void,
    pub tp_repr: *mut c_void,
    pub tp_as_number: *mut c_void,
    pub tp_as_sequence: *mut c_void,
    pub tp_as_mapping: *mut c_void,
    pub tp_hash: *mut c_void,
    pub tp_call: *mut c_void,
    pub tp_str: *mut c_void,
    pub tp_getattro: *mut c_void,
    pub tp_setattro: *mut c_void,
    pub tp_as_buffer: *mut c_void,
    pub tp_flags: c_ulong,
    tail: [usize; 30],
}

/// Exported mutable data.
#[repr(transparent)]
pub struct ExportCell<T>(UnsafeCell<T>);

impl<T> ExportCell<T> {
    pub const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }
    pub const fn get(&self) -> *mut T {
        self.0.get()
    }
}

// SAFETY: contents are initialized before any extension runs and are only
// read or written through raw pointers while the host holds the GIL.
unsafe impl<T> Sync for ExportCell<T> {}

const fn head(ty: *mut PyTypeObject) -> PyObjectHead {
    PyObjectHead {
        ob_refcnt: Cell::new(IMMORTAL_REFCNT),
        ob_type: Cell::new(ty),
    }
}

const fn type_object(
    name: &'static core::ffi::CStr,
    basicsize: isize,
    itemsize: isize,
    flags: c_ulong,
) -> ExportCell<PyTypeObject> {
    ExportCell::new(PyTypeObject {
        ob_base: PyVarHead {
            ob_base: head(PyType_Type.get()),
            ob_size: Cell::new(0),
        },
        tp_name: name.as_ptr(),
        tp_basicsize: basicsize,
        tp_itemsize: itemsize,
        tp_dealloc: Some(pyrust_proxy_dealloc_entry),
        tp_vectorcall_offset: 0,
        tp_getattr: ptr::null_mut(),
        tp_setattr: ptr::null_mut(),
        tp_as_async: ptr::null_mut(),
        tp_repr: ptr::null_mut(),
        tp_as_number: ptr::null_mut(),
        tp_as_sequence: ptr::null_mut(),
        tp_as_mapping: ptr::null_mut(),
        tp_hash: ptr::null_mut(),
        tp_call: ptr::null_mut(),
        tp_str: ptr::null_mut(),
        tp_getattro: ptr::null_mut(),
        tp_setattro: ptr::null_mut(),
        tp_as_buffer: ptr::null_mut(),
        tp_flags: flags,
        tail: [0; 30],
    })
}

// `tp_flags` are the values of CPython 3.12.3's own types.
#[unsafe(no_mangle)]
pub static PyBaseObject_Type: ExportCell<PyTypeObject> = type_object(c"object", 16, 0, 529_666);
#[unsafe(no_mangle)]
pub static PyType_Type: ExportCell<PyTypeObject> = type_object(c"type", 920, 40, 2_156_420_354);
#[unsafe(no_mangle)]
pub static PyLong_Type: ExportCell<PyTypeObject> = type_object(c"int", 24, 4, 21_501_186);
#[unsafe(no_mangle)]
pub static PyBool_Type: ExportCell<PyTypeObject> = type_object(c"bool", 24, 4, 21_500_162);
#[unsafe(no_mangle)]
pub static PyFloat_Type: ExportCell<PyTypeObject> = type_object(c"float", 24, 0, 4_723_970);
#[unsafe(no_mangle)]
pub static PyUnicode_Type: ExportCell<PyTypeObject> = type_object(c"str", 64, 0, 273_159_426);
#[unsafe(no_mangle)]
pub static PyBytes_Type: ExportCell<PyTypeObject> = type_object(c"bytes", 33, 1, 138_941_698);
#[unsafe(no_mangle)]
pub static PyTuple_Type: ExportCell<PyTypeObject> = type_object(c"tuple", 24, 8, 71_849_250);
#[unsafe(no_mangle)]
pub static PyModule_Type: ExportCell<PyTypeObject> = type_object(c"module", 56, 0, 546_050);
#[unsafe(no_mangle)]
pub static PyList_Type: ExportCell<PyTypeObject> = type_object(c"list", 40, 0, 38_294_818);
#[unsafe(no_mangle)]
pub static PyDict_Type: ExportCell<PyTypeObject> = type_object(c"dict", 48, 0, 541_611_330);

// Types that are never exported: only their identity matters.
static NoneType: ExportCell<PyTypeObject> = type_object(c"NoneType", 16, 0, 528_642);
static NotImplementedType: ExportCell<PyTypeObject> =
    type_object(c"NotImplementedType", 16, 0, 528_642);
/// `ob_type` of a `PyModuleDef` returned by `PyModuleDef_Init`.
static PyModuleDef_Type: ExportCell<PyTypeObject> = type_object(c"moduledef", 56, 0, 528_642);

#[unsafe(no_mangle)]
pub static _Py_NoneStruct: ExportCell<PyObject> = ExportCell::new(head(NoneType.get()));
#[unsafe(no_mangle)]
pub static _Py_NotImplementedStruct: ExportCell<PyObject> =
    ExportCell::new(head(NotImplementedType.get()));

/// CPython 3.12 `PyLongObject` holding 0 or 1 (`lv_tag`, one digit).
#[repr(C)]
pub struct BoolStruct {
    ob_base: PyObjectHead,
    lv_tag: usize,
    digit: u32,
}

const fn bool_struct(lv_tag: usize, digit: u32) -> ExportCell<BoolStruct> {
    ExportCell::new(BoolStruct {
        ob_base: head(PyBool_Type.get()),
        lv_tag,
        digit,
    })
}

#[unsafe(no_mangle)]
pub static _Py_FalseStruct: ExportCell<BoolStruct> = bool_struct(1, 0);
#[unsafe(no_mangle)]
pub static _Py_TrueStruct: ExportCell<BoolStruct> = bool_struct(1 << 3, 1);

type Str = *const c_char;
type Obj = *mut PyObject;
type TypePtr = *mut PyTypeObject;
type Def = *mut c_void;

include!("abi.rs");

macro_rules! exc_globals {
    ($($name:ident),*) => {
        $(
            /// Set by the host when the shim is initialized.
            #[unsafe(no_mangle)]
            pub static $name: ExportCell<Obj> = ExportCell::new(ptr::null_mut());
        )*
        const EXC_SLOTS: [*mut Obj; EXC_VARS.len()] = [$($name.get()),*];
    };
}
exc_table!(exc_globals);

// SAFETY: immutable after construction; the pointees are covered by ExportCell.
unsafe impl Sync for ShimData {}

static SHIM_DATA: ShimData = ShimData {
    abi_version: SHIM_ABI_VERSION,
    vtable_len: (size_of::<HostVTable>() / size_of::<usize>()) as u32,
    none: _Py_NoneStruct.get(),
    true_: _Py_TrueStruct.get().cast(),
    false_: _Py_FalseStruct.get().cast(),
    not_implemented: _Py_NotImplementedStruct.get(),
    object_type: PyBaseObject_Type.get(),
    type_type: PyType_Type.get(),
    long_type: PyLong_Type.get(),
    bool_type: PyBool_Type.get(),
    float_type: PyFloat_Type.get(),
    unicode_type: PyUnicode_Type.get(),
    bytes_type: PyBytes_Type.get(),
    tuple_type: PyTuple_Type.get(),
    module_type: PyModule_Type.get(),
    module_def_type: PyModuleDef_Type.get(),
    list_type: PyList_Type.get(),
    dict_type: PyDict_Type.get(),
    exc: EXC_SLOTS,
};

static VTABLE: AtomicPtr<HostVTable> = AtomicPtr::new(ptr::null_mut());

fn host() -> Option<&'static HostVTable> {
    // SAFETY: `pyrust_capi_init` requires the vtable to live for the rest of
    // the process, so a non-null pointer is always valid.
    unsafe { VTABLE.load(Ordering::Acquire).as_ref() }
}

/// Expands the entries of `abi.rs` into `HostVTable` and the forwarding exports.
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

capi_table_entries!(capi_table);

/// `tp_dealloc` of the static types: a plain `fn` so it can sit in a `static`.
unsafe extern "C" fn pyrust_proxy_dealloc_entry(op: *mut PyObject) {
    pyrust_proxy_dealloc(op);
}

// ── Reference counting (inline fast paths, no host call) ───────────────────

/// # Safety
/// `op` must point to a live object.
unsafe fn incref(op: *mut PyObject) {
    // SAFETY: caller contract.
    let rc = unsafe { &(*op).ob_refcnt };
    // Immortal objects (negative low half) keep their count.
    if (rc.get() as i32) >= 0 {
        rc.set(rc.get() + 1);
    }
}

/// # Safety
/// `op` must point to a live object whose reference the caller owns.
unsafe fn decref(op: *mut PyObject) {
    // SAFETY: caller contract.
    let rc = unsafe { &(*op).ob_refcnt };
    let n = rc.get();
    if (n as i32) < 0 {
        return;
    }
    rc.set(n - 1);
    if n == 1 {
        // SAFETY: the count just reached zero, so `op` is dead after this call.
        unsafe { _Py_Dealloc(op) };
    }
}

/// # Safety
/// `op` must be null or a live object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Py_IncRef(op: *mut PyObject) {
    if !op.is_null() {
        // SAFETY: non-null, caller contract.
        unsafe { incref(op) };
    }
}

/// # Safety
/// `op` must be a live object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Py_IncRef(op: *mut PyObject) {
    // SAFETY: caller contract.
    unsafe { incref(op) };
}

/// # Safety
/// `op` must be null or an object whose reference the caller owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Py_DecRef(op: *mut PyObject) {
    if !op.is_null() {
        // SAFETY: non-null, caller contract.
        unsafe { decref(op) };
    }
}

/// # Safety
/// `op` must be an object whose reference the caller owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Py_DecRef(op: *mut PyObject) {
    // SAFETY: caller contract.
    unsafe { decref(op) };
}

/// # Safety
/// `op` must be a live object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Py_NewRef(op: *mut PyObject) -> *mut PyObject {
    // SAFETY: caller contract.
    unsafe { incref(op) };
    op
}

/// # Safety
/// `op` must be an object whose count just reached zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Py_Dealloc(op: *mut PyObject) {
    // SAFETY: every live object has a type object.
    let ty = unsafe { (*op).ob_type.get() };
    if !is_static_type(ty) {
        // An instance of a Python class: its type is a class proxy.
        pyrust_proxy_dealloc(op);
    } else if let Some(dealloc) = unsafe { (*ty).tp_dealloc } {
        // SAFETY: `tp_dealloc` of the static type `ty` accepts its instances.
        unsafe { dealloc(op) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn Py_IsInitialized() -> c_int {
    host().is_some() as c_int
}

/// Whether `ty` is one of the shim's own static types. Any other `ob_type` is
/// a class proxy (the type of an instance of a Python class), which is only the
/// 24-byte head of a proxy and not a full `PyTypeObject`.
fn is_static_type(ty: *mut PyTypeObject) -> bool {
    [
        PyBaseObject_Type.get(),
        PyType_Type.get(),
        PyLong_Type.get(),
        PyBool_Type.get(),
        PyFloat_Type.get(),
        PyUnicode_Type.get(),
        PyBytes_Type.get(),
        PyTuple_Type.get(),
        PyModule_Type.get(),
        PyList_Type.get(),
        PyDict_Type.get(),
        NoneType.get(),
        NotImplementedType.get(),
        PyModuleDef_Type.get(),
    ]
    .contains(&ty)
}

/// The static types read their own `tp_flags`; a class proxy asks the host.
///
/// # Safety
/// `ty` must point to a valid type object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PyType_GetFlags(ty: *mut PyTypeObject) -> c_ulong {
    if is_static_type(ty) {
        // SAFETY: a static type is a full `PyTypeObject`.
        unsafe { (*ty).tp_flags }
    } else {
        pyrust_type_get_flags(ty.cast())
    }
}

/// Returns a new reference to `True` or `False`.
#[unsafe(no_mangle)]
pub extern "C" fn PyBool_FromLong(v: c_long) -> *mut PyObject {
    let b: *mut PyObject = if v != 0 {
        _Py_TrueStruct.get().cast()
    } else {
        _Py_FalseStruct.get().cast()
    };
    // The singletons are immortal: no count to bump.
    b
}

/// Tags `def` as a multi-phase module definition and returns it.
///
/// # Safety
/// `def` must point to a valid `PyModuleDef` that outlives the interpreter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PyModuleDef_Init(def: *mut c_void) -> *mut PyObject {
    let def: *mut PyObject = def.cast();
    // SAFETY: caller contract; `def` starts with `PyObject_HEAD`.
    unsafe {
        if (*def).ob_type.get().is_null() {
            (*def).ob_type.set(PyModuleDef_Type.get());
        }
    }
    def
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
    use core::mem::offset_of;

    #[test]
    fn object_layouts_match_cpython_312() {
        assert_eq!(size_of::<PyObjectHead>(), 16);
        assert_eq!(offset_of!(PyObjectHead, ob_refcnt), 0);
        assert_eq!(offset_of!(PyObjectHead, ob_type), 8);
        assert_eq!(size_of::<PyVarHead>(), 24);
        // Offsets from `Include/cpython/object.h` (3.12, LP64).
        assert_eq!(offset_of!(PyTypeObject, tp_name), 24);
        assert_eq!(offset_of!(PyTypeObject, tp_basicsize), 32);
        assert_eq!(offset_of!(PyTypeObject, tp_dealloc), 48);
        assert_eq!(offset_of!(PyTypeObject, tp_hash), 120);
        assert_eq!(offset_of!(PyTypeObject, tp_as_buffer), 160);
        assert_eq!(offset_of!(PyTypeObject, tp_flags), 168);
        assert_eq!(size_of::<PyTypeObject>(), 176 + 30 * 8);
        // `PyLongObject` with one digit: head, `lv_tag`, digit (+ padding).
        assert_eq!(offset_of!(BoolStruct, lv_tag), 16);
        assert_eq!(size_of::<BoolStruct>(), 32);
    }

    extern "C" fn fake_version() -> Str {
        c"fake".as_ptr()
    }
    extern "C" fn unused_void0() {}
    extern "C" fn dealloc_probe(op: Obj) {
        // SAFETY: the test passes a live head.
        unsafe { (*op).ob_refcnt.set(-7) };
    }

    #[test]
    fn immortal_and_refcount_fast_paths() {
        let head = PyObjectHead {
            ob_refcnt: Cell::new(2),
            ob_type: Cell::new(PyLong_Type.get()),
        };
        let op = &head as *const PyObjectHead as *mut PyObjectHead;
        // SAFETY: `op` is live; the count stays above zero.
        unsafe {
            Py_IncRef(op);
            assert_eq!(head.ob_refcnt.get(), 3);
            _Py_DecRef(op);
            Py_DecRef(ptr::null_mut());
            assert_eq!(head.ob_refcnt.get(), 2);
            head.ob_refcnt.set(IMMORTAL_REFCNT);
            Py_IncRef(op);
            Py_DecRef(op);
        }
        assert_eq!(head.ob_refcnt.get(), IMMORTAL_REFCNT);
        // SAFETY: statics are immortal.
        unsafe {
            Py_DecRef(_Py_NoneStruct.get());
            assert_eq!((*_Py_NoneStruct.get()).ob_refcnt.get(), IMMORTAL_REFCNT);
        }
        assert_eq!(PyBool_FromLong(5), _Py_TrueStruct.get().cast());
        assert_eq!(PyBool_FromLong(0), _Py_FalseStruct.get().cast());
    }

    // One test: the vtable is process-global, so the uninitialized phase must
    // run before registration.
    #[test]
    fn version_falls_back_until_init_then_forwards() {
        assert_eq!(Py_IsInitialized(), 0);
        // SAFETY: the shim returns a NUL-terminated static string.
        let before = unsafe { CStr::from_ptr(Py_GetVersion()) };
        assert!(before.to_str().unwrap().starts_with("3.12.3"));

        // SAFETY: null is explicitly allowed.
        assert!(unsafe { pyrust_capi_init(ptr::null()) }.is_null());

        // The slot count is checked through `vtable_len`, so build the table
        // from zeroed function pointers that are never called except below.
        let slots = size_of::<HostVTable>() / size_of::<usize>();
        let mut raw = vec![unused_void0 as *const () as usize; slots];
        raw[0] = fake_version as *const () as usize;
        let dealloc = std::mem::offset_of!(HostVTable, proxy_dealloc) / size_of::<usize>();
        raw[dealloc] = dealloc_probe as *const () as usize;
        let vtable = raw.as_ptr().cast::<HostVTable>();
        // SAFETY: `raw` outlives the process in this test (leaked below).
        let data = unsafe { pyrust_capi_init(vtable) };
        std::mem::forget(raw);
        assert!(!data.is_null());
        // SAFETY: non-null `ShimData` pointing at statics.
        let data = unsafe { &*data };
        assert_eq!(data.abi_version, SHIM_ABI_VERSION);
        assert_eq!(data.vtable_len as usize, slots);
        assert_eq!(data.none, _Py_NoneStruct.get());
        assert_eq!(data.exc[0], PyExc_BaseException.get());
        assert_eq!(EXC_VARS.len(), 17);
        assert_eq!(data.list_type, PyList_Type.get());
        assert_eq!(data.dict_type, PyDict_Type.get());
        assert_eq!(Py_IsInitialized(), 1);
        // SAFETY: `none` is `_Py_NoneStruct`.
        assert_eq!(unsafe { (*data.none).ob_refcnt.get() }, IMMORTAL_REFCNT);

        // SAFETY: the registered callback returns a NUL-terminated string.
        assert_eq!(unsafe { CStr::from_ptr(Py_GetVersion()) }, c"fake");

        // `_Py_Dealloc` dispatches through the object's type to the host slot.
        let head = PyObjectHead {
            ob_refcnt: Cell::new(1),
            ob_type: Cell::new(PyLong_Type.get()),
        };
        let op = &head as *const PyObjectHead as *mut PyObjectHead;
        // SAFETY: `op` is live and owned here.
        unsafe { Py_DecRef(op) };
        assert_eq!(head.ob_refcnt.get(), -7);
    }
}
