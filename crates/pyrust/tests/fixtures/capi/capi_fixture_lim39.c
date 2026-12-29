/* Phase 1A abi3 fixture, Py_LIMITED_API 3.9: single-phase init and the inline
 * (header-only) reference counting of a 3.12 header built for an older limited
 * API: Py_INCREF/Py_DECREF touch ob_refcnt directly, honour the immortal
 * singletons, and call _Py_Dealloc when a count reaches zero. */
#define Py_LIMITED_API 0x03090000
#include <Python.h>

static PyObject *type_is_long(PyObject *self, PyObject *arg) {
    return PyBool_FromLong(Py_TYPE(arg) == &PyLong_Type);
}

static PyObject *type_is_str(PyObject *self, PyObject *arg) {
    return PyBool_FromLong(Py_TYPE(arg) == &PyUnicode_Type);
}

/* (refcount after INCREF - before, refcount after DECREF - before) */
static PyObject *refcount_delta(PyObject *self, PyObject *arg) {
    Py_ssize_t before = Py_REFCNT(arg);
    Py_INCREF(arg);
    Py_ssize_t after_incref = Py_REFCNT(arg);
    Py_DECREF(arg);
    Py_ssize_t after_decref = Py_REFCNT(arg);
    PyObject *t = PyTuple_New(2);
    PyTuple_SetItem(t, 0, PyLong_FromSsize_t(after_incref - before));
    PyTuple_SetItem(t, 1, PyLong_FromSsize_t(after_decref - before));
    return t;
}

/* The singletons are immortal: INCREF/DECREF must not move the count. */
static PyObject *singleton_refcounts_stable(PyObject *self, PyObject *unused) {
    PyObject *all[] = {Py_None, Py_True, Py_False, Py_NotImplemented};
    for (int i = 0; i < 4; i++) {
        Py_ssize_t before = Py_REFCNT(all[i]);
        for (int j = 0; j < 100; j++) {
            Py_INCREF(all[i]);
            Py_DECREF(all[i]);
        }
        Py_DECREF(all[i]);
        Py_INCREF(all[i]);
        if (Py_REFCNT(all[i]) != before) Py_RETURN_FALSE;
    }
    Py_RETURN_TRUE;
}

/* Builds and frees temporaries through the inline DECREF -> _Py_Dealloc path. */
static PyObject *churn(PyObject *self, PyObject *arg) {
    long n = PyLong_AsLong(arg);
    if (n == -1 && PyErr_Occurred()) return NULL;
    long total = 0;
    for (long i = 0; i < n; i++) {
        PyObject *t = PyTuple_New(3);
        PyTuple_SetItem(t, 0, PyLong_FromLong(1000000 + i));
        PyTuple_SetItem(t, 1, PyUnicode_FromString("temporary string"));
        PyTuple_SetItem(t, 2, PyBytes_FromStringAndSize("bytes!", 6));
        Py_INCREF(t);
        Py_DECREF(t);
        total += PyLong_AsLong(PyTuple_GetItem(t, 0)) - 1000000;
        Py_DECREF(t); /* count reaches zero here: _Py_Dealloc */
    }
    return PyLong_FromLong(total);
}

static PyObject *ones(PyObject *self, PyObject *arg) {
    Py_ssize_t n = (Py_ssize_t)PyLong_AsLong(arg);
    if (n == -1 && PyErr_Occurred()) return NULL;
    PyObject *t = PyTuple_New(n);
    if (t == NULL) return NULL;
    for (Py_ssize_t i = 0; i < n; i++) PyTuple_SetItem(t, i, PyLong_FromSsize_t(i * i));
    return t;
}

static PyObject *tuple_errors(PyObject *self, PyObject *unused) {
    PyObject *t = PyTuple_New(1);
    PyObject *item = PyLong_FromLong(7);
    /* SetItem steals `item` even when the index is out of range. */
    int rc = PyTuple_SetItem(t, 5, item);
    Py_DECREF(t);
    if (rc == 0) Py_RETURN_FALSE;
    PyObject *matched = PyBool_FromLong(PyErr_ExceptionMatches(PyExc_IndexError));
    PyErr_Clear();
    return matched;
}

static PyObject *fail(PyObject *self, PyObject *arg) {
    PyErr_SetObject(PyExc_TypeError, arg);
    return NULL;
}

/* Leaks one reference on purpose: proves the E2E leak counter can fail. */
static PyObject *leak_one(PyObject *self, PyObject *unused) {
    (void)PyLong_FromLongLong(1LL << 40);
    Py_RETURN_NONE;
}

static PyMethodDef methods[] = {
    {"leak_one", leak_one, METH_NOARGS, NULL},
    {"type_is_long", type_is_long, METH_O, NULL},
    {"type_is_str", type_is_str, METH_O, NULL},
    {"refcount_delta", refcount_delta, METH_O, NULL},
    {"singleton_refcounts_stable", singleton_refcounts_stable, METH_NOARGS, NULL},
    {"churn", churn, METH_O, NULL},
    {"ones", ones, METH_O, NULL},
    {"tuple_errors", tuple_errors, METH_NOARGS, NULL},
    {"fail", fail, METH_O, NULL},
    {NULL, NULL, 0, NULL}};

static struct PyModuleDef moduledef = {
    PyModuleDef_HEAD_INIT, "capi_fixture_lim39", "lim39 doc", -1, methods, NULL, NULL, NULL, NULL};

PyMODINIT_FUNC PyInit_capi_fixture_lim39(void) {
    return PyModule_Create(&moduledef);
}
