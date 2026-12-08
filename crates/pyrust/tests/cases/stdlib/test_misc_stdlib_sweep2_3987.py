# CPython 3.12.3 differential parity test for misc stdlib API parity sweep 2
# (ChanyaVRC/pyrust#3987 / U55b):
#   1. tracemalloc: BaseFilter, Filter/DomainFilter MRO, Traceback Sequence/count/index
#   2. importlib.metadata: EntryPoint.dist, EntryPoint.pattern, EntryPoint._for
#   3. wsgiref.validate: WSGIWarning, assert_, header_re, bad_header_value_re, check_*
#   4. wsgiref.types: StartResponse, InputStream, ErrorStream, FileWrapper, _Readable
#   5. bdb: CO_GENERATOR, CO_COROUTINE, CO_ASYNC_GENERATOR, GENERATOR_AND_COROUTINE_FLAGS
#   6. threading: ExceptHookArgs structseq/class fields & descriptors
#   7. zipimport: cp437_table, _zip_directory_cache, _zip_searchorder,
#      zipimporter.get_resource_reader, zipimporter.load_module
#   8. OSError.characters_written descriptor & BlockingIOError parity

import bdb
import collections.abc
import errno
import importlib.metadata
import importlib.readers
import inspect
import io
import os
import re
import sys
import tempfile
import threading
import _thread
import tracemalloc
import typing
import warnings
import zipfile
import zipimport
import wsgiref.types as wtypes
import wsgiref.util as wutil
import wsgiref.validate as wval


# ── 1. tracemalloc ───────────────────────────────────────────────────────────
bf = tracemalloc.BaseFilter(True)
assert bf.inclusive is True
bf.inclusive = False
assert bf.inclusive is False
try:
    bf._match((0, 10, (("a.py", 1),), None))
    assert False, "expected NotImplementedError"
except NotImplementedError:
    pass

assert issubclass(tracemalloc.Filter, tracemalloc.BaseFilter)
assert issubclass(tracemalloc.DomainFilter, tracemalloc.BaseFilter)
assert not issubclass(tracemalloc.Filter, tracemalloc.DomainFilter)
assert not issubclass(tracemalloc.DomainFilter, tracemalloc.Filter)

flt = tracemalloc.Filter(True, "alpha.py", lineno=10)
dflt = tracemalloc.DomainFilter(True, 2)
assert isinstance(flt, tracemalloc.BaseFilter)
assert isinstance(dflt, tracemalloc.BaseFilter)
assert flt.inclusive is True and dflt.inclusive is True
assert dflt.domain == 2

class SizeFilter(tracemalloc.BaseFilter):
    def __init__(self, inclusive, min_size):
        super().__init__(inclusive)
        self.min_size = min_size

    def _match(self, trace):
        domain, size, tb, total = trace
        return (size >= self.min_size) ^ (not self.inclusive)

snap = tracemalloc.Snapshot(
    [
        (0, 100, (("a.py", 1),), 1),
        (0, 500, (("b.py", 2),), 1),
        (2, 1000, (("c.py", 3),), 1),
    ],
    5,
)
snap_big = snap.filter_traces([SizeFilter(True, 400)])
assert [t.size for t in snap_big.traces] == [500, 1000]
snap_small = snap.filter_traces([SizeFilter(False, 400)])
assert [t.size for t in snap_small.traces] == [100]

assert issubclass(tracemalloc.Traceback, collections.abc.Sequence)
tb = tracemalloc.Traceback((("c.py", 3), ("b.py", 2), ("a.py", 1), ("b.py", 2)))
assert isinstance(tb, collections.abc.Sequence)
fb = tracemalloc.Frame(("b.py", 2))
fa = tracemalloc.Frame(("a.py", 1))
fc = tracemalloc.Frame(("c.py", 3))
fx = tracemalloc.Frame(("x.py", 9))

assert tb.count(fb) == 2
assert tb.count(fa) == 1
assert tb.count(fc) == 1
assert tb.count(fx) == 0
assert tb.count(("b.py", 2)) == 0

assert tb.index(fb) == 0
assert tb.index(fb, 1) == 2
assert tb.index(fb, -2) == 2
assert tb.index(fa, 1, 3) == 1
assert tb.index(fc, -1) == 3

for args in [(fx,), (fb, 0, 0), (fb, 3), (("b.py", 2),)]:
    try:
        tb.index(*args)
        assert False, f"expected ValueError for {args}"
    except ValueError:
        pass
print("1_tracemalloc_ok")


# ── 2. importlib.metadata ────────────────────────────────────────────────────
EP = importlib.metadata.EntryPoint
assert hasattr(EP, "dist")
assert EP.dist is None
assert hasattr(EP, "pattern")
assert isinstance(EP.pattern, re.Pattern)

