/* Phase 1A abi3 fixture, Py_LIMITED_API 3.12: PEP 489 multi-phase init, every
 * supported PyMethodDef calling convention, and the str/bytes/tuple/float/int/
 * error C-API. Results are checked against CPython 3.12 running the same binary. */
#define Py_LIMITED_API 0x030c0000
#include <Python.h>
#include <stdlib.h>
#include <string.h>

static PyObject *noargs(PyObject *self, PyObject *unused) {
    return PyUnicode_FromString("noargs");
}

static PyObject *echo(PyObject *self, PyObject *arg) {
    Py_INCREF(arg);
    return arg;
}

static PyObject *add(PyObject *self, PyObject *args) {
    if (PyTuple_Size(args) != 2) {
        PyErr_SetString(PyExc_TypeError, "add() takes exactly 2 arguments");
        return NULL;
    }
    long a = PyLong_AsLong(PyTuple_GetItem(args, 0));
    if (a == -1 && PyErr_Occurred()) return NULL;
    long b = PyLong_AsLong(PyTuple_GetItem(args, 1));
    if (b == -1 && PyErr_Occurred()) return NULL;
    return PyLong_FromLong(a + b);
}

static PyObject *kw(PyObject *self, PyObject *args, PyObject *kwargs) {
    PyObject *t = PyTuple_New(2);
    if (t == NULL) return NULL;
    PyTuple_SetItem(t, 0, PyLong_FromSsize_t(PyTuple_Size(args)));
    PyTuple_SetItem(t, 1, PyBool_FromLong(kwargs != NULL));
    return t;
}

static PyObject *float_scale(PyObject *self, PyObject *const *args, Py_ssize_t nargs) {
    if (nargs != 2) {
        PyErr_SetString(PyExc_TypeError, "float_scale() takes exactly 2 arguments");
        return NULL;
    }
    double x = PyFloat_AsDouble(args[0]);
    if (x == -1.0 && PyErr_Occurred()) return NULL;
    double k = PyFloat_AsDouble(args[1]);
    if (k == -1.0 && PyErr_Occurred()) return NULL;
    return PyFloat_FromDouble(x * k);
}

static PyObject *greet(PyObject *self, PyObject *arg) {
    Py_ssize_t n;
    const char *s = PyUnicode_AsUTF8AndSize(arg, &n);
    if (s == NULL) return NULL;
    size_t cap = (size_t)n + 16;
    char *buf = malloc(cap);
    if (buf == NULL) {
        PyErr_SetString(PyExc_MemoryError, "out of memory");
        return NULL;
    }
    int len = snprintf(buf, cap, "Hello, %s!", s);
    PyObject *r = PyUnicode_FromStringAndSize(buf, len);
    free(buf);
    return r;
}

static PyObject *rev_bytes(PyObject *self, PyObject *arg) {
    char *s = PyBytes_AsString(arg);
    if (s == NULL) return NULL;
    Py_ssize_t n = PyBytes_Size(arg);
    char *buf = malloc((size_t)n + 1);
    for (Py_ssize_t i = 0; i < n; i++) buf[i] = s[n - 1 - i];
    PyObject *r = PyBytes_FromStringAndSize(buf, n);
    free(buf);
    return r;
}

static PyObject *make_pair(PyObject *self, PyObject *args) {
    if (PyTuple_Size(args) != 2) {
        PyErr_SetString(PyExc_TypeError, "make_pair() takes exactly 2 arguments");
        return NULL;
    }
    PyObject *t = PyTuple_New(2);
    if (t == NULL) return NULL;
    for (Py_ssize_t i = 0; i < 2; i++) {
        PyObject *item = PyTuple_GetItem(args, i); /* borrowed */
        Py_INCREF(item);
        PyTuple_SetItem(t, i, item); /* steals */
    }
    return t;
}

static PyObject *singletons(PyObject *self, PyObject *unused) {
    PyObject *t = PyTuple_New(4);
    PyTuple_SetItem(t, 0, Py_NewRef(Py_None));
    PyTuple_SetItem(t, 1, PyBool_FromLong(1));
    PyTuple_SetItem(t, 2, PyBool_FromLong(0));
    PyTuple_SetItem(t, 3, Py_NewRef(Py_NotImplemented));
    return t;
}

