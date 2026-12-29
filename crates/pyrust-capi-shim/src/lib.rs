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

macro_rules! exc_globals {
    ($($name:ident),*) => {
        $(
            /// Set by the host when the shim is initialized.
            #[unsafe(no_mangle)]
            pub static $name: ExportCell<*mut PyObject> = ExportCell::new(ptr::null_mut());
        )*
        const EXC_SLOTS: [*mut *mut PyObject; EXC_NAMES.len()] = [$($name.get()),*];
    };
}

/// Host-side order of the `PyExc_*` pointers in [`ShimData::exc`].
pub const EXC_NAMES: [&str; 17] = [
    "BaseException",
    "Exception",
    "TypeError",
    "ValueError",
    "RuntimeError",
    "SystemError",
    "OverflowError",
    "IndexError",
    "KeyError",
    "AttributeError",
    "ImportError",
    "MemoryError",
    "UserWarning",
    "Warning",
    "NotImplementedError",
    "BufferError",
    "UnicodeDecodeError",
];
exc_globals!(
    PyExc_BaseException,
    PyExc_Exception,
    PyExc_TypeError,
    PyExc_ValueError,
    PyExc_RuntimeError,
    PyExc_SystemError,
    PyExc_OverflowError,
    PyExc_IndexError,
    PyExc_KeyError,
    PyExc_AttributeError,
    PyExc_ImportError,
    PyExc_MemoryError,
    PyExc_UserWarning,
    PyExc_Warning,
    PyExc_NotImplementedError,
    PyExc_BufferError,
    PyExc_UnicodeDecodeError
);

/// Pointers to the exported data, handed to the host by [`pyrust_capi_init`].
#[repr(C)]
pub struct ShimData {
    pub abi_version: u32,
    /// Number of function pointers in [`HostVTable`].
    pub vtable_len: u32,
    pub none: *mut PyObject,
    pub true_: *mut PyObject,
    pub false_: *mut PyObject,
    pub not_implemented: *mut PyObject,
    pub object_type: *mut PyTypeObject,
    pub type_type: *mut PyTypeObject,
    pub long_type: *mut PyTypeObject,
    pub bool_type: *mut PyTypeObject,
    pub float_type: *mut PyTypeObject,
    pub unicode_type: *mut PyTypeObject,
    pub bytes_type: *mut PyTypeObject,
    pub tuple_type: *mut PyTypeObject,
    pub module_type: *mut PyTypeObject,
    /// `ob_type` of the value `PyModuleDef_Init` returns (multi-phase init).
    pub module_def_type: *mut PyTypeObject,
    pub list_type: *mut PyTypeObject,
    pub dict_type: *mut PyTypeObject,
    /// The `PyExc_*` pointer variables, in [`EXC_NAMES`] order.
    pub exc: [*mut *mut PyObject; EXC_NAMES.len()],
}

// SAFETY: immutable after construction; the pointees are covered by ExportCell.
unsafe impl Sync for ShimData {}

pub const SHIM_ABI_VERSION: u32 = 3;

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

type Str = *const c_char;
type Obj = *mut PyObject;
type Def = *mut c_void;

