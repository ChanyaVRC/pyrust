/* PyType_FromSpec heap type (Py_LIMITED_API 3.12) with tp_new/init/dealloc/repr/str/
 * hash/richcompare/call/methods/getset/doc, PyType_Get{Slot,Name,QualName}, PyType_IsSubtype,
 * PyType_GenericAlloc, PyObject_Malloc/Free and PyCMethod_New. Results are checked
 * against CPython 3.12 running the same driver script. */
#define Py_LIMITED_API 0x030c0000
#include <Python.h>
#include <stdio.h>
#include <string.h>

typedef struct {
    PyObject_HEAD
    long value;
} CounterObject;

static PyTypeObject *Counter_type;
static long g_allocs, g_deallocs;

#define SELF(o) ((CounterObject *)(o))

static PyObject *Counter_new(PyTypeObject *type, PyObject *args, PyObject *kwds) {
    allocfunc alloc = (allocfunc)PyType_GetSlot(type, Py_tp_alloc);
    PyObject *self = alloc(type, 0);
    if (self == NULL) return NULL;
    g_allocs++;
    return self;
}

static int Counter_init(PyObject *self, PyObject *args, PyObject *kwds) {
    if (kwds != NULL && PyDict_Size(kwds) > 0) {
        PyErr_SetString(PyExc_TypeError, "Counter() takes no keyword arguments");
        return -1;
    }
    if (PyTuple_Size(args) > 1) {
        PyErr_SetString(PyExc_TypeError, "Counter() takes at most 1 argument");
        return -1;
    }
    long v = 0;
    if (PyTuple_Size(args) == 1) {
        v = PyLong_AsLong(PyTuple_GetItem(args, 0));
        if (v == -1 && PyErr_Occurred()) return -1;
    }
    SELF(self)->value = v;
    return 0;
}

static void Counter_dealloc(PyObject *self) {
    g_deallocs++;
    PyTypeObject *tp = Py_TYPE(self);
    freefunc free_fn = (freefunc)PyType_GetSlot(tp, Py_tp_free);
    free_fn(self);
    Py_DECREF(tp);
}

static PyObject *Counter_repr(PyObject *self) {
    char buf[64];
    snprintf(buf, sizeof buf, "Counter(%ld)", SELF(self)->value);
    return PyUnicode_FromString(buf);
}

static PyObject *Counter_str(PyObject *self) {
    char buf[64];
    snprintf(buf, sizeof buf, "<%ld>", SELF(self)->value);
    return PyUnicode_FromString(buf);
}

static Py_hash_t Counter_hash(PyObject *self) { return (Py_hash_t)SELF(self)->value; }

static PyObject *Counter_richcompare(PyObject *self, PyObject *other, int op) {
    if (!PyObject_TypeCheck(other, Counter_type)) Py_RETURN_NOTIMPLEMENTED;
    long a = SELF(self)->value, b = SELF(other)->value;
    int r;
    switch (op) {
    case Py_LT: r = a < b; break;
    case Py_LE: r = a <= b; break;
    case Py_EQ: r = a == b; break;
    case Py_NE: r = a != b; break;
    case Py_GT: r = a > b; break;
    default: r = a >= b; break;
    }
    return PyBool_FromLong(r);
}

static PyObject *Counter_call(PyObject *self, PyObject *args, PyObject *kwds) {
    long total = SELF(self)->value;
    for (Py_ssize_t i = 0; i < PyTuple_Size(args); i++) {
        long v = PyLong_AsLong(PyTuple_GetItem(args, i));
        if (v == -1 && PyErr_Occurred()) return NULL;
        total += v;
    }
    return PyLong_FromLong(total);
}

static PyObject *Counter_add(PyObject *self, PyObject *arg) {
    long n = PyLong_AsLong(arg);
    if (n == -1 && PyErr_Occurred()) return NULL;
    SELF(self)->value += n;
    return PyLong_FromLong(SELF(self)->value);
}

static PyObject *Counter_get(PyObject *self, PyObject *unused) {
    return PyLong_FromLong(SELF(self)->value);
}

/* Returns itself: the wrapper must come back as the same Python object. */
static PyObject *Counter_me(PyObject *self, PyObject *unused) { return Py_NewRef(self); }

