"""CPython 3.12.3 differential parity for stdlib __doc__ docstrings (#3989)."""

import argparse
import asyncio
import base64
import bisect
import bz2
import collections
import configparser
import contextlib
import copy
import csv
import dataclasses
import datetime
import decimal
import difflib
import dis
import email.message
import fnmatch
import fractions
import functools
import gc
import glob
import gzip
import hashlib
import heapq
import hmac
import html
import http.client
import inspect
import io
import ipaddress
import itertools
import json
import logging
import lzma
import math
import ntpath
import os
import pathlib
import posixpath
import pprint
import pydoc
import queue
import random
import re
import secrets
import shlex
import shutil
import socket
import sqlite3
import statistics
import struct
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import threading
import time
import tomllib
import traceback
import types
import unittest
import urllib.parse
import uuid
import warnings
import weakref
import zipfile
import zlib


def show(label, obj):
    doc = obj.__doc__
    assert doc is None or isinstance(doc, str), (label, type(doc))
    print(f"{label}: {doc!r}")


# ── 1. Stdlib module __doc__ & __dict__["__doc__"] ───────────────────────────
print("== stdlib modules ==")
for name, mod in [
    ("math", math),
    ("json", json),
    ("re", re),
    ("collections", collections),
    ("itertools", itertools),
    ("functools", functools),
    ("datetime", datetime),
    ("pathlib", pathlib),
    ("urllib.parse", urllib.parse),
    ("base64", base64),
    ("asyncio", asyncio),
    ("threading", threading),
    ("logging", logging),
    ("os", os),
    ("os.path", os.path),
    ("posixpath", posixpath),
    ("ntpath", ntpath),
    ("sys", sys),
    ("io", io),
    ("struct", struct),
    ("bisect", bisect),
    ("heapq", heapq),
    ("decimal", decimal),
    ("fractions", fractions),
    ("statistics", statistics),
    ("random", random),
    ("time", time),
    ("textwrap", textwrap),
    ("difflib", difflib),
    ("pprint", pprint),
    ("contextlib", contextlib),
    ("copy", copy),
    ("types", types),
    ("inspect", inspect),
    ("argparse", argparse),
    ("configparser", configparser),
    ("shutil", shutil),
    ("tempfile", tempfile),
    ("glob", glob),
    ("fnmatch", fnmatch),
    ("shlex", shlex),
    ("gzip", gzip),
    ("bz2", bz2),
    ("lzma", lzma),
    ("zipfile", zipfile),
    ("tarfile", tarfile),
    ("zlib", zlib),
    ("html", html),
    ("http.client", http.client),
    ("email.message", email.message),
    ("ipaddress", ipaddress),
    ("uuid", uuid),
    ("secrets", secrets),
    ("queue", queue),
    ("socket", socket),
    ("subprocess", subprocess),
    ("traceback", traceback),
    ("warnings", warnings),
    ("weakref", weakref),
    ("gc", gc),
    ("dis", dis),
]:
    assert isinstance(mod.__doc__, str) and mod.__doc__, name
    assert vars(mod)["__doc__"] == mod.__doc__, name
    assert mod.__dict__["__doc__"] == mod.__doc__, name
    show(f"mod:{name}", mod)

for name, mod in [
    ("dataclasses", dataclasses),
    ("tomllib", tomllib),
]:
    assert mod.__doc__ is None, (name, mod.__doc__)
    show(f"mod:{name}", mod)

