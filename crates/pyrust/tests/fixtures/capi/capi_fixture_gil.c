/* PyEval_SaveThread / PyEval_RestoreThread, PyGILState_* and PyInterpreterState_*
 * (Py_LIMITED_API 3.12). Results are checked against CPython 3.12. */
#define Py_LIMITED_API 0x030c0000
#include <Python.h>
#ifdef _WIN32
#include <windows.h>
#define SLEEP_1MS() Sleep(1)
#else
#include <unistd.h>
#define SLEEP_1MS() usleep(1000)
#endif

static volatile int g_flag;

static PyObject *pair(PyObject *a, PyObject *b) {
    PyObject *t = PyTuple_New(2);
    if (t == NULL) return NULL;
    PyTuple_SetItem(t, 0, a);
    PyTuple_SetItem(t, 1, b);
    return t;
}

/* Sums 0..n-1 in C with the GIL released; also reports the saved state. */
static PyObject *sum_unlocked(PyObject *self, PyObject *arg) {
    long n = PyLong_AsLong(arg);
    if (n == -1 && PyErr_Occurred()) return NULL;
    PyThreadState *ts = PyEval_SaveThread();
    long long total = 0;
    for (long i = 0; i < n; i++) total += i;
    PyEval_RestoreThread(ts);
    return pair(PyBool_FromLong(ts != NULL), PyLong_FromLongLong(total));
}

/* Blocks without the GIL until `set_flag` ran on another thread. */
static PyObject *wait_flag(PyObject *self, PyObject *unused) {
    PyThreadState *ts = PyEval_SaveThread();
    int waited = 0;
    for (int i = 0; i < 5000 && !g_flag; i++) {
        SLEEP_1MS();
        waited = 1;
    }
    int seen = g_flag;
    PyEval_RestoreThread(ts);
    return pair(PyBool_FromLong(seen), PyBool_FromLong(waited));
}

static PyObject *set_flag(PyObject *self, PyObject *arg) {
    g_flag = PyObject_IsTrue(arg);
    Py_RETURN_NONE;
}

static volatile int g_ready;

/* Sets an exception, gives the GIL up until `set_flag`, then fails with that exception. */
static PyObject *err_then_wait(PyObject *self, PyObject *unused) {
    PyErr_SetString(PyExc_ValueError, "thread-a-err");
    g_ready = 1;
    PyThreadState *ts = PyEval_SaveThread();
    for (int i = 0; i < 5000 && !g_flag; i++) SLEEP_1MS();
    PyEval_RestoreThread(ts);
    return NULL;
}

static PyObject *is_ready(PyObject *self, PyObject *unused) { return PyBool_FromLong(g_ready); }

/* A call that succeeds; another thread's exception must not be visible to it. */
static PyObject *add_checked(PyObject *self, PyObject *arg) {
    if (PyErr_Occurred()) {
        PyErr_SetString(PyExc_RuntimeError, "an exception of another thread is visible");
        return NULL;
    }
    return PyLong_FromLong(PyLong_AsLong(PyTuple_GetItem(arg, 0)) + PyLong_AsLong(PyTuple_GetItem(arg, 1)));
}

/* A broken extension: imports without the GIL. Only the abort test calls this (CPython crashes). */
static PyObject *import_unlocked(PyObject *self, PyObject *name) {
    const char *s = PyUnicode_AsUTF8AndSize(name, NULL);
    if (s == NULL) return NULL;
    PyThreadState *ts = PyEval_SaveThread();
    PyObject *mod = PyImport_ImportModule(s);
    PyEval_RestoreThread(ts);
    return mod;
}

/* PyGILState_Ensure while the GIL is held: LOCKED, and release is a no-op. */
static PyObject *ensure_held(PyObject *self, PyObject *unused) {
    PyGILState_STATE st = PyGILState_Ensure();
    PyObject *r = PyLong_FromLong(7);
    PyGILState_Release(st);
    return pair(PyBool_FromLong(st == PyGILState_LOCKED), r);
}

/* PyGILState_Ensure on a thread that gave the GIL up with PyEval_SaveThread. */
static PyObject *ensure_after_save(PyObject *self, PyObject *unused) {
    PyThreadState *ts = PyEval_SaveThread();
    PyGILState_STATE st = PyGILState_Ensure();
    PyObject *r = PyLong_FromLong(9);
    PyGILState_Release(st);
    PyEval_RestoreThread(ts);
    return pair(PyBool_FromLong(st == PyGILState_UNLOCKED), r);
}

static PyObject *interp_id(PyObject *self, PyObject *unused) {
    PyInterpreterState *interp = PyInterpreterState_Get();
    int64_t id = PyInterpreterState_GetID(interp);
    return pair(PyBool_FromLong(interp != NULL), PyLong_FromLongLong(id));
}

#define ENTRY(name, flags) {#name, name, flags, NULL}
static PyMethodDef methods[] = {
    ENTRY(sum_unlocked, METH_O), ENTRY(wait_flag, METH_NOARGS), ENTRY(set_flag, METH_O),
    ENTRY(ensure_held, METH_NOARGS), ENTRY(ensure_after_save, METH_NOARGS),
    ENTRY(interp_id, METH_NOARGS), ENTRY(err_then_wait, METH_NOARGS), ENTRY(is_ready, METH_NOARGS),
    ENTRY(add_checked, METH_O), ENTRY(import_unlocked, METH_O), {NULL, NULL, 0, NULL}};

static PyModuleDef_Slot slots[] = {
    {Py_mod_multiple_interpreters, Py_MOD_PER_INTERPRETER_GIL_SUPPORTED}, {0, NULL}};

static struct PyModuleDef moduledef = {
    PyModuleDef_HEAD_INIT, "capi_fixture_gil", NULL, 0, methods, slots, NULL, NULL, NULL};

PyMODINIT_FUNC PyInit_capi_fixture_gil(void) {
    return PyModuleDef_Init(&moduledef);
}
