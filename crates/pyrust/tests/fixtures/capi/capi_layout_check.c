/* Compile-time check of the object layouts the pyrust_capi shim reproduces
 * (crates/pyrust-capi-shim, `object_layouts_match_cpython_312`), against the real
 * CPython 3.12 headers (LP64 and LLP64). Deliberately built without
 * Py_LIMITED_API so PyTypeObject is complete; compiling it is the test. */
#include <Python.h>
#include <stddef.h>

/* C99-compatible static assertion (MSVC's default C mode has no _Static_assert). */
#define CHECK(name, cond) typedef char layout_##name[(cond) ? 1 : -1]

CHECK(object_size, sizeof(PyObject) == 16);
CHECK(ob_refcnt, offsetof(PyObject, ob_refcnt) == 0);
CHECK(ob_type, offsetof(PyObject, ob_type) == 8);
CHECK(var_object_size, sizeof(PyVarObject) == 24);
CHECK(ob_size, offsetof(PyVarObject, ob_size) == 16);

CHECK(tp_name, offsetof(PyTypeObject, tp_name) == 24);
CHECK(tp_basicsize, offsetof(PyTypeObject, tp_basicsize) == 32);
CHECK(tp_itemsize, offsetof(PyTypeObject, tp_itemsize) == 40);
CHECK(tp_dealloc, offsetof(PyTypeObject, tp_dealloc) == 48);
CHECK(tp_hash, offsetof(PyTypeObject, tp_hash) == 120);
CHECK(tp_as_buffer, offsetof(PyTypeObject, tp_as_buffer) == 160);
CHECK(tp_flags, offsetof(PyTypeObject, tp_flags) == 168);
CHECK(type_object_size, sizeof(PyTypeObject) == 416);

/* The host mirrors PyModuleDef as 5 head words followed by 8 fields. */
CHECK(module_def_size, sizeof(PyModuleDef) == 5 * 8 + 8 * 8);
CHECK(m_name, offsetof(PyModuleDef, m_name) == 40);
CHECK(m_slots, offsetof(PyModuleDef, m_slots) == 72);
CHECK(method_def_size, sizeof(PyMethodDef) == 32);
CHECK(ml_meth, offsetof(PyMethodDef, ml_meth) == 8);
CHECK(ml_flags, offsetof(PyMethodDef, ml_flags) == 16);
CHECK(ml_doc, offsetof(PyMethodDef, ml_doc) == 24);
