// The ABI shared by the shim (`lib.rs`), the host runtime (`crates/pyrust`,
// `capi_rt/abi.rs`) and `pyrust-capi-python3/build.rs`: all three `include!`
// this file, so the vtable slots, `ShimData`, the exception variables and the
// exported names cannot drift apart. (Plain `//` comments only: an included
// file may not start with `//!`.)
//
// The includer defines the aliases `Obj` (`PyObject *`), `TypePtr`
// (`PyTypeObject *`), `Str` (`const char *`) and `Def` (`PyModuleDef *`).

/// Bumped whenever the vtable, `ShimData` or the exported data changes.
pub const SHIM_ABI_VERSION: u32 = 7;

/// The `PyExc_*` variables, in the order of [`ShimData::exc`]; the host looks
/// each up in `builtins` by the name after `PyExc_`.
macro_rules! exc_table {
    ($m:ident) => {
        $m!(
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
    };
}

macro_rules! exc_var_names {
    ($($name:ident),*) => {
        pub const EXC_VARS: &[&str] = &[$(stringify!($name)),*];
    };
}
exc_table!(exc_var_names);

/// Pointers to the exported data, handed to the host by `pyrust_capi_init`.
#[repr(C)]
pub struct ShimData {
    pub abi_version: u32,
    /// Number of function pointers in `HostVTable`.
    pub vtable_len: u32,
    pub none: Obj,
    pub true_: Obj,
    pub false_: Obj,
    pub not_implemented: Obj,
    pub object_type: TypePtr,
    pub type_type: TypePtr,
    pub long_type: TypePtr,
    pub bool_type: TypePtr,
    pub float_type: TypePtr,
    pub unicode_type: TypePtr,
    pub bytes_type: TypePtr,
    pub tuple_type: TypePtr,
    pub module_type: TypePtr,
    /// `ob_type` of the value `PyModuleDef_Init` returns (multi-phase init).
    pub module_def_type: TypePtr,
    pub list_type: TypePtr,
    pub dict_type: TypePtr,
    /// The `PyExc_*` pointer variables, in [`EXC_VARS`] order.
    pub exc: [*mut Obj; EXC_VARS.len()],
}

/// Exported functions that are not vtable forwarders, and the exported data
/// other than the `PyExc_*` variables (both read by `python3.dll`'s build).
pub const INLINE_FUNCTIONS: &[&str] = &[
    "Py_IsInitialized",
    "Py_IncRef",
    "_Py_IncRef",
    "Py_DecRef",
    "_Py_DecRef",
    "Py_NewRef",
    "_Py_Dealloc",
    "PyType_GetFlags",
    "PyBool_FromLong",
    "PyModuleDef_Init",
];
pub const DATA: &[&str] = &[
    "_Py_NoneStruct",
    "_Py_TrueStruct",
    "_Py_FalseStruct",
    "_Py_NotImplementedStruct",
    "PyBaseObject_Type",
    "PyType_Type",
    "PyLong_Type",
    "PyBool_Type",
    "PyFloat_Type",
    "PyUnicode_Type",
    "PyBytes_Type",
    "PyTuple_Type",
    "PyModule_Type",
    "PyList_Type",
    "PyDict_Type",
];

/// Each entry yields a `HostVTable` slot and, in the shim, the exported C
/// function forwarding to it (`uninit` is returned before init).
macro_rules! capi_table_entries {
    ($m:ident) => {
        $m! {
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

    fn PyEval_SaveThread => py_eval_save_thread() -> *mut c_void, uninit: ptr::null_mut();
    fn PyEval_RestoreThread => py_eval_restore_thread(state: *mut c_void) -> (), uninit: ();
    fn PyGILState_Ensure => py_gilstate_ensure() -> c_int, uninit: 0;
    fn PyGILState_Release => py_gilstate_release(state: c_int) -> (), uninit: ();
    fn PyInterpreterState_Get => py_interpreter_state_get() -> *mut c_void, uninit: ptr::null_mut();
    fn PyInterpreterState_GetID => py_interpreter_state_get_id(interp: *mut c_void) -> i64, uninit: -1;

    fn PyLong_FromUnsignedLong => py_long_from_unsigned_long(v: c_ulong) -> Obj, uninit: ptr::null_mut();
    fn PyLong_FromVoidPtr => py_long_from_void_ptr(p: *mut c_void) -> Obj, uninit: ptr::null_mut();
    fn PyLong_AsUnsignedLongLong => py_long_as_unsigned_long_long(op: Obj) -> c_ulonglong,
        uninit: c_ulonglong::MAX;
    fn PyNumber_Index => py_number_index(o: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyUnicode_AsEncodedString => py_unicode_as_encoded_string(op: Obj, encoding: Str, errors: Str) -> Obj,
        uninit: ptr::null_mut();
    fn PyUnicode_InternInPlace => py_unicode_intern_in_place(p: *mut Obj) -> (), uninit: ();
    fn PyImport_Import => py_import_import(name: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyImport_ImportModule => py_import_import_module(name: Str) -> Obj, uninit: ptr::null_mut();
    fn PyTraceBack_Print => py_traceback_print(tb: Obj, file: Obj) -> c_int, uninit: -1;

    fn PyType_FromSpec => py_type_from_spec(spec: *mut c_void) -> Obj, uninit: ptr::null_mut();
    fn PyType_GetSlot => py_type_get_slot(ty: Obj, slot: c_int) -> *mut c_void, uninit: ptr::null_mut();
    fn PyType_GetName => py_type_get_name(ty: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyType_GetQualName => py_type_get_qual_name(ty: Obj) -> Obj, uninit: ptr::null_mut();
    fn PyType_IsSubtype => py_type_is_subtype(a: Obj, b: Obj) -> c_int, uninit: 0;
    fn PyType_GenericAlloc => py_type_generic_alloc(ty: Obj, nitems: isize) -> Obj, uninit: ptr::null_mut();
    fn PyType_GenericNew => py_type_generic_new(ty: Obj, args: Obj, kwargs: Obj) -> Obj,
        uninit: ptr::null_mut();
    fn PyCMethod_New => py_cmethod_new(ml: *mut c_void, slf: Obj, module: Obj, cls: Obj) -> Obj,
        uninit: ptr::null_mut();
    fn PyObject_Malloc => py_object_malloc(size: usize) -> *mut c_void, uninit: ptr::null_mut();
    fn PyObject_Free => py_object_free(p: *mut c_void) -> (), uninit: ();

    // Not CPython symbols: `tp_dealloc` of every type above, and the flags of
    // a class that is not one of the shim's static types.
    fn pyrust_proxy_dealloc => proxy_dealloc(op: Obj) -> (), uninit: ();
    fn pyrust_type_get_flags => type_get_flags(ty: Obj) -> c_ulong, uninit: 0;
        }
    };
}