ep = EP(name="cli", value="pkg.sub:main [dev, test]", group="console_scripts")
assert ep.dist is None
m = EP.pattern.match(ep.value)
assert m is not None
assert m.groupdict() == {
    "module": "pkg.sub",
    "attr": "main",
    "extras": "[dev, test]",
}
m_simple = EP.pattern.match("just_a_module")
assert m_simple is not None
assert m_simple.groupdict() == {
    "module": "just_a_module",
    "attr": None,
    "extras": None,
}
assert EP.pattern.match("bad value!!") is None

sentinel_dist = object()
ret = ep._for(sentinel_dist)
assert ret is ep
assert ep.dist is sentinel_dist

with tempfile.TemporaryDirectory() as tmpdir:
    dist_dir = os.path.join(tmpdir, "demo_ep_3987-1.0.0.dist-info")
    os.makedirs(dist_dir)
    with open(os.path.join(dist_dir, "METADATA"), "w", encoding="utf-8") as f:
        f.write("Metadata-Version: 2.1\nName: demo-ep-3987\nVersion: 1.0.0\n")
    with open(os.path.join(dist_dir, "entry_points.txt"), "w", encoding="utf-8") as f:
        f.write("[demo.group]\nrun = demo_mod:entry\n")
    dist = importlib.metadata.Distribution.at(dist_dir)
    eps = dist.entry_points
    assert len(eps) == 1
    assert eps["run"].dist is dist
print("2_importlib_metadata_ok")


# ── 3. wsgiref.validate ──────────────────────────────────────────────────────
assert issubclass(wval.WSGIWarning, Warning)
assert isinstance(wval.header_re, re.Pattern)
assert isinstance(wval.bad_header_value_re, re.Pattern)
assert wval.header_re.search("Content-Type") is not None
assert wval.header_re.search("123-Bad") is None
assert wval.bad_header_value_re.search("ok value") is None
assert wval.bad_header_value_re.search("bad\x01val") is not None

wval.assert_(True)
try:
    wval.assert_(False, "failed_check")
    assert False
except AssertionError as exc:
    assert str(exc) == "failed_check"

assert wval.check_string_type("hello", "Field") == "hello"
class MyStr(str):
    pass
for bad_s in [123, b"bytes", MyStr("sub")]:
    try:
        wval.check_string_type(bad_s, "Field")
        assert False, f"expected AssertionError for {bad_s!r}"
    except AssertionError:
        pass

wval.check_input(io.BytesIO(b"abc"))
try:
    wval.check_input(object())
    assert False
except AssertionError:
    pass

wval.check_errors(io.StringIO())
try:
    wval.check_errors(object())
    assert False
except AssertionError:
    pass

wval.check_status("200 OK")
with warnings.catch_warnings(record=True) as w_list:
    warnings.simplefilter("always")
    wval.check_status("200")
    assert len(w_list) == 1 and issubclass(w_list[0].category, wval.WSGIWarning)

for bad_status, exc_type in [
    ("20 OK", AssertionError),
    ("099 TooLow", AssertionError),
    ("abc OK", ValueError),
    (200, AssertionError),
]:
    try:
        wval.check_status(bad_status)
        assert False, f"expected {exc_type} for {bad_status!r}"
    except exc_type:
        pass

wval.check_headers([("Content-Type", "text/plain"), ("X-Custom", "1")])
for bad_headers in [
    (("Content-Type", "text/plain"),),
    [["Content-Type", "text/plain"]],
    [("OnlyOne",)],
    [("Status", "200 OK")],
    [("Bad:Name", "val")],
    [("Bad\nName", "val")],
    [("Trailing-", "val")],
    [("Trailing_", "val")],
    [("X-Ctrl", "bad\x07val")],
    [("X-Int", 123)],
]:
    try:
        wval.check_headers(bad_headers)
        assert False, f"expected AssertionError for {bad_headers!r}"
    except AssertionError:
        pass

wval.check_content_type("200 OK", [("Content-Type", "text/plain")])
wval.check_content_type("204 No Content", [])
wval.check_content_type("304 Not Modified", [])
for st, hdrs in [
    ("200 OK", []),
    ("204 No Content", [("Content-Type", "text/plain")]),
    ("304 Not Modified", [("Content-Type", "text/plain")]),
]:
    try:
        wval.check_content_type(st, hdrs)
        assert False, f"expected AssertionError for {st!r}, {hdrs!r}"
    except AssertionError:
        pass

wval.check_exc_info(None)
wval.check_exc_info((ValueError, ValueError("x"), None))
try:
    wval.check_exc_info([ValueError, ValueError("x"), None])
    assert False