static PyObject *raise_value_error(PyObject *self, PyObject *arg) {
    const char *s = PyUnicode_AsUTF8AndSize(arg, NULL);
    if (s == NULL) return NULL;
    PyErr_SetString(PyExc_ValueError, s);
    return NULL;
}

/* PyErr_Occurred() == PyExc_TypeError (pointer identity), ExceptionMatches, Clear. */
static PyObject *catch_type_error(PyObject *self, PyObject *arg) {
    long v = PyLong_AsLong(arg);
    if (v == -1 && PyErr_Occurred() == PyExc_TypeError && PyErr_ExceptionMatches(PyExc_Exception)
        && PyErr_GivenExceptionMatches(PyExc_TypeError, PyExc_Exception)
        && !PyErr_ExceptionMatches(PyExc_ValueError)) {
        PyErr_Clear();
        return PyBool_FromLong(PyErr_Occurred() == NULL);
    }
    Py_RETURN_FALSE;
}

/* Fetch, normalize and restore: the exception must come out as KeyError('k'). */
static PyObject *fetch_restore(PyObject *self, PyObject *unused) {
    PyObject *t, *v, *tb;
    PyErr_SetString(PyExc_KeyError, "k");
    PyErr_Fetch(&t, &v, &tb);
    if (PyErr_Occurred() != NULL) return NULL;
    PyErr_NormalizeException(&t, &v, &tb);
    PyErr_Restore(t, v, tb); /* steals */
    return NULL;
}

static PyObject *kind(PyObject *self, PyObject *arg) {
    const char *k = "other";
    if (PyBool_Check(arg)) k = "bool";
    else if (PyLong_Check(arg)) k = "int";
    else if (Py_IS_TYPE(arg, &PyFloat_Type)) k = "float";
    else if (PyUnicode_Check(arg)) k = "str";
    else if (PyBytes_Check(arg)) k = "bytes";
    else if (PyTuple_Check(arg)) k = "tuple";
    else if (Py_IS_TYPE(arg, &PyModule_Type)) k = "module";
    return PyUnicode_FromString(k);
}

static PyObject *bigs(PyObject *self, PyObject *unused) {
    PyObject *t = PyTuple_New(3);
    PyTuple_SetItem(t, 0, PyLong_FromUnsignedLongLong(18446744073709551615ULL));
    PyTuple_SetItem(t, 1, PyLong_FromLongLong(-(1LL << 40)));
    PyTuple_SetItem(t, 2, PyLong_FromLongLong(PyLong_AsLongLong(PyTuple_GetItem(t, 1)) * 2));
    return t;
}

static PyObject *as_long_overflow(PyObject *self, PyObject *arg) {
    long v = PyLong_AsLong(arg);
    if (v == -1 && PyErr_Occurred()) return NULL;
    return PyLong_FromLong(v);
}

static PyObject *utf8(PyObject *self, PyObject *arg) {
    return PyUnicode_AsUTF8String(arg);
}

static int sub_exec(PyObject *m) {
    PyObject *seven = PyLong_FromLong(7);
    if (seven == NULL) return -1;
    int rc = PyModule_AddObjectRef(m, "sub_answer", seven);
    Py_DECREF(seven);
    return rc;
}

static PyObject *ping(PyObject *self, PyObject *unused) {
    return PyUnicode_FromString("pong");
}

static PyMethodDef sub_methods[] = {{"ping", ping, METH_NOARGS, NULL}, {NULL, NULL, 0, NULL}};
static PyModuleDef_Slot sub_slots[] = {{Py_mod_exec, sub_exec}, {0, NULL}};
static struct PyModuleDef subdef = {
    PyModuleDef_HEAD_INIT, "sub", NULL, 0, sub_methods, sub_slots, NULL, NULL, NULL};

