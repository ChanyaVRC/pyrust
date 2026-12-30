/* PyImport_*, PyNumber_Index, PyLong_{AsUnsignedLongLong,FromUnsignedLong,FromVoidPtr},
 * PyUnicode_{AsEncodedString,InternInPlace} and PyTraceBack_Print (Py_LIMITED_API 3.12).
 * Results are checked against CPython 3.12. */
#define Py_LIMITED_API 0x030c0000
#include <Python.h>
#include <stdint.h>

static PyObject *import_name(PyObject *self, PyObject *name) { return PyImport_Import(name); }

static PyObject *import_cstr(PyObject *self, PyObject *name) {
    const char *s = PyUnicode_AsUTF8AndSize(name, NULL);
    return s == NULL ? NULL : PyImport_ImportModule(s);
}

static PyObject *number_index(PyObject *self, PyObject *o) { return PyNumber_Index(o); }

static PyObject *as_unsigned(PyObject *self, PyObject *o) {
    unsigned long long v = PyLong_AsUnsignedLongLong(o);
    if (v == (unsigned long long)-1 && PyErr_Occurred()) return NULL;
    return PyLong_FromUnsignedLongLong(v);
}

static PyObject *from_unsigned_long(PyObject *self, PyObject *o) {
    unsigned long long v = PyLong_AsUnsignedLongLong(o);
    if (v == (unsigned long long)-1 && PyErr_Occurred()) return NULL;
    return PyLong_FromUnsignedLong((unsigned long)v);
}

static PyObject *from_void_ptr(PyObject *self, PyObject *o) {
    unsigned long long v = PyLong_AsUnsignedLongLong(o);
    if (v == (unsigned long long)-1 && PyErr_Occurred()) return NULL;
    return PyLong_FromVoidPtr((void *)(uintptr_t)v);
}

/* `intern(s)` returns the canonical string equal to `s`. */
static PyObject *intern_str(PyObject *self, PyObject *s) {
    Py_INCREF(s);
    PyUnicode_InternInPlace(&s);
    return s;
}

static PyObject *encode(PyObject *self, PyObject *args) {
    PyObject *s, *enc, *err;
    if (PyTuple_Size(args) != 3) {
        PyErr_SetString(PyExc_TypeError, "encode() takes 3 arguments");
        return NULL;
    }
    s = PyTuple_GetItem(args, 0);
    enc = PyTuple_GetItem(args, 1);
    err = PyTuple_GetItem(args, 2);
    const char *e = enc == Py_None ? NULL : PyUnicode_AsUTF8AndSize(enc, NULL);
    const char *r = err == Py_None ? NULL : PyUnicode_AsUTF8AndSize(err, NULL);
    if (PyErr_Occurred()) return NULL;
    return PyUnicode_AsEncodedString(s, e, r);
}

static PyObject *print_tb(PyObject *self, PyObject *args) {
    if (PyTuple_Size(args) != 2) {
        PyErr_SetString(PyExc_TypeError, "print_tb() takes 2 arguments");
        return NULL;
    }
    if (PyTraceBack_Print(PyTuple_GetItem(args, 0), PyTuple_GetItem(args, 1)) < 0) return NULL;
    Py_RETURN_NONE;
}

/* Not run against CPython: PyRust reports a NULL exception class as a bad argument. */
static PyObject *set_null_class(PyObject *self, PyObject *unused) {
    PyErr_SetString(NULL, "x");
    return NULL;
}

static PyMethodDef methods[] = {
    {"import_name", import_name, METH_O, NULL}, {"import_cstr", import_cstr, METH_O, NULL},
    {"number_index", number_index, METH_O, NULL}, {"as_unsigned", as_unsigned, METH_O, NULL},
    {"from_unsigned_long", from_unsigned_long, METH_O, NULL},
    {"from_void_ptr", from_void_ptr, METH_O, NULL}, {"intern_str", intern_str, METH_O, NULL},
    {"encode", encode, METH_VARARGS, NULL}, {"print_tb", print_tb, METH_VARARGS, NULL},
    {"set_null_class", set_null_class, METH_NOARGS, NULL},
    {NULL, NULL, 0, NULL}};

static PyModuleDef_Slot slots[] = {
    {Py_mod_multiple_interpreters, Py_MOD_PER_INTERPRETER_GIL_SUPPORTED}, {0, NULL}};

static struct PyModuleDef moduledef = {
    PyModuleDef_HEAD_INIT, "capi_fixture_misc", NULL, 0, methods, slots, NULL, NULL, NULL};

PyMODINIT_FUNC PyInit_capi_fixture_misc(void) { return PyModuleDef_Init(&moduledef); }