static PyObject *pair(PyObject *a, PyObject *b) {
    PyObject *t = PyTuple_New(2);
    if (t == NULL) return NULL;
    PyTuple_SetItem(t, 0, a);
    PyTuple_SetItem(t, 1, b);
    return t;
}

/* (positional count, keyword names or None) */
static PyObject *Counter_fast(PyObject *self, PyObject *const *args, Py_ssize_t nargs,
                              PyObject *kwnames) {
    PyObject *t = PyTuple_New(3);
    if (t == NULL) return NULL;
    PyTuple_SetItem(t, 0, PyLong_FromSsize_t(nargs));
    PyTuple_SetItem(t, 1, kwnames == NULL ? Py_NewRef(Py_None) : Py_NewRef(kwnames));
    /* the first keyword's value follows the positional arguments */
    int has_kw = kwnames != NULL && PyTuple_Size(kwnames) > 0;
    PyTuple_SetItem(t, 2, Py_NewRef(has_kw ? args[nargs] : Py_None));
    return t;
}

/* METH_METHOD: the defining class arrives as the second argument. */
static PyObject *Counter_defining(PyObject *self, PyTypeObject *cls, PyObject *const *args,
                                  size_t nargs, PyObject *kwnames) {
    return pair(PyBool_FromLong(cls == Py_TYPE(self)), PyType_GetName(cls));
}

static PyObject *Counter_get_value(PyObject *self, void *closure) {
    return PyLong_FromLong(SELF(self)->value);
}

static int Counter_set_value(PyObject *self, PyObject *value, void *closure) {
    if (value == NULL) {
        PyErr_SetString(PyExc_TypeError, "cannot delete value");
        return -1;
    }
    long v = PyLong_AsLong(value);
    if (v == -1 && PyErr_Occurred()) return -1;
    SELF(self)->value = v;
    return 0;
}

static PyObject *Counter_get_scaled(PyObject *self, void *closure) {
    return PyLong_FromLong(SELF(self)->value * (long)(intptr_t)closure);
}

static PyMethodDef Counter_methods[] = {
    {"add", Counter_add, METH_O, "add(n) doc"},
    {"get", Counter_get, METH_NOARGS, NULL},
    {"me", Counter_me, METH_NOARGS, NULL},
    {"fast", (PyCFunction)(void (*)(void))Counter_fast, METH_FASTCALL | METH_KEYWORDS, NULL},
    {"defining", (PyCFunction)(void (*)(void))Counter_defining,
     METH_METHOD | METH_FASTCALL | METH_KEYWORDS, NULL},
    {NULL, NULL, 0, NULL}};

static PyGetSetDef Counter_getset[] = {
    {"value", Counter_get_value, Counter_set_value, "the count", NULL},
    {"triple", Counter_get_scaled, NULL, NULL, (void *)3},
    {NULL, NULL, NULL, NULL, NULL}};

static PyType_Slot Counter_slots[] = {
    {Py_tp_new, Counter_new},
    {Py_tp_init, Counter_init},
    {Py_tp_dealloc, Counter_dealloc},
    {Py_tp_repr, Counter_repr},
    {Py_tp_str, Counter_str},
    {Py_tp_hash, Counter_hash},
    {Py_tp_richcompare, Counter_richcompare},
    {Py_tp_call, Counter_call},
    {Py_tp_methods, Counter_methods},
    {Py_tp_getset, Counter_getset},
    {Py_tp_doc, (void *)"Counter doc"},
    {0, NULL}};

static PyType_Spec Counter_spec = {
    "capi_fixture_heap.Counter", sizeof(CounterObject), 0, Py_TPFLAGS_DEFAULT, Counter_slots};

/* A type whose only slot is the doc: `PyType_GenericNew`-style defaults for the rest. */
static PyType_Slot Plain_slots[] = {{Py_tp_doc, (void *)"Plain doc"}, {0, NULL}};
static PyType_Spec Plain_spec = {"capi_fixture_heap.Plain", sizeof(PyObject), 0,
                                 Py_TPFLAGS_DEFAULT, Plain_slots};

