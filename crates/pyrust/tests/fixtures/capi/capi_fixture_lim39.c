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

/* Phase 1B at the 3.9 limited API level: list, dict, the object protocol,
 * iteration and a C -> Python -> C re-entrant call. */

/* (list, dict, 10 * len(dict) + len(list)): PyList_SetItem steals, the two
 * borrowed items are read back through PyList_GetItem. */
static PyObject *containers(PyObject *self, PyObject *unused) {
    PyObject *l = PyList_New(2);
    PyObject *d = PyDict_New();
    PyObject *r = PyTuple_New(3);
    if (l == NULL || d == NULL || r == NULL) return NULL;
    PyList_SetItem(l, 0, PyLong_FromLong(1));
    PyList_SetItem(l, 1, PyUnicode_FromString("two"));
    PyDict_SetItem(d, PyList_GetItem(l, 1), PyList_GetItem(l, 0));
    PyTuple_SetItem(r, 2, PyLong_FromSsize_t(PyDict_Size(d) * 10 + PyList_Size(l)));
    PyTuple_SetItem(r, 0, l);
    PyTuple_SetItem(r, 1, d);
    return r;
}

/* (str(o), len(o), bool(o), o + o) with o compared against itself. */
static PyObject *protocols(PyObject *self, PyObject *o) {
    PyObject *s = PyObject_Str(o), *eq = PyObject_RichCompare(o, o, Py_EQ);
    Py_ssize_t n = PyObject_Size(o);
    int truth = PyObject_IsTrue(o);
    PyObject *r = PyTuple_New(4);
    if (s == NULL || eq == NULL || r == NULL || (n == -1 && PyErr_Occurred()) || truth == -1) {
        Py_XDECREF(s);
        Py_XDECREF(eq);
        Py_XDECREF(r);
        return NULL;
    }
    PyTuple_SetItem(r, 0, s);
    PyTuple_SetItem(r, 1, PyLong_FromSsize_t(n));
    PyTuple_SetItem(r, 2, PyBool_FromLong(truth));
    PyTuple_SetItem(r, 3, eq);
    return r;
}

/* callable(*args) through PyObject_CallObject, or callable() through
 * PyObject_CallNoArgs when `args` is None. */
static PyObject *call_with(PyObject *self, PyObject *args) {
    PyObject *callable = PyTuple_GetItem(args, 0), *call_args = PyTuple_GetItem(args, 1);
    if (callable == NULL || call_args == NULL) return NULL;
    if (call_args == Py_None) return PyObject_CallNoArgs(callable);
    return PyObject_CallObject(callable, call_args);
}

/* recurse(cb, n): 0 for n == 0, else cb(n - 1) + 1 (cb calls recurse again). */
static PyObject *recurse(PyObject *self, PyObject *args) {
    PyObject *cb = PyTuple_GetItem(args, 0);
    long n = PyLong_AsLong(PyTuple_GetItem(args, 1));
    if (cb == NULL || (n == -1 && PyErr_Occurred())) return NULL;
    if (n == 0) return PyLong_FromLong(0);
    PyObject *call_args = PyTuple_New(1);
    PyTuple_SetItem(call_args, 0, PyLong_FromLong(n - 1));
    PyObject *r = PyObject_Call(cb, call_args, NULL);
    Py_DECREF(call_args);
    if (r == NULL) return NULL;
    long v = PyLong_AsLong(r);
    Py_DECREF(r);
    if (v == -1 && PyErr_Occurred()) return NULL;
    return PyLong_FromLong(v + 1);
}

/* Sum of an iterable of ints through PyObject_GetIter / PyIter_Next. */
static PyObject *total(PyObject *self, PyObject *iterable) {
    PyObject *it = PyObject_GetIter(iterable), *item;
    if (it == NULL) return NULL;
    long sum = 0;
    while ((item = PyIter_Next(it)) != NULL) {
        long v = PyLong_AsLong(item);
        Py_DECREF(item);
        if (v == -1 && PyErr_Occurred()) break;
        sum += v;
    }
    Py_DECREF(it);
    if (PyErr_Occurred()) return NULL;
    return PyLong_FromLong(sum);
}

/* The module and dict pointers `PyInit` saved in statics, used long after init
 * returned: (dict update, self == module, GetDict identity, ANSWER-like read). */
static PyObject *g_mod, *g_mod_dict;

static PyObject *late(PyObject *self, PyObject *unused) {
    PyObject *key = PyUnicode_FromString("LATE"), *value = PyLong_FromLong(31415926);
    if (key == NULL || value == NULL) return NULL;
    int rc = PyDict_SetItem(g_mod_dict, key, value);
    PyObject *back = Py_XNewRef(PyDict_GetItemWithError(g_mod_dict, key)); /* borrowed */
    Py_DECREF(key);
    Py_DECREF(value);
    PyObject *r = PyTuple_New(4);
    PyTuple_SetItem(r, 0, PyLong_FromLong(rc));
    PyTuple_SetItem(r, 1, back != NULL ? back : Py_NewRef(Py_None));
    PyTuple_SetItem(r, 2, PyBool_FromLong(self == g_mod));
    PyTuple_SetItem(r, 3, PyBool_FromLong(PyModule_GetDict(g_mod) == g_mod_dict));
    return r;
}

static PyMethodDef methods[] = {
    {"containers", containers, METH_NOARGS, NULL},
    {"protocols", protocols, METH_O, NULL},
    {"call_with", call_with, METH_VARARGS, NULL},
    {"recurse", recurse, METH_VARARGS, NULL},
    {"total", total, METH_O, NULL},
    {"leak_one", leak_one, METH_NOARGS, NULL},
    {"late", late, METH_NOARGS, NULL},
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
    g_mod = PyModule_Create(&moduledef);
    if (g_mod != NULL) g_mod_dict = PyModule_GetDict(g_mod); /* borrowed */
    return g_mod;
}
