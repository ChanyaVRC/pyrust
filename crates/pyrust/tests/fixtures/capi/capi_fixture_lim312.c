/* Phase 1A abi3 fixture, Py_LIMITED_API 3.12: PEP 489 multi-phase init, every
 * supported PyMethodDef calling convention, and the str/bytes/tuple/float/int/
 * error C-API. Results are checked against CPython 3.12 running the same binary. */
#define Py_LIMITED_API 0x030c0000
#include <Python.h>
#include <stdarg.h>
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

/* PyTuple_SetItem on a non-tuple fails with SystemError and still steals `item`. */
static PyObject *set_item_non_tuple(PyObject *self, PyObject *arg) {
    /* A fresh int each call (arg is `[n]`): a leaked reference shows up in live(). */
    PyObject *n = PyList_GetItem(arg, 0); /* borrowed */
    int rc = PyTuple_SetItem(arg, 0, PyLong_FromLong(1000000 + PyLong_AsLong(n)));
    int is_system_error = PyErr_ExceptionMatches(PyExc_SystemError);
    PyErr_Clear();
    return PyBool_FromLong(rc == -1 && is_system_error);
}

/* PyErr_Fetch hands back a normalized instance, as CPython 3.12 does. */
static PyObject *fetch_unnormalized(PyObject *self, PyObject *unused) {
    PyObject *t, *v, *tb;
    PyErr_SetString(PyExc_ValueError, "boom");
    PyErr_Fetch(&t, &v, &tb);
    PyObject *name = PyUnicode_FromString("args");
    PyObject *args = v && name ? PyObject_GetAttr(v, name) : NULL;
    Py_XDECREF(name);
    PyObject *res = NULL;
    if (args) {
        res = PyTuple_New(3);
        if (res) {
            PyTuple_SetItem(res, 0, args); /* steals */
            args = NULL;
            PyTuple_SetItem(res, 1, PyBool_FromLong(t == PyExc_ValueError));
            PyTuple_SetItem(res, 2, PyBool_FromLong(tb == NULL));
        }
    }
    Py_XDECREF(args);
    Py_XDECREF(t);
    Py_XDECREF(v);
    Py_XDECREF(tb);
    return res;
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
    else if (PyList_Check(arg)) k = "list";
    else if (PyDict_Check(arg)) k = "dict";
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

/* ---- Phase 1B: list, dict, object protocol, iteration, exceptions ---- */

#define FAST(name) static PyObject *name(PyObject *self, PyObject *const *args, Py_ssize_t nargs)
#define ARGS(n) \
    if (nargs != (n)) { PyErr_SetString(PyExc_TypeError, "wrong number of arguments"); return NULL; }
#define ENTRY(name) {#name, (PyCFunction)(void (*)(void))name, METH_FASTCALL, NULL}
#define NONE_TO_NULL(o) ((o) == Py_None ? NULL : (o))

/* A tuple of `n` new references (stolen). NULL, with the references released,
 * if any is NULL (the exception stays set). */
static PyObject *pack(Py_ssize_t n, ...) {
    va_list ap;
    va_start(ap, n);
    PyObject *t = PyTuple_New(n);
    int ok = t != NULL;
    for (Py_ssize_t i = 0; i < n; i++) {
        PyObject *item = va_arg(ap, PyObject *);
        if (item == NULL) ok = 0;
        if (ok) PyTuple_SetItem(t, i, item);
        else Py_XDECREF(item);
    }
    va_end(ap);
    if (!ok) {
        Py_XDECREF(t);
        return NULL;
    }
    return t;
}

/* A C status as an int; NULL when it is the error value with an exception set. */
static PyObject *status(long v) {
    if (v == -1 && PyErr_Occurred()) return NULL;
    return PyLong_FromLong(v);
}

/* 1 if the pending exception matches `cls`; the exception is cleared. */
static int caught(PyObject *cls) {
    int m = PyErr_ExceptionMatches(cls);
    PyErr_Clear();
    return m;
}

static PyObject *list_ops(PyObject *self, PyObject *seed_obj) {
    long seed = PyLong_AsLong(seed_obj);
    if (seed == -1 && PyErr_Occurred()) return NULL;
    PyObject *l = PyList_New(3);
    if (l == NULL) return NULL;
    for (long i = 0; i < 3; i++) {
        if (PyList_SetItem(l, i, PyLong_FromLong(seed + i)) < 0) { /* steals */
            Py_DECREF(l);
            return NULL;
        }
    }
    PyObject *s = PyUnicode_FromString("x");
    if (s == NULL || PyList_Append(l, s) < 0) {
        Py_XDECREF(s);
        Py_DECREF(l);
        return NULL;
    }
    Py_DECREF(s); /* PyList_Append does not steal */
    PyObject *second = Py_XNewRef(PyList_GetItem(l, 1)); /* borrowed */
    Py_ssize_t n = PyList_Size(l);
    int get_oob = PyList_GetItem(l, 99) == NULL && caught(PyExc_IndexError);
    /* SetItem steals the new item even on failure. */
    int set_oob = PyList_SetItem(l, -1, PyLong_FromLong(7)) == -1 && caught(PyExc_IndexError);
    int size_of_int = PyList_Size(second) == -1 && caught(PyExc_SystemError);
    int append_to_int = PyList_Append(second, l) == -1 && caught(PyExc_SystemError);
    return pack(7, l, PyLong_FromSsize_t(n), second, PyBool_FromLong(get_oob),
                PyBool_FromLong(set_oob), PyBool_FromLong(size_of_int),
                PyBool_FromLong(append_to_int));
}

static PyObject *dict_ops(PyObject *self, PyObject *seed_obj) {
    long seed = PyLong_AsLong(seed_obj);
    if (seed == -1 && PyErr_Occurred()) return NULL;
    PyObject *d = PyDict_New();
    if (d == NULL) return NULL;
    const char *names[] = {"a", "b", "c"};
    for (long i = 0; i < 3; i++) {
        PyObject *k = PyUnicode_FromString(names[i]), *v = PyLong_FromLong(seed + i);
        int rc = (k != NULL && v != NULL) ? PyDict_SetItem(d, k, v) : -1; /* steals nothing */
        Py_XDECREF(k);
        Py_XDECREF(v);
        if (rc < 0) {
            Py_DECREF(d);
            return NULL;
        }
    }
    PyObject *key_b = PyUnicode_FromString("b"), *key_z = PyUnicode_FromString("z");
    PyObject *bad_key = PyList_New(0);
    PyObject *hit = Py_XNewRef(PyDict_GetItemWithError(d, key_b)); /* borrowed */
    int hit_ok = hit != NULL && PyErr_Occurred() == NULL;
    int miss_ok = PyDict_GetItemWithError(d, key_z) == NULL && PyErr_Occurred() == NULL;
    int unhashable = PyDict_GetItemWithError(d, bad_key) == NULL && caught(PyExc_TypeError);
    int set_unhashable = PyDict_SetItem(d, bad_key, key_b) == -1 && caught(PyExc_TypeError);
    int size_of_str = PyDict_Size(key_b) == -1 && caught(PyExc_SystemError);
    PyObject *keys = PyList_New(0), *values = PyList_New(0);
    Py_ssize_t pos = 0, only_keys = 0, only_values = 0;
    PyObject *k, *v;
    while (PyDict_Next(d, &pos, &k, &v)) { /* borrowed */
        PyList_Append(keys, k);
        PyList_Append(values, v);
    }
    pos = 0;
    while (PyDict_Next(d, &pos, &k, NULL)) only_keys++;
    pos = 0;
    while (PyDict_Next(d, &pos, NULL, &v)) only_values++;
    Py_XDECREF(key_b);
    Py_XDECREF(key_z);
    Py_XDECREF(bad_key);
    return pack(11, d, PyLong_FromSsize_t(PyDict_Size(d)), hit, PyBool_FromLong(hit_ok),
                PyBool_FromLong(miss_ok), PyBool_FromLong(unhashable),
                PyBool_FromLong(set_unhashable), PyBool_FromLong(size_of_str), keys, values,
                PyLong_FromSsize_t(only_keys * 10 + only_values));
}

FAST(obj_str_repr) {
    ARGS(1);
    PyObject *s = PyObject_Str(args[0]);
    if (s == NULL) return NULL;
    PyObject *r = PyObject_Repr(args[0]);
    if (r == NULL) {
        Py_DECREF(s);
        return NULL;
    }
    return pack(2, s, r);
}
FAST(obj_truth) { ARGS(1); return status(PyObject_IsTrue(args[0])); }
FAST(obj_size) { ARGS(1); return status(PyObject_Size(args[0])); }
FAST(obj_hash) { ARGS(1); return status(PyObject_Hash(args[0])); }
FAST(obj_compare) {
    ARGS(3);
    long op = PyLong_AsLong(args[2]);
    if (op == -1 && PyErr_Occurred()) return NULL;
    return PyObject_RichCompare(args[0], args[1], (int)op);
}
FAST(obj_getattr) { ARGS(2); return PyObject_GetAttr(args[0], args[1]); }
FAST(obj_setattr) {
    ARGS(3);
    if (PyObject_SetAttr(args[0], args[1], args[2]) < 0) return NULL;
    Py_RETURN_NONE;
}
FAST(obj_delattr) {
    ARGS(2);
    if (PyObject_SetAttr(args[0], args[1], NULL) < 0) return NULL;
    Py_RETURN_NONE;
}
FAST(obj_setattr_string) {
    ARGS(3);
    const char *name = PyUnicode_AsUTF8AndSize(args[1], NULL);
    if (name == NULL || PyObject_SetAttrString(args[0], name, args[2]) < 0) return NULL;
    Py_RETURN_NONE;
}
FAST(obj_getitem) { ARGS(2); return PyObject_GetItem(args[0], args[1]); }
FAST(obj_setitem) {
    ARGS(3);
    if (PyObject_SetItem(args[0], args[1], args[2]) < 0) return NULL;
    Py_RETURN_NONE;
}
FAST(obj_delitem) {
    ARGS(2);
    if (PyObject_DelItem(args[0], args[1]) < 0) return NULL;
    Py_RETURN_NONE;
}
FAST(obj_isinstance) { ARGS(2); return status(PyObject_IsInstance(args[0], args[1])); }
FAST(obj_issubclass) { ARGS(2); return status(PyObject_IsSubclass(args[0], args[1])); }
FAST(obj_iterate) {
    ARGS(1);
    PyObject *it = PyObject_GetIter(args[0]);
    if (it == NULL) return NULL;
    PyObject *out = PyList_New(0), *item;
    while (out != NULL && (item = PyIter_Next(it)) != NULL) { /* new reference */
        int rc = PyList_Append(out, item);
        Py_DECREF(item);
        if (rc < 0) Py_CLEAR(out);
    }
    Py_DECREF(it);
    if (PyErr_Occurred()) { /* an iterator error, not exhaustion */
        Py_XDECREF(out);
        return NULL;
    }
    return out;
}
FAST(obj_call) { ARGS(3); return PyObject_Call(args[0], args[1], NONE_TO_NULL(args[2])); }
FAST(obj_call_object) { ARGS(2); return PyObject_CallObject(args[0], NONE_TO_NULL(args[1])); }
FAST(obj_call_noargs) { ARGS(1); return PyObject_CallNoArgs(args[0]); }

/* C -> Python -> C ...: recurse(cb, n) = 0 for n == 0, else cb(n - 1) + 1, where
 * cb is expected to call recurse again. */
FAST(recurse) {
    ARGS(2);
    long n = PyLong_AsLong(args[1]);
    if (n == -1 && PyErr_Occurred()) return NULL;
    if (n == 0) return PyLong_FromLong(0);
    PyObject *call_args = PyTuple_New(1);
    if (call_args == NULL) return NULL;
    PyTuple_SetItem(call_args, 0, PyLong_FromLong(n - 1));
    PyObject *r = PyObject_Call(args[0], call_args, NULL);
    Py_DECREF(call_args);
    if (r == NULL) return NULL;
    long v = PyLong_AsLong(r);
    Py_DECREF(r);
    if (v == -1 && PyErr_Occurred()) return NULL;
    return PyLong_FromLong(v + 1);
}

FAST(new_exc) { /* name, doc | None, base | None, dict | None */
    ARGS(4);
    const char *name = PyUnicode_AsUTF8AndSize(args[0], NULL);
    if (name == NULL) return NULL;
    const char *doc = NULL;
    if (args[1] != Py_None && (doc = PyUnicode_AsUTF8AndSize(args[1], NULL)) == NULL) return NULL;
    return PyErr_NewExceptionWithDoc(name, doc, NONE_TO_NULL(args[2]), NONE_TO_NULL(args[3]));
}

FAST(exc_cause) { /* exc, cause | None -> (GetCause or None, __suppress_context__) */
    ARGS(2);
    PyException_SetCause(args[0], Py_XNewRef(NONE_TO_NULL(args[1]))); /* steals */
    PyObject *got = PyException_GetCause(args[0]);                    /* new reference */
    PyObject *name = PyUnicode_FromString("__suppress_context__");
    PyObject *suppress = name == NULL ? NULL : PyObject_GetAttr(args[0], name);
    Py_XDECREF(name);
    return pack(2, got != NULL ? got : Py_NewRef(Py_None), suppress);
}

FAST(exc_traceback) { /* exc, tb | None -> (SetTraceback status, GetTraceback or None) */
    ARGS(2);
    int rc = PyException_SetTraceback(args[0], args[1]); /* does not steal */
    if (rc < 0) return NULL;
    PyObject *got = PyException_GetTraceback(args[0]); /* new reference */
    return pack(2, PyLong_FromLong(rc), got != NULL ? got : Py_NewRef(Py_None));
}

FAST(warn) { /* category | None, message, stacklevel */
    ARGS(3);
    const char *msg = PyUnicode_AsUTF8AndSize(args[1], NULL);
    long level = PyLong_AsLong(args[2]);
    if (msg == NULL || (level == -1 && PyErr_Occurred())) return NULL;
    if (PyErr_WarnEx(NONE_TO_NULL(args[0]), msg, level) < 0) return NULL;
    Py_RETURN_NONE;
}

FAST(unraisable) {
    ARGS(1);
    PyErr_SetString(PyExc_ValueError, "unraisable boom");
    PyErr_WriteUnraisable(args[0]);
    return PyBool_FromLong(PyErr_Occurred() == NULL);
}

FAST(print_ex) {
    ARGS(1);
    long flag = PyLong_AsLong(args[0]);
    PyErr_SetString(PyExc_TypeError, "printed");
    PyErr_PrintEx((int)flag);
    return PyBool_FromLong(PyErr_Occurred() == NULL);
}

/* The Phase 1B PyExc_* variables: class hierarchy and PyErr_Occurred identity. */
static PyObject *exc_vars(PyObject *self, PyObject *unused) {
    /* UnicodeDecodeError cannot be raised from a bare message (CPython builds the
     * instance eagerly and fails), so only its name and place in the hierarchy are read. */
    PyObject *vars[] = {PyExc_UserWarning, PyExc_Warning, PyExc_NotImplementedError,
                        PyExc_BufferError};
    int same[4];
    for (int i = 0; i < 4; i++) {
        PyErr_SetString(vars[i], "x");
        same[i] = PyErr_Occurred() == vars[i];
        PyErr_Clear();
    }
    PyObject *name_attr = PyUnicode_FromString("__name__");
    PyObject *decode_name = name_attr == NULL ? NULL : PyObject_GetAttr(PyExc_UnicodeDecodeError, name_attr);
    Py_XDECREF(name_attr);
    return pack(10, PyBool_FromLong(PyErr_GivenExceptionMatches(PyExc_NotImplementedError, PyExc_RuntimeError)),
                PyBool_FromLong(PyErr_GivenExceptionMatches(PyExc_UnicodeDecodeError, PyExc_ValueError)),
                PyBool_FromLong(PyErr_GivenExceptionMatches(PyExc_BufferError, PyExc_Exception)),
                PyBool_FromLong(PyErr_GivenExceptionMatches(PyExc_UserWarning, PyExc_Warning)),
                PyBool_FromLong(PyErr_GivenExceptionMatches(PyExc_UserWarning, PyExc_ValueError)),
                PyBool_FromLong(same[0]), PyBool_FromLong(same[1]), PyBool_FromLong(same[2]),
                PyBool_FromLong(same[3]), decode_name);
}

FAST(raise_not_implemented) { ARGS(1); PyErr_SetObject(PyExc_NotImplementedError, args[0]); return NULL; }

/* ---- Milestone 1 audit (#4363) ---- */

/* The shim's static `Py*_Type` objects are valid API arguments, and the
 * builtin classes convert back to those very pointers. */
static int builtin_is(PyObject *builtins, const char *name, PyTypeObject *expected) {
    PyObject *key = PyUnicode_FromString(name);
    PyObject *got = key == NULL ? NULL : PyObject_GetAttr(builtins, key);
    Py_XDECREF(key);
    int same = got == (PyObject *)expected;
    Py_XDECREF(got);
    return same;
}

FAST(static_types) { /* o, builtins */
    ARGS(2);
    PyObject *big = PyLong_FromLong(1000000);
    int int_big = PyObject_IsInstance(big, (PyObject *)&PyLong_Type);
    int float_o = PyObject_IsInstance(args[0], (PyObject *)&PyFloat_Type);
    int object_o = PyObject_IsInstance(args[0], (PyObject *)&PyBaseObject_Type);
    Py_XDECREF(big);
    return pack(9, PyLong_FromLong(int_big), PyLong_FromLong(float_o), PyLong_FromLong(object_o),
                PyBool_FromLong(builtin_is(args[1], "int", &PyLong_Type)),
                PyBool_FromLong(builtin_is(args[1], "float", &PyFloat_Type)),
                PyBool_FromLong(builtin_is(args[1], "dict", &PyDict_Type)),
                PyBool_FromLong(builtin_is(args[1], "str", &PyUnicode_Type)),
                PyBool_FromLong(builtin_is(args[1], "object", &PyBaseObject_Type)),
                PyBool_FromLong(builtin_is(args[1], "type", &PyType_Type)));
}

/* The common re-raise idiom: the type is read back from the instance. */
FAST(reraise) {
    ARGS(1);
    PyErr_SetObject((PyObject *)Py_TYPE(args[0]), args[0]);
    return NULL;
}

/* PyType_GetFlags of a class that is a proxy, not a full PyTypeObject. */
#define BIT(flags, f) PyBool_FromLong(((flags) & (f)) != 0)
FAST(type_bits) { /* HEAPTYPE, then the *_SUBCLASS bits */
    ARGS(1);
    unsigned long f = PyType_GetFlags((PyTypeObject *)args[0]);
    return pack(9, BIT(f, Py_TPFLAGS_HEAPTYPE), BIT(f, Py_TPFLAGS_TYPE_SUBCLASS),
                BIT(f, Py_TPFLAGS_BASE_EXC_SUBCLASS), BIT(f, Py_TPFLAGS_LONG_SUBCLASS),
                BIT(f, Py_TPFLAGS_LIST_SUBCLASS), BIT(f, Py_TPFLAGS_TUPLE_SUBCLASS),
                BIT(f, Py_TPFLAGS_BYTES_SUBCLASS), BIT(f, Py_TPFLAGS_UNICODE_SUBCLASS),
                BIT(f, Py_TPFLAGS_DICT_SUBCLASS));
}
FAST(exc_class_check) { ARGS(1); return PyBool_FromLong(PyExceptionClass_Check(args[0])); }

/* Module pointers kept in statics past `Py_mod_exec`, as extensions do. */
static PyObject *g_mod, *g_mod_dict;

/* Uses the module and dict pointers saved by `exec_module`, long after init. */
static PyObject *late_module(PyObject *self, PyObject *unused) {
    PyObject *value = PyLong_FromLong(1234567), *extra = PyLong_FromLong(7654321);
    PyObject *answer_key = PyUnicode_FromString("ANSWER"), *dict_key = PyUnicode_FromString("VIA_DICT");
    if (value == NULL || extra == NULL || answer_key == NULL || dict_key == NULL) return NULL;
    int rc = PyModule_AddObjectRef(g_mod, "LATE", value);
    int rc2 = PyDict_SetItem(g_mod_dict, dict_key, extra);
    PyObject *answer = Py_XNewRef(PyDict_GetItemWithError(g_mod_dict, answer_key)); /* borrowed */
    Py_DECREF(value);
    Py_DECREF(extra);
    Py_DECREF(answer_key);
    Py_DECREF(dict_key);
    return pack(5, PyLong_FromLong(rc), PyLong_FromLong(rc2), answer,
                PyBool_FromLong(self == g_mod), PyBool_FromLong(PyModule_GetDict(g_mod) == g_mod_dict));
}

/* PyBytes_FromStringAndSize(NULL, n) is filled in place through PyBytes_AsString. */
static PyObject *filled_bytes(PyObject *self, PyObject *arg) {
    char *src = PyBytes_AsString(arg);
    if (src == NULL) return NULL;
    Py_ssize_t n = PyBytes_Size(arg);
    PyObject *b = PyBytes_FromStringAndSize(NULL, n);
    if (b == NULL) return NULL;
    char *dst = PyBytes_AsString(b);
    if (dst == NULL || PyBytes_Size(b) != n) {
        Py_DECREF(b);
        return NULL;
    }
    memcpy(dst, src, (size_t)n);
    return b;
}

/* A container kept in a static (a cache or registry) that Python keeps
 * mutating while C reads its items as borrowed references. */
static PyObject *g_cache;

FAST(cache_set) {
    ARGS(1);
    PyObject *old = g_cache;
    g_cache = Py_NewRef(args[0]);
    Py_XDECREF(old);
    Py_RETURN_NONE;
}
FAST(cache_peek) { /* dict key or list index */
    ARGS(1);
    PyObject *item;
    if (g_cache == NULL) {
        PyErr_SetString(PyExc_RuntimeError, "no cache");
        return NULL;
    }
    if (PyDict_Check(g_cache)) {
        item = PyDict_GetItemWithError(g_cache, args[0]);
    } else {
        long i = PyLong_AsLong(args[0]);
        if (i == -1 && PyErr_Occurred()) return NULL;
        item = PyList_GetItem(g_cache, i);
    }
    if (item == NULL) {
        if (PyErr_Occurred()) return NULL;
        Py_RETURN_NONE;
    }
    return Py_NewRef(item);
}
FAST(cache_clear) {
    ARGS(0);
    Py_CLEAR(g_cache);
    Py_RETURN_NONE;
}

/* Instances of builtin subclasses and exceptions keep their real type. */
FAST(kinds_of) {
    ARGS(1);
    PyObject *o = args[0];
    return pack(7, PyBool_FromLong(PyLong_Check(o)), PyBool_FromLong(PyUnicode_Check(o)),
                PyBool_FromLong(PyTuple_Check(o)), PyBool_FromLong(PyList_Check(o)),
                PyBool_FromLong(PyDict_Check(o)), PyBool_FromLong(PyBytes_Check(o)),
                PyBool_FromLong(PyExceptionInstance_Check(o)));
}
FAST(as_long_of) { ARGS(1); return status(PyLong_AsLong(args[0])); }
FAST(as_double_of) {
    ARGS(1);
    double v = PyFloat_AsDouble(args[0]);
    if (v == -1.0 && PyErr_Occurred()) return NULL;
    return PyFloat_FromDouble(v);
}
FAST(type_is) { ARGS(2); return PyBool_FromLong((PyObject *)Py_TYPE(args[0]) == args[1]); }
FAST(sizes_of) { /* PyTuple_Size / PyList_Size / PyDict_Size / PyBytes_Size, -1 where it fails */
    ARGS(1);
    Py_ssize_t t = PyTuple_Size(args[0]), l = PyList_Size(args[0]), d = PyDict_Size(args[0]);
    PyErr_Clear();
    Py_ssize_t b = PyBytes_Size(args[0]);
    PyErr_Clear();
    return pack(4, PyLong_FromSsize_t(t), PyLong_FromSsize_t(l), PyLong_FromSsize_t(d), PyLong_FromSsize_t(b));
}

static PyMethodDef methods[] = {
    {"noargs", noargs, METH_NOARGS, "noargs doc"},
    {"identity", identity, METH_VARARGS, NULL},
    {"list_ops", list_ops, METH_O, NULL},
    {"dict_ops", dict_ops, METH_O, NULL},
    {"exc_vars", exc_vars, METH_NOARGS, NULL},
    ENTRY(obj_str_repr), ENTRY(obj_truth), ENTRY(obj_size), ENTRY(obj_hash), ENTRY(obj_compare),
    ENTRY(obj_getattr), ENTRY(obj_setattr), ENTRY(obj_delattr), ENTRY(obj_setattr_string),
    ENTRY(obj_getitem), ENTRY(obj_setitem), ENTRY(obj_delitem), ENTRY(obj_isinstance),
    ENTRY(obj_issubclass), ENTRY(obj_iterate), ENTRY(obj_call), ENTRY(obj_call_object),
    ENTRY(obj_call_noargs), ENTRY(recurse), ENTRY(new_exc), ENTRY(exc_cause),
    ENTRY(exc_traceback), ENTRY(warn), ENTRY(unraisable), ENTRY(print_ex),
    ENTRY(raise_not_implemented), ENTRY(static_types), ENTRY(reraise),
    ENTRY(type_bits), ENTRY(exc_class_check), ENTRY(cache_set), ENTRY(cache_peek),
    ENTRY(cache_clear), ENTRY(kinds_of), ENTRY(as_long_of), ENTRY(as_double_of), ENTRY(type_is),
    ENTRY(sizes_of),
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
    {"fetch_unnormalized", fetch_unnormalized, METH_NOARGS, NULL},
    {"set_item_non_tuple", set_item_non_tuple, METH_O, NULL},
    {"kind", kind, METH_O, NULL},
    {"bigs", bigs, METH_NOARGS, NULL},
    {"as_long_overflow", as_long_overflow, METH_O, NULL},
    {"utf8", utf8, METH_O, NULL},
    {"make_submodule", make_submodule, METH_O, NULL},
    {"version", version, METH_NOARGS, NULL},
    {"module_info", module_info, METH_NOARGS, NULL},
    {"late_module", late_module, METH_NOARGS, NULL},
    {"filled_bytes", filled_bytes, METH_O, NULL},
    {NULL, NULL, 0, NULL}};

static int exec_module(PyObject *m) {
    g_mod = m;
    g_mod_dict = PyModule_GetDict(m); /* borrowed */
    PyObject *answer = PyLong_FromLong(42);
    if (answer == NULL) return -1;
    int rc = PyModule_AddObjectRef(m, "ANSWER", answer);
    Py_DECREF(answer);
    /* The static types as module attributes: `m.DictType is dict`. */
    if (rc == 0) rc = PyModule_AddObjectRef(m, "DictType", (PyObject *)&PyDict_Type);
    if (rc == 0) rc = PyModule_AddObjectRef(m, "IntType", (PyObject *)&PyLong_Type);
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