/* basicsize 0 means "the base's size" (sizeof(PyObject) for object): no state, no slots. */
static PyType_Slot Marker_slots[] = {{0, NULL}};
static PyType_Spec Marker_spec = {"capi_fixture_heap.Marker", 0, 0, Py_TPFLAGS_DEFAULT, Marker_slots};

static PyType_Slot Bad_slots[] = {{9999, NULL}, {0, NULL}};
static PyType_Spec Bad_spec = {"capi_fixture_heap.Bad", sizeof(PyObject), 0, Py_TPFLAGS_DEFAULT,
                               Bad_slots};

static PyObject *alloc_count(PyObject *self, PyObject *unused) { return PyLong_FromLong(g_allocs); }
static PyObject *dealloc_count(PyObject *self, PyObject *unused) {
    return PyLong_FromLong(g_deallocs);
}

/* A Counter made in C with PyType_GenericAlloc. */
static PyObject *make_raw(PyObject *self, PyObject *arg) {
    long n = PyLong_AsLong(arg);
    if (n == -1 && PyErr_Occurred()) return NULL;
    PyObject *c = PyType_GenericAlloc(Counter_type, 0);
    if (c == NULL) return NULL;
    g_allocs++;
    SELF(c)->value = n;
    return c;
}

/* The value of a Counter read straight from its C struct, or -1. */
static PyObject *peek(PyObject *self, PyObject *obj) {
    return PyLong_FromLong(Py_IS_TYPE(obj, Counter_type) ? SELF(obj)->value : -1);
}

static PyObject *same(PyObject *self, PyObject *obj) { return Py_NewRef(obj); }

static PyObject *type_info(PyObject *self, PyObject *obj) {
    PyTypeObject *tp = Py_TYPE(obj);
    return pair(PyType_GetName(tp), PyType_GetQualName(tp));
}

static PyObject *slot_info(PyObject *self, PyObject *type) {
    PyTypeObject *tp = (PyTypeObject *)type;
    const char *doc = (const char *)PyType_GetSlot(tp, Py_tp_doc);
    PyObject *t = PyTuple_New(5);
    if (t == NULL) return NULL;
    PyTuple_SetItem(t, 0, PyBool_FromLong(PyType_GetSlot(tp, Py_tp_new) != NULL));
    PyTuple_SetItem(t, 1, PyBool_FromLong(PyType_GetSlot(tp, Py_tp_free) != NULL));
    PyTuple_SetItem(t, 2, PyBool_FromLong(PyType_GetSlot(tp, Py_tp_dealloc) == (void *)Counter_dealloc));
    PyTuple_SetItem(t, 3, PyBool_FromLong(PyType_GetSlot(tp, Py_tp_repr) == (void *)Counter_repr));
    PyTuple_SetItem(t, 4, doc == NULL ? Py_NewRef(Py_None) : PyUnicode_FromString(doc));
    return t;
}

static PyObject *is_subtype(PyObject *self, PyObject *args) {
    if (PyTuple_Size(args) != 2) {
        PyErr_SetString(PyExc_TypeError, "is_subtype() takes 2 arguments");
        return NULL;
    }
    return PyBool_FromLong(PyType_IsSubtype((PyTypeObject *)PyTuple_GetItem(args, 0),
                                            (PyTypeObject *)PyTuple_GetItem(args, 1)));
}

static PyObject *malloc_free(PyObject *self, PyObject *arg) {
    long n = PyLong_AsLong(arg);
    if (n == -1 && PyErr_Occurred()) return NULL;
    char *p = PyObject_Malloc((size_t)n);
    if (p == NULL) {
        PyErr_SetString(PyExc_MemoryError, "out of memory");
        return NULL;
    }
    memset(p, 0xAB, (size_t)n);
    long sum = n > 0 ? (unsigned char)p[n - 1] : 0;
    PyObject_Free(p);
    return PyLong_FromLong(sum);
}

static PyObject *bound_o(PyObject *self, PyObject *arg) { return pair(Py_NewRef(self), Py_NewRef(arg)); }

static PyObject *fast_kw(PyObject *self, PyObject *const *args, Py_ssize_t nargs, PyObject *kwnames) {
    return pair(PyLong_FromSsize_t(nargs), kwnames == NULL ? Py_NewRef(Py_None) : Py_NewRef(kwnames));
}

