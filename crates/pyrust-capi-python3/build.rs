use std::fmt::Write as _;

// Mirrors CPython's PC/python3dll.c: every exported name forwards to the
// same name in `pyrust_capi.dll`. Keep this list equal to the exported `Py*`
// items of `pyrust-capi-shim`; CI compares both against the built DLLs. The
// `raw-dylib` imports in `src/lib.rs` are generated from it.
const FUNCTIONS: &[&str] = &[
    "Py_GetVersion",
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
    "PyModule_Create2",
    "PyModule_FromDefAndSpec2",
    "PyModule_ExecDef",
    "PyModule_GetDict",
    "PyModule_AddObjectRef",
    "PyModule_GetNameObject",
    "PyErr_SetString",
    "PyErr_SetObject",
    "PyErr_Occurred",
    "PyErr_Clear",
    "PyErr_ExceptionMatches",
    "PyErr_GivenExceptionMatches",
    "PyErr_Fetch",
    "PyErr_Restore",
    "PyErr_NormalizeException",
    "PyLong_FromLong",
    "PyLong_FromLongLong",
    "PyLong_FromSsize_t",
    "PyLong_FromUnsignedLongLong",
    "PyLong_AsLong",
    "PyLong_AsLongLong",
    "PyFloat_FromDouble",
    "PyFloat_AsDouble",
    "PyUnicode_FromString",
    "PyUnicode_FromStringAndSize",
    "PyUnicode_AsUTF8AndSize",
    "PyUnicode_AsUTF8String",
    "PyBytes_FromStringAndSize",
    "PyBytes_AsString",
    "PyBytes_Size",
    "PyTuple_New",
    "PyTuple_Size",
    "PyTuple_GetItem",
    "PyTuple_SetItem",
    "PyList_New",
    "PyList_Size",
    "PyList_GetItem",
    "PyList_SetItem",
    "PyList_Append",
    "PyDict_New",
    "PyDict_Size",
    "PyDict_GetItemWithError",
    "PyDict_SetItem",
    "PyDict_Next",
    "PyObject_GetAttr",
    "PyObject_SetAttr",
    "PyObject_SetAttrString",
    "PyObject_Call",
    "PyObject_CallObject",
    "PyObject_CallNoArgs",
    "PyObject_Str",
    "PyObject_Repr",
    "PyObject_IsTrue",
    "PyObject_Size",
    "PyObject_RichCompare",
    "PyObject_Hash",
    "PyObject_GetItem",
    "PyObject_SetItem",
    "PyObject_DelItem",
    "PyObject_IsInstance",
    "PyObject_IsSubclass",
    "PyObject_GetIter",
    "PyIter_Next",
    "PyErr_NewExceptionWithDoc",
    "PyErr_WriteUnraisable",
    "PyErr_WarnEx",
    "PyErr_PrintEx",
    "PyException_GetCause",
    "PyException_SetCause",
    "PyException_GetTraceback",
    "PyException_SetTraceback",
];
const DATA: &[&str] = &[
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
    "PyExc_BaseException",
    "PyExc_Exception",
    "PyExc_TypeError",
    "PyExc_ValueError",
    "PyExc_RuntimeError",
    "PyExc_SystemError",
    "PyExc_OverflowError",
    "PyExc_IndexError",
    "PyExc_KeyError",
    "PyExc_AttributeError",
    "PyExc_ImportError",
    "PyExc_MemoryError",
    "PyExc_UserWarning",
    "PyExc_Warning",
    "PyExc_NotImplementedError",
    "PyExc_BufferError",
    "PyExc_UnicodeDecodeError",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let mut imports = String::from(
        "#[link(name = \"pyrust_capi\", kind = \"raw-dylib\")]\nunsafe extern \"C\" {\n",
    );
    for name in FUNCTIONS {
        writeln!(imports, "    pub fn {name}();").unwrap();
    }
    for name in DATA {
        writeln!(imports, "    pub static {name}: u8;").unwrap();
    }
    imports.push_str("}\n");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("imports.rs");
    std::fs::write(out, imports).unwrap();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    for name in FUNCTIONS {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=pyrust_capi.{name}");
    }
    for name in DATA {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=pyrust_capi.{name},DATA");
    }
}