# ── 2. Top-level stdlib functions ────────────────────────────────────────────
print("== stdlib functions ==")
for label, fn in [
    ("json.dumps", json.dumps),
    ("json.loads", json.loads),
    ("math.sin", math.sin),
    ("math.sqrt", math.sqrt),
    ("math.gcd", math.gcd),
    ("re.compile", re.compile),
    ("re.match", re.match),
    ("re.sub", re.sub),
    ("itertools.tee", itertools.tee),
    ("functools.reduce", functools.reduce),
    ("functools.lru_cache", functools.lru_cache),
    ("functools.wraps", functools.wraps),
    ("functools.cmp_to_key", functools.cmp_to_key),
    ("urllib.parse.urlparse", urllib.parse.urlparse),
    ("urllib.parse.urlencode", urllib.parse.urlencode),
    ("urllib.parse.quote", urllib.parse.quote),
    ("hashlib.pbkdf2_hmac", hashlib.pbkdf2_hmac),
    ("base64.b64encode", base64.b64encode),
    ("base64.b64decode", base64.b64decode),
    ("csv.reader", csv.reader),
    ("csv.writer", csv.writer),
    ("sqlite3.connect", sqlite3.connect),
    ("asyncio.run", asyncio.run),
    ("asyncio.gather", asyncio.gather),
    ("logging.getLogger", logging.getLogger),
    ("os.makedirs", os.makedirs),
    ("os.walk", os.walk),
    ("os.path.dirname", os.path.dirname),
    ("os.path.split", os.path.split),
    ("posixpath.join", posixpath.join),
    ("ntpath.dirname", ntpath.dirname),
    ("traceback.format_exc", traceback.format_exc),
    ("traceback.clear_frames", traceback.clear_frames),
    ("contextlib.contextmanager", contextlib.contextmanager),
    ("shutil.copytree", shutil.copytree),
    ("tempfile.mkstemp", tempfile.mkstemp),
    ("glob.glob", glob.glob),
    ("fnmatch.fnmatch", fnmatch.fnmatch),
    ("shlex.split", shlex.split),
    ("bisect.bisect_left", bisect.bisect_left),
    ("heapq.heappush", heapq.heappush),
    ("struct.pack", struct.pack),
    ("zlib.compress", zlib.compress),
    ("hmac.compare_digest", hmac.compare_digest),
    ("uuid.uuid4", uuid.uuid4),
    ("secrets.token_hex", secrets.token_hex),
    ("tomllib.loads", tomllib.loads),
    ("textwrap.dedent", textwrap.dedent),
    ("copy.deepcopy", copy.deepcopy),
    ("dis.dis", dis.dis),
]:
    assert isinstance(fn.__doc__, str) and fn.__doc__, label
    show(label, fn)

# ── 3. Stdlib classes, methods, classmethods, properties & bound methods ─────
print("== stdlib classes & methods ==")
for label, obj in [
    ("json.JSONEncoder", json.JSONEncoder),
    ("json.JSONEncoder.encode", json.JSONEncoder.encode),
    ("json.JSONEncoder().encode", json.JSONEncoder().encode),
    ("json.JSONDecoder.decode", json.JSONDecoder.decode),
    ("re.Pattern", re.Pattern),
    ("re.Pattern.search", re.Pattern.search),
    ("re.Match", re.Match),
    ("collections.Counter", collections.Counter),
    ("collections.Counter.most_common", collections.Counter.most_common),
    ("collections.Counter().most_common", collections.Counter().most_common),
    ("collections.OrderedDict", collections.OrderedDict),
    ("collections.OrderedDict.move_to_end", collections.OrderedDict.move_to_end),
    ("collections.deque", collections.deque),
    ("collections.deque.appendleft", collections.deque.appendleft),
    ("collections.deque().appendleft", collections.deque().appendleft),
    ("collections.defaultdict", collections.defaultdict),
    ("collections.ChainMap", collections.ChainMap),
    ("itertools.chain", itertools.chain),
    ("itertools.chain.from_iterable", itertools.chain.from_iterable),
    ("itertools.islice", itertools.islice),
    ("itertools.groupby", itertools.groupby),
    ("itertools.product", itertools.product),
    ("functools.partial", functools.partial),
    ("datetime.date", datetime.date),
    ("datetime.date.isoformat", datetime.date.isoformat),
    ("datetime.datetime", datetime.datetime),
    ("datetime.datetime.fromtimestamp", datetime.datetime.fromtimestamp),
    ("datetime.timedelta", datetime.timedelta),
    ("datetime.timezone", datetime.timezone),
    ("pathlib.PurePath", pathlib.PurePath),
    ("pathlib.PurePath.parent", pathlib.PurePath.parent),
    ("pathlib.Path", pathlib.Path),
    ("pathlib.Path.read_text", pathlib.Path.read_text),
    ("pathlib.Path.cwd", pathlib.Path.cwd),
    ("pathlib.Path('.').read_text", pathlib.Path(".").read_text),
    ("csv.Sniffer", csv.Sniffer),
    ("csv.DictReader", csv.DictReader),
    ("sqlite3.Connection", sqlite3.Connection),
    ("sqlite3.Connection.execute", sqlite3.Connection.execute),
    ("sqlite3.Cursor.fetchall", sqlite3.Cursor.fetchall),
    ("asyncio.Queue", asyncio.Queue),
    ("asyncio.Event", asyncio.Event),
    ("asyncio.Lock", asyncio.Lock),
    ("threading.Thread", threading.Thread),
    ("threading.Thread.start", threading.Thread.start),
    ("threading.Event", threading.Event),
    ("threading.Event.wait", threading.Event.wait),
    ("logging.Logger.info", logging.Logger.info),
    ("logging.Handler.emit", logging.Handler.emit),
    ("unittest.TestCase.assertEqual", unittest.TestCase.assertEqual),
    ("unittest.TestCase.assertRaises", unittest.TestCase.assertRaises),
    ("unittest.TestSuite.addTest", unittest.TestSuite.addTest),
    ("ipaddress.IPv4Address", ipaddress.IPv4Address),
    ("ipaddress.IPv4Address.compressed", ipaddress.IPv4Address.compressed),
    ("ipaddress.IPv4Interface", ipaddress.IPv4Interface),
    ("contextlib.ExitStack.enter_context", contextlib.ExitStack.enter_context),
    ("contextlib.AsyncExitStack.callback", contextlib.AsyncExitStack.callback),
    ("io.BytesIO.getvalue", io.BytesIO.getvalue),
    ("io.StringIO.flush", io.StringIO.flush),
    ("time.struct_time", time.struct_time),
    ("sys.version_info", sys.version_info),
    ("sys.flags", sys.flags),
    ("decimal.Decimal", decimal.Decimal),
    ("fractions.Fraction", fractions.Fraction),
    ("statistics.NormalDist", statistics.NormalDist),
    ("difflib.SequenceMatcher", difflib.SequenceMatcher),
    ("pprint.PrettyPrinter", pprint.PrettyPrinter),
    ("argparse.ArgumentParser", argparse.ArgumentParser),
    ("configparser.ConfigParser", configparser.ConfigParser),
    ("queue.Queue", queue.Queue),
]:
    show(label, obj)