static PyObject *with_cls(PyObject *self, PyTypeObject *cls, PyObject *const *args, size_t nargs,
                          PyObject *kwnames) {
    return pair(PyType_GetName(cls), PyLong_FromSsize_t((Py_ssize_t)nargs));
}

static PyMethodDef def_o = {"bound_o", bound_o, METH_O, "bound_o doc"};
static PyMethodDef def_fast = {"fast_kw", (PyCFunction)(void (*)(void))fast_kw,
                               METH_FASTCALL | METH_KEYWORDS, NULL};
static PyMethodDef def_cls = {"with_cls", (PyCFunction)(void (*)(void))with_cls,
                              METH_METHOD | METH_FASTCALL | METH_KEYWORDS, NULL};

/* PyCMethod_New: `kind` picks the PyMethodDef; `self`, `module` and `cls` are optional. */
static PyObject *make_cfunc(PyObject *self, PyObject *args) {
    if (PyTuple_Size(args) != 4) {
        PyErr_SetString(PyExc_TypeError, "make_cfunc() takes 4 arguments");
        return NULL;
    }
    const char *kind = PyUnicode_AsUTF8AndSize(PyTuple_GetItem(args, 0), NULL);
    if (kind == NULL) return NULL;
    PyObject *s = PyTuple_GetItem(args, 1), *mod = PyTuple_GetItem(args, 2), *cls = PyTuple_GetItem(args, 3);
    PyMethodDef *def = strcmp(kind, "o") == 0 ? &def_o
                     : strcmp(kind, "fast") == 0 ? &def_fast
                     : &def_cls;
    return PyCMethod_New(def, s == Py_None ? NULL : s, mod == Py_None ? NULL : mod,
                         cls == Py_None ? NULL : (PyObject *)cls);
}

static PyMethodDef module_methods[] = {
    {"alloc_count", alloc_count, METH_NOARGS, NULL}, {"dealloc_count", dealloc_count, METH_NOARGS, NULL},
    {"make_raw", make_raw, METH_O, NULL}, {"peek", peek, METH_O, NULL}, {"same", same, METH_O, NULL},
    {"type_info", type_info, METH_O, NULL}, {"slot_info", slot_info, METH_O, NULL},
    {"is_subtype", is_subtype, METH_VARARGS, NULL}, {"malloc_free", malloc_free, METH_O, NULL},
    {"make_cfunc", make_cfunc, METH_VARARGS, NULL}, {NULL, NULL, 0, NULL}};

static int exec_module(PyObject *m) {
    Counter_type = (PyTypeObject *)PyType_FromSpec(&Counter_spec);
    if (Counter_type == NULL) return -1;
    if (PyModule_AddObjectRef(m, "Counter", (PyObject *)Counter_type) < 0) return -1;
    PyObject *plain = PyType_FromSpec(&Plain_spec);
    if (plain == NULL) return -1;
    int rc = PyModule_AddObjectRef(m, "Plain", plain);
    Py_DECREF(plain);
    if (rc < 0) return -1;
    PyObject *marker = PyType_FromSpec(&Marker_spec);
    if (marker == NULL) return -1;
    rc = PyModule_AddObjectRef(m, "Marker", marker);
    Py_DECREF(marker);
    if (rc < 0) return -1;
    /* An unknown slot id must fail the spec, not be ignored. */
    PyObject *bad = PyType_FromSpec(&Bad_spec);
    PyObject *err = bad == NULL && PyErr_Occurred() ? Py_NewRef(Py_True) : Py_NewRef(Py_False);
    PyErr_Clear();
    Py_XDECREF(bad);
    rc = PyModule_AddObjectRef(m, "UNSUPPORTED_SLOT_REFUSED", err);
    Py_DECREF(err);
    return rc;
}

static PyModuleDef_Slot slots[] = {
    {Py_mod_exec, exec_module},
    {Py_mod_multiple_interpreters, Py_MOD_PER_INTERPRETER_GIL_SUPPORTED}, {0, NULL}};

static struct PyModuleDef moduledef = {
    PyModuleDef_HEAD_INIT, "capi_fixture_heap", NULL, 0, module_methods, slots, NULL, NULL, NULL};

PyMODINIT_FUNC PyInit_capi_fixture_heap(void) { return PyModuleDef_Init(&moduledef); }