except AssertionError:
    pass

wval.check_iterator([b"ok"])
for bad_it in ["abc", b"abc"]:
    try:
        wval.check_iterator(bad_it)
        assert False
    except AssertionError:
        pass

base_env = {"QUERY_STRING": "", "SCRIPT_NAME": "", "PATH_INFO": "/"}
wutil.setup_testing_defaults(base_env)
wval.check_environ(base_env)

# Missing QUERY_STRING warns with WSGIWarning
env_no_qs = dict(base_env)
del env_no_qs["QUERY_STRING"]
with warnings.catch_warnings(record=True) as w_qs:
    warnings.simplefilter("always")
    wval.check_environ(env_no_qs)
    assert any(issubclass(w.category, wval.WSGIWarning) for w in w_qs)

# Unknown REQUEST_METHOD warns with WSGIWarning
env_odd_method = dict(base_env)
env_odd_method["REQUEST_METHOD"] = "PROPFIND"
with warnings.catch_warnings(record=True) as w_rm:
    warnings.simplefilter("always")
    wval.check_environ(env_odd_method)
    assert any(issubclass(w.category, wval.WSGIWarning) for w in w_rm)

# Invalid environments raise AssertionError
class DictSub(dict):
    pass
bad_envs = [
    DictSub(base_env),
    {k: v for k, v in base_env.items() if k != "REQUEST_METHOD"},
    {**base_env, "HTTP_CONTENT_TYPE": "text/plain"},
    {**base_env, "CUSTOM_VAR": 42},
    {**base_env, "wsgi.version": [1, 0]},
    {**base_env, "wsgi.url_scheme": "ftp"},
    {**base_env, "SCRIPT_NAME": "/"},
    {**base_env, "SCRIPT_NAME": "noslash"},
    {**base_env, "PATH_INFO": "noslash"},
    {**base_env, "CONTENT_LENGTH": "-5"},
]
for be in bad_envs:
    try:
        wval.check_environ(be)
        assert False, "expected AssertionError for invalid environ"
    except AssertionError:
        pass
print("3_wsgiref_validate_ok")


# ── 4. wsgiref.types ─────────────────────────────────────────────────────────
assert wtypes.__all__ == [
    "StartResponse",
    "WSGIEnvironment",
    "WSGIApplication",
    "InputStream",
    "ErrorStream",
    "FileWrapper",
]
for proto_name in ("StartResponse", "InputStream", "ErrorStream", "FileWrapper", "_Readable"):
    cls = getattr(wtypes, proto_name)
    assert issubclass(cls, typing.Protocol), proto_name

assert hasattr(wtypes.StartResponse, "__call__")
for m_name in ("read", "readline", "readlines", "__iter__"):
    assert hasattr(wtypes.InputStream, m_name), m_name
for m_name in ("flush", "write", "writelines"):
    assert hasattr(wtypes.ErrorStream, m_name), m_name
assert hasattr(wtypes.FileWrapper, "__call__")
assert hasattr(wtypes._Readable, "read")
assert hasattr(wtypes, "_ExcInfo")
assert hasattr(wtypes, "_OptExcInfo")
print("4_wsgiref_types_ok")


# ── 5. bdb ───────────────────────────────────────────────────────────────────
assert bdb.CO_GENERATOR == 0x20 == inspect.CO_GENERATOR
assert bdb.CO_COROUTINE == 0x80 == inspect.CO_COROUTINE
assert bdb.CO_ASYNC_GENERATOR == 0x200 == inspect.CO_ASYNC_GENERATOR
assert bdb.GENERATOR_AND_COROUTINE_FLAGS == (
    bdb.CO_GENERATOR | bdb.CO_COROUTINE | bdb.CO_ASYNC_GENERATOR
) == 672
print("5_bdb_ok")


# ── 6. threading.ExceptHookArgs ──────────────────────────────────────────────
eha = threading.ExceptHookArgs
assert eha is _thread._ExceptHookArgs
assert issubclass(eha, tuple)
assert eha.n_fields == 4
assert eha.n_sequence_fields == 4
assert eha.n_unnamed_fields == 0
assert eha.__match_args__ == ("exc_type", "exc_value", "exc_traceback", "thread")

err_obj = ValueError("boom")
args_obj = eha((ValueError, err_obj, None, None))
assert isinstance(args_obj, tuple)
assert len(args_obj) == 4
assert args_obj.exc_type is ValueError
assert args_obj.exc_value is err_obj
assert args_obj.exc_traceback is None
assert args_obj.thread is None
assert eha.exc_type.__get__(args_obj) is ValueError
assert eha.exc_value.__get__(args_obj) is err_obj
assert eha.exc_traceback.__get__(args_obj) is None
assert eha.thread.__get__(args_obj) is None