capi_table! {
    fn Py_GetVersion => py_get_version() -> Str,
        uninit: c"3.12.3 (PyRust C-API uninitialized)".as_ptr();

    fn PyModule_Create2 => py_module_create2(def: Def, apiver: c_int) -> Obj, uninit: ptr::null_mut();
    fn PyModule_FromDefAndSpec2 => py_module_from_def_and_spec2(def: Def, spec: Obj, apiver: c_int) -> Obj,
        uninit: ptr::null_mut();
    fn PyModule_ExecDef => py_module_exec_def(module: Obj, def: Def) -> c_int, uninit: -1;
    fn PyModule_GetDict => py_module_get_dict(module: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyModule_AddObjectRef => py_module_add_object_ref(module: Obj, name: Str, value: Obj) -> c_int,
        uninit: -1;
    fn PyModule_GetNameObject => py_module_get_name_object(module: Obj) -> Obj, uninit: ptr::null_mut();

    fn PyErr_SetString => py_err_set_string(exc: Obj, message: Str) -> (), uninit: ();
    fn PyErr_SetObject => py_err_set_object(exc: Obj, value: Obj) -> (), uninit: ();
    fn PyErr_Occurred => py_err_occurred() -> Obj, uninit: ptr::null_mut();
    fn PyErr_Clear => py_err_clear() -> (), uninit: ();
    fn PyErr_ExceptionMatches => py_err_exception_matches(exc: Obj) -> c_int, uninit: 0;
    fn PyErr_GivenExceptionMatches => py_err_given_exception_matches(given: Obj, exc: Obj) -> c_int,
        uninit: 0;
    fn PyErr_Fetch => py_err_fetch(ty: *mut Obj, value: *mut Obj, tb: *mut Obj) -> (), uninit: ();
    fn PyErr_Restore => py_err_restore(ty: Obj, value: Obj, tb: Obj) -> (), uninit: ();
    fn PyErr_NormalizeException => py_err_normalize_exception(ty: *mut Obj, value: *mut Obj, tb: *mut Obj) -> (),
        uninit: ();

    fn PyLong_FromLong => py_long_from_long(v: c_long) -> Obj, uninit: ptr::null_mut();
    fn PyLong_FromLongLong => py_long_from_long_long(v: c_longlong) -> Obj, uninit: ptr::null_mut();
    fn PyLong_FromSsize_t => py_long_from_ssize_t(v: isize) -> Obj, uninit: ptr::null_mut();
    fn PyLong_FromUnsignedLongLong => py_long_from_unsigned_long_long(v: c_ulonglong) -> Obj,
        uninit: ptr::null_mut();
    fn PyLong_AsLong => py_long_as_long(op: Obj) -> c_long, uninit: -1;
    fn PyLong_AsLongLong => py_long_as_long_long(op: Obj) -> c_longlong, uninit: -1;

    fn PyFloat_FromDouble => py_float_from_double(v: f64) -> Obj, uninit: ptr::null_mut();
    fn PyFloat_AsDouble => py_float_as_double(op: Obj) -> f64, uninit: -1.0;

    fn PyUnicode_FromString => py_unicode_from_string(s: Str) -> Obj, uninit: ptr::null_mut();
    fn PyUnicode_FromStringAndSize => py_unicode_from_string_and_size(s: Str, size: isize) -> Obj,
        uninit: ptr::null_mut();
    fn PyUnicode_AsUTF8AndSize => py_unicode_as_utf8_and_size(op: Obj, size: *mut isize) -> Str,
        uninit: ptr::null();
    fn PyUnicode_AsUTF8String => py_unicode_as_utf8_string(op: Obj) -> Obj, uninit: ptr::null_mut();

    fn PyBytes_FromStringAndSize => py_bytes_from_string_and_size(s: Str, size: isize) -> Obj,
        uninit: ptr::null_mut();
    fn PyBytes_AsString => py_bytes_as_string(op: Obj) -> *mut c_char, uninit: ptr::null_mut();
    fn PyBytes_Size => py_bytes_size(op: Obj) -> isize, uninit: -1;

    fn PyTuple_New => py_tuple_new(size: isize) -> Obj, uninit: ptr::null_mut();
    fn PyTuple_Size => py_tuple_size(op: Obj) -> isize, uninit: -1;
    fn PyTuple_GetItem => py_tuple_get_item(op: Obj, index: isize) -> Obj, uninit: ptr::null_mut();
    fn PyTuple_SetItem => py_tuple_set_item(op: Obj, index: isize, item: Obj) -> c_int, uninit: -1;

    fn PyList_New => py_list_new(size: isize) -> Obj, uninit: ptr::null_mut();
    fn PyList_Size => py_list_size(list: Obj) -> isize, uninit: -1;
    fn PyList_GetItem => py_list_get_item(list: Obj, index: isize) -> Obj, uninit: ptr::null_mut();
    fn PyList_SetItem => py_list_set_item(list: Obj, index: isize, item: Obj) -> c_int, uninit: -1;
    fn PyList_Append => py_list_append(list: Obj, item: Obj) -> c_int, uninit: -1;

    fn PyDict_New => py_dict_new() -> Obj, uninit: ptr::null_mut();
    fn PyDict_Size => py_dict_size(dict: Obj) -> isize, uninit: -1;
    fn PyDict_GetItemWithError => py_dict_get_item_with_error(dict: Obj, key: Obj) -> Obj,
        uninit: ptr::null_mut();
    fn PyDict_SetItem => py_dict_set_item(dict: Obj, key: Obj, value: Obj) -> c_int, uninit: -1;
    fn PyDict_Next => py_dict_next(dict: Obj, pos: *mut isize, key: *mut Obj, value: *mut Obj) -> c_int,
        uninit: 0;

    fn PyObject_GetAttr => py_object_get_attr(o: Obj, name: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyObject_SetAttr => py_object_set_attr(o: Obj, name: Obj, value: Obj) -> c_int, uninit: -1;
    fn PyObject_SetAttrString => py_object_set_attr_string(o: Obj, name: Str, value: Obj) -> c_int,
        uninit: -1;
    fn PyObject_Call => py_object_call(callable: Obj, args: Obj, kwargs: Obj) -> Obj,
        uninit: ptr::null_mut();
    fn PyObject_CallObject => py_object_call_object(callable: Obj, args: Obj) -> Obj,
        uninit: ptr::null_mut();
    fn PyObject_CallNoArgs => py_object_call_no_args(callable: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyObject_Str => py_object_str(o: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyObject_Repr => py_object_repr(o: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyObject_IsTrue => py_object_is_true(o: Obj) -> c_int, uninit: -1;
    fn PyObject_Size => py_object_size(o: Obj) -> isize, uninit: -1;
    fn PyObject_RichCompare => py_object_rich_compare(a: Obj, b: Obj, op: c_int) -> Obj,
        uninit: ptr::null_mut();
    fn PyObject_Hash => py_object_hash(o: Obj) -> isize, uninit: -1;
    fn PyObject_GetItem => py_object_get_item(o: Obj, key: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyObject_SetItem => py_object_set_item(o: Obj, key: Obj, value: Obj) -> c_int, uninit: -1;
    fn PyObject_DelItem => py_object_del_item(o: Obj, key: Obj) -> c_int, uninit: -1;
    fn PyObject_IsInstance => py_object_is_instance(inst: Obj, cls: Obj) -> c_int, uninit: -1;
    fn PyObject_IsSubclass => py_object_is_subclass(sub: Obj, cls: Obj) -> c_int, uninit: -1;
    fn PyObject_GetIter => py_object_get_iter(o: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyIter_Next => py_iter_next(it: Obj) -> Obj, uninit: ptr::null_mut();

    fn PyErr_NewExceptionWithDoc => py_err_new_exception_with_doc(name: Str, doc: Str, base: Obj, dict: Obj) -> Obj,
        uninit: ptr::null_mut();
    fn PyErr_WriteUnraisable => py_err_write_unraisable(obj: Obj) -> (), uninit: ();
    fn PyErr_WarnEx => py_err_warn_ex(category: Obj, message: Str, stacklevel: isize) -> c_int, uninit: -1;
    fn PyErr_PrintEx => py_err_print_ex(set_sys_last_vars: c_int) -> (), uninit: ();
    fn PyException_GetCause => py_exception_get_cause(exc: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyException_SetCause => py_exception_set_cause(exc: Obj, cause: Obj) -> (), uninit: ();
    fn PyException_GetTraceback => py_exception_get_traceback(exc: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyException_SetTraceback => py_exception_set_traceback(exc: Obj, tb: Obj) -> c_int, uninit: -1;

    // `tp_dealloc` of every type above; not a CPython symbol.
    fn pyrust_proxy_dealloc => proxy_dealloc(op: Obj) -> (), uninit: ();
}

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
    // SAFETY: every live object has a type object; static types stay valid.
    let ty = unsafe { (*op).ob_type.get() };
    if let Some(dealloc) = unsafe { (*ty).tp_dealloc } {
        // SAFETY: `tp_dealloc` of `ty` accepts its instances.
        unsafe { dealloc(op) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn Py_IsInitialized() -> c_int {
    host().is_some() as c_int
}

/// # Safety
/// `ty` must point to a valid type object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PyType_GetFlags(ty: *mut PyTypeObject) -> c_ulong {
    // SAFETY: caller contract.
    unsafe { (*ty).tp_flags }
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
        let last = slots - 1; // `proxy_dealloc`
        raw[last] = dealloc_probe as *const () as usize;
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
        assert_eq!(EXC_NAMES.len(), 17);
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
