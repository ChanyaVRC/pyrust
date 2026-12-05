"""`.__doc__` always resolves on native callables, descriptors and types (#3845).

CPython 3.12.3 never raises AttributeError for `obj.__doc__` on builtin
functions, bound builtin methods, method/wrapper/classmethod/getset/member
descriptors, native stdlib functions/classes, modules, or instances: the value
is a `str` or `None`.  This fixture pins that a plain read, `getattr`, `hasattr`,
`dir()` and `inspect.getdoc` never fail, that user-written docstrings keep their
exact text, and the read-only vs writable split.  The docstring *text* of native
callables is deliberately not compared here (tracked by the docstring-table
work); only "str or None" is.
"""

import asyncio
import ast
import builtins
import collections
import ctypes
import datetime
import decimal
import email.message
import fractions
import functools
import http.client
import importlib
import inspect
import io
import itertools
import json
import logging
import math
import os
import pathlib
import re
import sqlite3
import sys
import tarfile
import time
import types
import typing
import unittest
import unittest.mock
import urllib.parse
import xml.etree.ElementTree
import zipfile


def doc_kind_ok(obj):
    doc = obj.__doc__
    return doc is None or isinstance(doc, str)


print("== representative objects ==")
samples = [
    ("len", len),
    ("print", print),
    ("json.dumps", json.dumps),
    ("json.loads", json.loads),
    ("math.sin", math.sin),
    ("os.path.join", os.path.join),
    ("re.compile", re.compile),
    ("asyncio.run", asyncio.run),
    ("[].append", [].append),
    ("'a'.split", "a".split),
    ("{}.get", {}.get),
    ("deque().append", collections.deque().append),
    ("JSONEncoder().encode", json.JSONEncoder().encode),
    ("list.append", list.append),
    ("str.split", str.split),
    ("int.__add__", int.__add__),
    ("object.__init__", object.__init__),
    ("(1).__add__", (1).__add__),
    ("(lambda).__get__", (lambda: 1).__get__),
    ("dict.fromkeys", dict.fromkeys),
    ("BaseException.args", BaseException.args),
    ("property.fget", property.fget),
    ("ast.AST", ast.AST),
    ("ast.Add", ast.Add),
    ("int", int),
    ("type", type),
    ("types.UnionType", types.UnionType),
    ("types.CodeType", types.CodeType),
    ("io.FileIO", io.FileIO),
    ("ctypes.c_int", ctypes.c_int),
    ("itertools.chain", itertools.chain),
    ("collections.deque", collections.deque),
    ("json module", json),
    ("os.environ", os.environ),
    ("sys.flags", sys.flags),
    ("sys.version_info", sys.version_info),
    ("sys.stdout", sys.stdout),
    ("object()", object()),
    ("None", None),
    ("1", 1),
    ("lambda", lambda: 1),
]
for label, obj in samples:
    print(label, doc_kind_ok(obj), hasattr(obj, "__doc__"), getattr(obj, "__doc__", "MISSING") is not ...)
    assert hasattr(obj, "__doc__"), label
    assert doc_kind_ok(obj), label

print("== user objects keep their docstring ==")


def with_doc():
    "function doc"


class Documented:
    "class doc"

    def method(self):
        "method doc"


class Undocumented:
    def method(self):
        pass


print(repr(with_doc.__doc__))
print(repr(Documented.__doc__), repr(Documented().__doc__))
print(repr(Documented.method.__doc__), repr(Documented().method.__doc__))
print(repr(Undocumented.__doc__), repr(Undocumented().__doc__))
print(repr(Undocumented.method.__doc__), repr(Undocumented().method.__doc__))
print(repr((lambda: 1).__doc__))
print(repr(types.ModuleType("m").__doc__))
print(repr(int.__doc__ is (5).__doc__))

print("== getattr/hasattr/dir/inspect ==")
for label, obj in [("len", len), ("json.dumps", json.dumps), ("ast.AST", ast.AST), ("list.append", list.append), ("lambda", lambda: 1)]:
    print(label, "__doc__" in dir(obj))