args_kw = eha(sequence=(KeyError, KeyError("k"), None, None))
assert args_kw.exc_type is KeyError
args_dict = eha((1, 2, 3, 4), {})
assert tuple(args_dict) == (1, 2, 3, 4)

try:
    eha((1, 2, 3))
    assert False
except TypeError:
    pass
try:
    class SubEHA(eha):
        pass
    assert False
except TypeError:
    pass
try:
    args_obj.exc_type = None
    assert False
except AttributeError:
    pass
print("6_threading_excepthookargs_ok")


# ── 7. zipimport ─────────────────────────────────────────────────────────────
assert isinstance(zipimport.cp437_table, str)
assert len(zipimport.cp437_table) == 256
assert zipimport.cp437_table == bytes(range(256)).decode("cp437")
assert isinstance(zipimport._zip_directory_cache, dict)
assert isinstance(zipimport._zip_searchorder, tuple)
assert len(zipimport._zip_searchorder) == 4

with tempfile.TemporaryDirectory() as tmpdir:
    zpath = os.path.join(tmpdir, "res_3987.zip")
    with zipfile.ZipFile(zpath, "w") as zf:
        zf.writestr("zpkg3987/__init__.py", "VAL = 99\n")
        zf.writestr("zpkg3987/data.txt", b"hello-zip-resource")
        zf.writestr("zmod3987.py", "X = 7\n")

    zi = zipimport.zipimporter(zpath)
    assert zpath in zipimport._zip_directory_cache

    assert zi.get_resource_reader("zmod3987") is None
    assert zi.get_resource_reader("nonexistent_3987") is None
    reader = zi.get_resource_reader("zpkg3987")
    assert isinstance(reader, importlib.readers.ZipReader)
    assert reader.is_resource("data.txt") is True
    assert reader.is_resource("missing.txt") is False
    assert reader.files().joinpath("data.txt").read_bytes() == b"hello-zip-resource"

    try:
        with warnings.catch_warnings(record=True) as w_load:
            warnings.simplefilter("always")
            mod = zi.load_module("zmod3987")
            assert mod.X == 7
            assert any(issubclass(w.category, DeprecationWarning) for w in w_load)
    finally:
        sys.modules.pop("zmod3987", None)
print("7_zipimport_ok")


# ── 8. OSError.characters_written ────────────────────────────────────────────
assert hasattr(OSError, "characters_written")
assert "characters_written" in OSError.__dict__
assert "characters_written" not in BlockingIOError.__dict__
assert OSError.characters_written is BlockingIOError.characters_written

e_bio = BlockingIOError(errno.EAGAIN, "again", 42)
assert e_bio.characters_written == 42
assert e_bio.filename is None
assert e_bio.args == (errno.EAGAIN, "again", 42)

# Descriptor protocol directly
desc = OSError.characters_written
assert desc.__get__(e_bio) == 42
desc.__set__(e_bio, 77)
assert e_bio.characters_written == 77
desc.__delete__(e_bio)
try:
    _ = e_bio.characters_written
    assert False
except AttributeError:
    pass
try:
    del e_bio.characters_written
    assert False
except AttributeError:
    pass

# OSError(EAGAIN, ..., count) remaps to BlockingIOError
e_remap = OSError(errno.EAGAIN, "again", 15)
assert type(e_remap) is BlockingIOError
assert e_remap.characters_written == 15
assert e_remap.filename is None

# -1 sentinel in constructor and assignment clears characters_written
e_neg1 = BlockingIOError(errno.EAGAIN, "again", -1)
assert e_neg1.filename is None
assert e_neg1.args == (errno.EAGAIN, "again", -1)
try:
    _ = e_neg1.characters_written
    assert False
except AttributeError:
    pass

e_remap_neg1 = OSError(errno.EAGAIN, "again", -1)
assert type(e_remap_neg1) is BlockingIOError
try:
    _ = e_remap_neg1.characters_written
    assert False
except AttributeError:
    pass

e_neg5 = BlockingIOError(errno.EAGAIN, "again", -5)
assert e_neg5.characters_written == -5

# Plain OSError without characters_written raises AttributeError until set
e_plain = OSError(1, "err")
try:
    _ = e_plain.characters_written
    assert False
except AttributeError:
    pass
e_plain.characters_written = 12
assert e_plain.characters_written == 12
e_plain.characters_written = -1
try:
    _ = e_plain.characters_written
    assert False
except AttributeError:
    pass

try:
    e_plain.characters_written = "not-an-int"
    assert False
except TypeError:
    pass
print("8_oserror_characters_written_ok")
print("all_3987_parity_ok")