/* PyModule_FromDefAndSpec + PyModule_ExecDef called from C. */
static PyObject *make_submodule(PyObject *self, PyObject *spec) {
    PyObject *sub = PyModule_FromDefAndSpec(&subdef, spec);
    if (sub == NULL) return NULL;
    if (PyModule_ExecDef(sub, &subdef) < 0) {
        Py_DECREF(sub);
        return NULL;
    }
    return sub;
}

static PyObject *version(PyObject *self, PyObject *unused) {
    return PyUnicode_FromString(Py_IsInitialized() ? Py_GetVersion() : "");
}

static PyObject *module_info(PyObject *self, PyObject *unused) {
    PyObject *name = PyModule_GetNameObject(self);
    if (name == NULL) return NULL;
    PyObject *dict = PyModule_GetDict(self); /* borrowed */
    if (dict == NULL) {
        Py_DECREF(name);
        return NULL;
    }
    PyObject *t = PyTuple_New(1);
    PyTuple_SetItem(t, 0, name); /* steals */
    return t;
}

/* Pointer identity: the small-int cache hands out one PyObject* per value, and
 * the same object always converts to the same PyObject*. */
static PyObject *identity(PyObject *self, PyObject *args) {
    PyObject *same = PyTuple_GetItem(args, 0), *other = PyTuple_GetItem(args, 1); /* borrowed */
    long smalls[] = {-5, 0, 7, 256};
    PyObject *t = PyTuple_New(5);
    if (t == NULL) return NULL;
    for (Py_ssize_t i = 0; i < 4; i++) {
        PyObject *a = PyLong_FromLong(smalls[i]), *b = PyLong_FromLong(smalls[i]);
        PyTuple_SetItem(t, i, PyBool_FromLong(a == b));
        Py_XDECREF(a);
        Py_XDECREF(b);
    }
    PyTuple_SetItem(t, 4, PyBool_FromLong(same == other));
    return t;
}

static PyMethodDef methods[] = {
    {"noargs", noargs, METH_NOARGS, "noargs doc"},
    {"identity", identity, METH_VARARGS, NULL},
    {"echo", echo, METH_O, NULL},
    {"add", add, METH_VARARGS, NULL},
    {"kw", (PyCFunction)(void (*)(void))kw, METH_VARARGS | METH_KEYWORDS, NULL},
    {"float_scale", (PyCFunction)(void (*)(void))float_scale, METH_FASTCALL, NULL},
    {"greet", greet, METH_O, NULL},
    {"rev_bytes", rev_bytes, METH_O, NULL},
    {"make_pair", make_pair, METH_VARARGS, NULL},
    {"singletons", singletons, METH_NOARGS, NULL},
    {"raise_value_error", raise_value_error, METH_O, NULL},
    {"catch_type_error", catch_type_error, METH_O, NULL},
    {"fetch_restore", fetch_restore, METH_NOARGS, NULL},
    {"kind", kind, METH_O, NULL},
    {"bigs", bigs, METH_NOARGS, NULL},
    {"as_long_overflow", as_long_overflow, METH_O, NULL},
    {"utf8", utf8, METH_O, NULL},
    {"make_submodule", make_submodule, METH_O, NULL},
    {"version", version, METH_NOARGS, NULL},
    {"module_info", module_info, METH_NOARGS, NULL},
    {NULL, NULL, 0, NULL}};

static int exec_module(PyObject *m) {
    PyObject *answer = PyLong_FromLong(42);
    if (answer == NULL) return -1;
    int rc = PyModule_AddObjectRef(m, "ANSWER", answer);
    Py_DECREF(answer);
    return rc;
}

static PyModuleDef_Slot slots[] = {
    {Py_mod_exec, exec_module},
    {Py_mod_multiple_interpreters, Py_MOD_PER_INTERPRETER_GIL_SUPPORTED},
    {0, NULL}};

static struct PyModuleDef moduledef = {
    PyModuleDef_HEAD_INIT, "capi_fixture_lim312", "lim312 doc", 0, methods, slots, NULL, NULL, NULL};

PyMODINIT_FUNC PyInit_capi_fixture_lim312(void) {
    return PyModuleDef_Init(&moduledef);
}