# ── 4. inspect.getdoc & pydoc.render_doc ─────────────────────────────────────
print("== inspect.getdoc & pydoc.render_doc ==")
for label, obj in [
    ("json", json),
    ("json.dumps", json.dumps),
    ("math.sin", math.sin),
    ("collections.Counter.most_common", collections.Counter.most_common),
    ("datetime.datetime", datetime.datetime),
    ("pathlib.Path.read_text", pathlib.Path.read_text),
    ("urllib.parse.urlparse", urllib.parse.urlparse),
    ("traceback.format_exc", traceback.format_exc),
    ("unittest.TestCase.assertEqual", unittest.TestCase.assertEqual),
]:
    gd = inspect.getdoc(obj)
    assert isinstance(gd, str) and gd, label
    print(f"getdoc:{label}: {gd!r}")

for label, obj in [
    ("json.dumps", json.dumps),
    ("math.sin", math.sin),
    ("collections.Counter.most_common", collections.Counter.most_common),
]:
    rd = pydoc.plain(pydoc.render_doc(obj))
    first_line = inspect.getdoc(obj).splitlines()[0]
    assert first_line in rd, (label, first_line, rd)
    print(f"render_doc:{label}: ok ({first_line!r})")

# ── 5. User overrides, module mutation & isolation ───────────────────────────
print("== user overrides & isolation ==")


class FakePath:
    pass


FakePath.__module__ = "pathlib"
FakePath.__name__ = "Path"
FakePath.__qualname__ = "Path"
assert FakePath.__doc__ is None, FakePath.__doc__
print("user class masquerading as pathlib.Path:", FakePath.__doc__)


class SubCounter(collections.Counter):
    pass


assert SubCounter.__doc__ is None, SubCounter.__doc__
print("user subclass of collections.Counter:", SubCounter.__doc__)

# U20 builtins remain intact
assert len.__doc__ == "Return the number of items in a container."
assert str.split.__doc__.startswith("Return a list of the substrings")
print("u20 builtins ok")

# Module __doc__ assignment & deletion semantics
saved_doc = math.__doc__
math.__doc__ = "custom math doc"
assert math.__doc__ == "custom math doc"
assert math.__dict__["__doc__"] == "custom math doc"
math.__doc__ = None
assert math.__doc__ is None
assert math.__dict__["__doc__"] is None
del math.__doc__
assert math.__doc__ == types.ModuleType.__doc__
math.__doc__ = saved_doc
assert math.__doc__ == saved_doc
print("module mutation ok")