for label, obj in [("len", len), ("json.dumps", json.dumps), ("ast.AST", ast.AST), ("list.append", list.append), ("os.environ", os.environ), ("math.sin", math.sin)]:
    cleaned = inspect.getdoc(obj)
    print("getdoc", label, cleaned is None or isinstance(cleaned, str))
print(inspect.getdoc(with_doc), inspect.getdoc(Documented))


class CustomGetattribute:
    def __getattribute__(self, name):
        raise AttributeError(name)


try:
    CustomGetattribute().__doc__
except AttributeError as exc:
    print("custom __getattribute__ keeps AttributeError", exc)

print("== writability ==")


def try_set(label, target):
    try:
        target.__doc__ = "changed"
    except (AttributeError, TypeError) as exc:
        print(label, type(exc).__name__, exc)
    else:
        print(label, "writable")


try_set("len", len)
try_set("[].append", [].append)
try_set("list.append", list.append)
try_set("dict.fromkeys", dict.fromkeys)
try_set("BaseException.args", BaseException.args)
try_set("math.sin", math.sin)
try_set("int", int)
try_set("type", type)
try_set("deque.append", collections.deque().append)
try_set("types.UnionType", types.UnionType)
try_set("with_doc", with_doc)
try_set("Documented", Documented)
try_set("Undocumented", Undocumented)
try_set("lambda", lambda: 1)
print(repr(with_doc.__doc__), repr(Documented.__doc__), repr(Undocumented.__doc__))

for label, target in [("len", len), ("int", int)]:
    try:
        del target.__doc__
    except (AttributeError, TypeError) as exc:
        print("del", label, type(exc).__name__, exc)

print("== stdlib sweep ==")
MODULES = [
    "json", "ast", "math", "re", "os", "os.path", "sys", "io", "pathlib", "functools",
    "itertools", "collections", "datetime", "time", "typing", "types", "inspect",
    "unittest", "unittest.mock", "asyncio", "sqlite3", "decimal", "fractions",
    "http.client", "urllib.parse", "email.message", "logging", "zipfile", "tarfile",
    "xml.etree.ElementTree", "ctypes", "builtins",
]
# GUI/browser modules (antigravity, webbrowser, wsgiref.simple_server, turtle,
# tkinter, idlelib) are never imported here.
# `unittest.mock.call.__doc__` is a mock child in CPython too: `_Call` raises
# AttributeError for names in `tuple.__dict__` and answers from `__getattr__`.
EXEMPT = {"unittest.mock.call"}
# `builtin_function_or_method.__doc__` and the other descriptor/function type
# objects answer with their own `__doc__` getset in CPython (a quirk of static
# types without `tp_doc`); the object is not a str there and is not compared.
GETSET_DOC_TYPES = (
    types.BuiltinFunctionType,
    types.ClassMethodDescriptorType,
    types.GetSetDescriptorType,
    types.MemberDescriptorType,
    types.MethodDescriptorType,
    types.MethodWrapperType,
    types.WrapperDescriptorType,
)

failures = []
import_failures = []


def check(path, obj):
    if path in EXEMPT or any(obj is exempt for exempt in GETSET_DOC_TYPES):
        return
    try:
        doc = obj.__doc__
    except Exception as exc:
        failures.append((path, type(exc).__name__))
        return
    if not (doc is None or isinstance(doc, str)):
        failures.append((path, "non-str " + type(doc).__name__))


for module_name in MODULES:
    try:
        module = importlib.import_module(module_name)
    except Exception as exc:
        import_failures.append((module_name, type(exc).__name__))
        continue
    check(module_name, module)
    for name in sorted(dir(module)):
        if name.startswith("_") or (module_name == "typing" and name in ("io", "re")):
            continue  # typing.io / typing.re warn (stderr) on attribute access
        try:
            member = getattr(module, name)
        except Exception:
            continue
        path = module_name + "." + name
        check(path, member)
        if isinstance(member, type):
            for attr_name, raw in sorted(vars(member).items()):
                check(path + "." + attr_name, raw)
                try:
                    bound = getattr(member, attr_name)
                except Exception:
                    continue
                check(path + "." + attr_name + "[get]", bound)

print("import failures:", import_failures)
print("doc failures:", failures)
assert not import_failures, import_failures
assert not failures, failures[:20]
print("sweep ok")
