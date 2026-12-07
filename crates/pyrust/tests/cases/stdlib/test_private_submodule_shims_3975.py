# Differential CPython 3.12.3 parity test for issue #3975 (U51):
# 21 private stdlib submodule shims and importlib.resources.Resource = str.

import asyncio
import asyncio.sslproto
import datetime
import email.message
import enum
import importlib
import importlib.metadata
import importlib.metadata._adapters
import importlib.metadata._collections
import importlib.metadata._functools
import importlib.metadata._itertools
import importlib.metadata._meta
import importlib.metadata._text
import importlib.resources
import importlib.resources._adapters
import importlib.resources._common
import importlib.resources._itertools
import importlib.resources._legacy
import io
import multiprocessing.forkserver
import os
import pathlib
import ssl
import struct
import sys
import tempfile
import tomllib
import tomllib._parser
import tomllib._re
import tomllib._types
import types
import warnings
import xml.sax
import xml.sax._exceptions
import zipfile
import zipfile._path
import zipfile._path.glob
import zoneinfo
import zoneinfo._common
import zoneinfo._tzpath
import zoneinfo._zoneinfo

# ── 0. Module metadata & package hierarchy ───────────────────────────────────

ALL_21 = [
    ("tomllib._parser", "tomllib", False),
    ("tomllib._re", "tomllib", False),
    ("tomllib._types", "tomllib", False),
    ("zoneinfo._common", "zoneinfo", False),
    ("zoneinfo._tzpath", "zoneinfo", False),
    ("zoneinfo._zoneinfo", "zoneinfo", False),
    ("xml.sax._exceptions", "xml.sax", False),
    ("zipfile._path", "zipfile._path", True),
    ("zipfile._path.glob", "zipfile._path", False),
    ("importlib.metadata._adapters", "importlib.metadata", False),
    ("importlib.metadata._collections", "importlib.metadata", False),
    ("importlib.metadata._functools", "importlib.metadata", False),
    ("importlib.metadata._itertools", "importlib.metadata", False),
    ("importlib.metadata._meta", "importlib.metadata", False),
    ("importlib.metadata._text", "importlib.metadata", False),
    ("importlib.resources._adapters", "importlib.resources", False),
    ("importlib.resources._common", "importlib.resources", False),
    ("importlib.resources._itertools", "importlib.resources", False),
    ("importlib.resources._legacy", "importlib.resources", False),
    ("multiprocessing.forkserver", "multiprocessing", False),
    ("asyncio.sslproto", "asyncio", False),
]

for mod_name, expected_pkg, expect_is_pkg in ALL_21:
    m = importlib.import_module(mod_name)
    assert m is sys.modules[mod_name], mod_name
    assert m.__name__ == mod_name, (mod_name, m.__name__)
    assert m.__package__ == expected_pkg, (mod_name, m.__package__, expected_pkg)
    assert hasattr(m, "__path__") == expect_is_pkg, (mod_name, hasattr(m, "__path__"))
print("meta_21_ok:", len(ALL_21))

# ── 1. tomllib._types, tomllib._re, tomllib._parser ──────────────────────────

print(
    "tomllib_identities:",
    tomllib._parser.loads is tomllib.loads,
    tomllib._parser.load is tomllib.load,
    tomllib._parser.TOMLDecodeError is tomllib.TOMLDecodeError,
    tomllib._parser.RE_NUMBER is tomllib._re.RE_NUMBER,
    tomllib._parser.RE_DATETIME is tomllib._re.RE_DATETIME,
    tomllib._parser.RE_LOCALTIME is tomllib._re.RE_LOCALTIME,
    tomllib._parser.match_to_number is tomllib._re.match_to_number,
    tomllib._parser.match_to_datetime is tomllib._re.match_to_datetime,
    tomllib._parser.match_to_localtime is tomllib._re.match_to_localtime,
    tomllib._types.Pos is int,
    tomllib._parser.Pos is tomllib._types.Pos,
)

# tomllib._re behavior
m_num_i = tomllib._re.RE_NUMBER.match("0x1_0")
m_num_f = tomllib._re.RE_NUMBER.match("3.14e1")
print(
    "tomllib_re_num:",
    tomllib._re.match_to_number(m_num_i, float),
    tomllib._re.match_to_number(m_num_f, float),
)
m_dt = tomllib._re.RE_DATETIME.match("2025-05-06T07:08:09.123+09:00")
m_d = tomllib._re.RE_DATETIME.match("2025-05-06")
m_t = tomllib._re.RE_LOCALTIME.match("07:08:09.5")
dt_val = tomllib._re.match_to_datetime(m_dt)
print(
    "tomllib_re_dt:",
    dt_val.isoformat(),
    tomllib._re.match_to_datetime(m_d).isoformat(),
    tomllib._re.match_to_localtime(m_t).isoformat(),
    tomllib._re.cached_tz("09", "00", "+") is tomllib._re.cached_tz("09", "00", "+"),
)

# tomllib._parser behavior
print(
    "tomllib_parser_consts:",
    " " in tomllib._parser.TOML_WS,
    "\n" in tomllib._parser.TOML_WS_AND_NEWLINE,
    "a" in tomllib._parser.BARE_KEY_CHARS,
    '"' in tomllib._parser.KEY_INITIAL_CHARS,
    tomllib._parser.BASIC_STR_ESCAPE_REPLACEMENTS["\\n"] == "\n",
    tomllib._parser.is_unicode_scalar_value(0x41),
    tomllib._parser.is_unicode_scalar_value(0xD800),
)
nd = tomllib._parser.NestedDict()
leaf = nd.get_or_create_nest(("a", "b"))
leaf["x"] = 1
nd.append_nest_to_list(("items",))
nd.get_or_create_nest(("items",))["k"] = "v"
print("tomllib_nested:", nd.dict)

fl = tomllib._parser.Flags()
fl.set(("a", "b"), tomllib._parser.Flags.FROZEN, recursive=True)
print(
    "tomllib_flags:",
    fl.is_(("a", "b"), tomllib._parser.Flags.FROZEN),
    fl.is_(("a", "b", "c"), tomllib._parser.Flags.FROZEN),
    fl.is_(("a",), tomllib._parser.Flags.FROZEN),
)
print(
    "tomllib_parser_helpers:",
    tomllib._parser.skip_chars("   abc", 0, tomllib._parser.TOML_WS),
    tomllib._parser.parse_key("a.b.'c.d' = 1", 0),
    tomllib._parser.loads('x = [1, 2, 3]\nname = "pyrust"\n'),
)

# ── 2. zoneinfo._common, zoneinfo._tzpath, zoneinfo._zoneinfo ────────────────

print(
    "zoneinfo_identities:",
    zoneinfo._common.ZoneInfoNotFoundError is zoneinfo.ZoneInfoNotFoundError,
    zoneinfo._tzpath.InvalidTZPathWarning is zoneinfo.InvalidTZPathWarning,
    zoneinfo._tzpath.reset_tzpath is zoneinfo.reset_tzpath,
    zoneinfo._tzpath.available_timezones is zoneinfo.available_timezones,
    zoneinfo._tzpath.TZPATH == zoneinfo.TZPATH,
    zoneinfo._zoneinfo.EPOCH == datetime.datetime(1970, 1, 1),
    zoneinfo._zoneinfo.EPOCHORDINAL == 719163,
    zoneinfo._zoneinfo._common is zoneinfo._common,
    zoneinfo._zoneinfo._tzpath is zoneinfo._tzpath,
)

# Build a minimal valid TZif v2 binary stream and parse with zoneinfo._common.load_data
v1_hdr = struct.pack(">4sc15x6l", b"TZif", b"2", 0, 0, 0, 0, 1, 4)
v1_body = struct.pack(">lBB", 0, 0, 0) + b"UTC\x00"
v2_hdr = struct.pack(">4sc15x6l", b"TZif", b"2", 0, 0, 0, 0, 1, 4)
v2_body = struct.pack(">lBB", 0, 0, 0) + b"UTC\x00"
tzif_blob = v1_hdr + v1_body + v2_hdr + v2_body + b"\nUTC0\n"
hdr_parsed = zoneinfo._common._TZifHeader.from_file(io.BytesIO(tzif_blob))
loaded = zoneinfo._common.load_data(io.BytesIO(tzif_blob))
print(
    "zoneinfo_common:",
    (hdr_parsed.version, hdr_parsed.typecnt, hdr_parsed.charcnt),
    loaded,
)

# zoneinfo._tzpath validation & helpers
try:
    zoneinfo._tzpath._validate_tzfile_path("/etc/passwd")
    abs_err = False
except ValueError:
    abs_err = True
try:
    zoneinfo._tzpath._validate_tzfile_path("foo/../bar")
    dotdot_err = False
except ValueError:
    dotdot_err = True
print("zoneinfo_tzpath_validate:", abs_err, dotdot_err)

# zoneinfo._zoneinfo helpers
tt1 = zoneinfo._zoneinfo._ttinfo(datetime.timedelta(hours=9), datetime.timedelta(0), "JST")
tt2 = zoneinfo._zoneinfo._ttinfo(datetime.timedelta(hours=9), datetime.timedelta(0), "JST")
print(
    "zoneinfo_zoneinfo_helpers:",
    tt1 == tt2,
    zoneinfo._zoneinfo._NO_TTINFO.tzname is None,
    zoneinfo._zoneinfo._post_epoch_days_before_year(1971),
    zoneinfo._zoneinfo._parse_tz_delta("-09:00"),
    zoneinfo._zoneinfo._parse_transition_time("02:30:00"),
    zoneinfo._zoneinfo.ZoneInfo.from_file(io.BytesIO(tzif_blob), key="UTC").key,
)

# ── 3. xml.sax._exceptions ───────────────────────────────────────────────────

sax_exc_names = [
    "SAXException",
    "SAXParseException",
    "SAXNotRecognizedException",
    "SAXNotSupportedException",
    "SAXReaderNotAvailable",
]
print(
    "xml_sax_exceptions:",
    [getattr(xml.sax._exceptions, n) is getattr(xml.sax, n) for n in sax_exc_names],
    str(xml.sax._exceptions.SAXException("boom")),
)

# ── 4. zipfile._path & zipfile._path.glob ────────────────────────────────────

print(
    "zipfile_path_identities:",
    zipfile._path.__all__,
    zipfile._path.Path is zipfile.Path,
    zipfile._path.CompleteDirs is zipfile.CompleteDirs,
    issubclass(zipfile._path.FastLookup, zipfile._path.CompleteDirs),
    zipfile._path.glob is zipfile._path.glob,
    zipfile._path.translate is zipfile._path.glob.translate,
)
print(
    "zipfile_glob:",
    zipfile._path.glob.translate("*.py"),
    zipfile._path.glob.translate("a?b.txt"),
    zipfile._path.glob.translate("**/*.txt"),
    zipfile._path.glob.translate("a[?]b.txt"),
    [m.group(0) for m in zipfile._path.glob.separate("a[?]txt")],
)
print(
    "zipfile_path_helpers:",
    list(zipfile._path._ancestry("a/b/c")),
    list(zipfile._path._parents("a/b/c")),
    list(zipfile._path._difference(["a", "b", "c"], ["b"])),
    list(zipfile._path._dedupe(["x", "y", "x", "z"])),
)

# End-to-end zipfile._path.Path check with in-memory archive
zbuf = io.BytesIO()
with zipfile.ZipFile(zbuf, "w") as zf:
    zf.writestr("pkg/hello.txt", "world")
zbuf.seek(0)
zp = zipfile._path.Path(zbuf, "pkg/hello.txt")
print("zipfile_path_read:", zp.exists(), zp.is_file(), zp.read_text(encoding="utf-8"))

# ── 5. importlib.metadata._* ─────────────────────────────────────────────────

# _collections
dd = importlib.metadata._collections.FreezableDefaultDict(list)
dd["a"].append(1)
dd.freeze()
missing_val = dd["b"]
pair = importlib.metadata._collections.Pair.parse("foo = bar = baz")
print(
    "meta_collections:",
    list(dd.keys()),
    missing_val,
    len(dd),
    pair.name,
    pair.value,
    isinstance(pair, tuple),
)

# _functools
class CounterBox:
    def __init__(self):
        self.calls = 0

    @importlib.metadata._functools.method_cache
    def compute(self, x):
        self.calls += 1
        return x * 10


cb = CounterBox()
cb.compute.cache_clear()
r1 = cb.compute(4)
r2 = cb.compute(4)
pn_upper = importlib.metadata._functools.pass_none(str.upper)
print("meta_functools:", r1, r2, cb.calls, pn_upper("hi"), pn_upper(None))

# _itertools
print(
    "meta_itertools:",
    list(importlib.metadata._itertools.unique_everseen("AAAABBBCCDAABBB")),
    list(importlib.metadata._itertools.unique_everseen("ABBCcAD", str.lower)),
    list(importlib.metadata._itertools.always_iterable(None)),
    list(importlib.metadata._itertools.always_iterable("abc")),
    list(importlib.metadata._itertools.always_iterable(b"xy")),
    list(importlib.metadata._itertools.always_iterable([1, 2])),
    list(importlib.metadata._itertools.always_iterable(42)),
    list(importlib.metadata._itertools.always_iterable("ab", base_type=None)),
)

# _text
fc = importlib.metadata._text.FoldedCase("Hello World")
print(
    "meta_text:",
    fc == "hello world",
    fc != "HELLO WORLD",
    "WORLD" in fc,
    importlib.metadata._text.FoldedCase("hello").in_("Hello World"),
    fc.index("O"),
    fc.split("O"),
    sorted([importlib.metadata._text.FoldedCase(s) for s in ["GAMMA", "alpha", "Beta"]]),
    hash(fc) == hash(importlib.metadata._text.FoldedCase("HELLO WORLD")),
)

# _adapters
raw_msg = email.message.Message()
raw_msg["Name"] = "demo-pkg"
raw_msg["Version"] = "1.0.0"
raw_msg["Classifier"] = "Programming Language :: Python :: 3"
raw_msg["Classifier"] = "License :: OSI Approved :: MIT License"
raw_msg["Keywords"] = "fast rust python"
raw_msg.set_payload("A demo package.")
adapted = importlib.metadata._adapters.Message(raw_msg)
print(
    "meta_adapters:",
    importlib.metadata._adapters.FoldedCase is importlib.metadata._text.FoldedCase,
    adapted["name"],
    adapted.json["name"],
    adapted.json["version"],
    adapted.json["classifier"],
    adapted.json["keywords"],
    adapted.json["description"],
)

# _meta
print(
    "meta_meta:",
    importlib.metadata._meta.PackageMetadata is importlib.metadata.PackageMetadata,
    importlib.metadata._meta.SimplePath is importlib.metadata.SimplePath,
    hasattr(importlib.metadata._meta, "_T"),
)

# ── 6. importlib.resources._* and Resource ───────────────────────────────────

print(
    "res_identities:",
    importlib.resources.Resource is str,
    importlib.resources._legacy.Resource is str,
    importlib.resources._common.files is importlib.resources.files,
    importlib.resources._common.as_file is importlib.resources.as_file,
    importlib.resources._legacy.open_binary is importlib.resources.open_binary,
    importlib.resources._legacy.read_binary is importlib.resources.read_binary,
    importlib.resources._legacy.open_text is importlib.resources.open_text,
    importlib.resources._legacy.read_text is importlib.resources.read_text,
    importlib.resources._legacy.contents is importlib.resources.contents,
    importlib.resources._legacy.is_resource is importlib.resources.is_resource,
    importlib.resources._legacy.path is importlib.resources.path,
)

# _itertools.only
try:
    importlib.resources._itertools.only([1, 2])
    only_err = None
except ValueError:
    only_err = "ValueError"
try:
    importlib.resources._itertools.only([1, 2], too_long=KeyError)
    only_custom = None
except KeyError:
    only_custom = "KeyError"
print(
    "res_itertools:",
    importlib.resources._itertools.only([99]),
    importlib.resources._itertools.only([], default="empty"),
    only_err,
    only_custom,
)

# _adapters
orphan = importlib.resources._adapters.CompatibilityFiles.OrphanPath("a", "b")
try:
    orphan.open()
    orphan_err = None
except FileNotFoundError:
    orphan_err = "FileNotFoundError"
try:
    importlib.resources._adapters._io_wrapper(io.BytesIO(b"hi"), mode="w")
    mode_err = None
except ValueError:
    mode_err = "ValueError"
raw_bio = io.BytesIO(b"hello")
print(
    "res_adapters:",
    orphan.name,
    orphan.is_file(),
    orphan.is_dir(),
    orphan.joinpath("c").name,
    orphan_err,
    mode_err,
    importlib.resources._adapters._io_wrapper(raw_bio, mode="rb") is raw_bio,
    importlib.resources._adapters._io_wrapper(io.BytesIO(b"hello"), mode="r", encoding="utf-8").read(),
)

# _common
print(
    "res_common:",
    importlib.resources._common.resolve("math").__name__,
    importlib.resources._common._is_present_dir(pathlib.Path(tempfile.gettempdir())),
)
with importlib.resources._common._tempfile(lambda: b"payload", suffix=".tmp") as tfp:
    tf_bytes = tfp.read_bytes()
print("res_common_tempfile:", tf_bytes, not tfp.exists())

# _legacy
print("res_legacy_norm:", importlib.resources._legacy.normalize_path("file.txt"))
try:
    importlib.resources._legacy.normalize_path("dir/file.txt")
    norm_err = None
except ValueError:
    norm_err = "ValueError"
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    @importlib.resources._legacy.deprecated
    def old_helper(x):
        return x + 1
    dep_res = old_helper(41)
print(
    "res_legacy_dep:",
    norm_err,
    dep_res,
    len(caught),
    caught[0].category is DeprecationWarning,
)

# ── 7. multiprocessing.forkserver ────────────────────────────────────────────

print(
    "forkserver_meta:",
    multiprocessing.forkserver.__all__,
    multiprocessing.forkserver.MAXFDS_TO_SEND,
    multiprocessing.forkserver.SIGNED_STRUCT.format,
    multiprocessing.forkserver.SIGNED_STRUCT.size,
    multiprocessing.forkserver.get_inherited_fds(),
    isinstance(multiprocessing.forkserver._forkserver, multiprocessing.forkserver.ForkServer),
)

fs = multiprocessing.forkserver.ForkServer()
fs.set_forkserver_preload(["math", "json"])
try:
    fs.set_forkserver_preload([123])
    preload_err = None
except TypeError:
    preload_err = "TypeError"
print("forkserver_preload:", fs._preload_modules, preload_err)

r_fd, w_fd = os.pipe()
try:
    multiprocessing.forkserver.write_signed(w_fd, -123456789)
    multiprocessing.forkserver.write_signed(w_fd, 987654321)
    v1 = multiprocessing.forkserver.read_signed(r_fd)
    v2 = multiprocessing.forkserver.read_signed(r_fd)
    os.close(w_fd)
    w_fd = -1
    try:
        multiprocessing.forkserver.read_signed(r_fd)
        eof_ok = False
    except EOFError:
        eof_ok = True
finally:
    if w_fd >= 0:
        os.close(w_fd)
    os.close(r_fd)
print("forkserver_signed_io:", v1, v2, eof_ok)

# ── 8. asyncio.sslproto ──────────────────────────────────────────────────────

print(
    "sslproto_enums:",
    issubclass(asyncio.sslproto.SSLProtocolState, enum.Enum),
    [(m.name, m.value) for m in asyncio.sslproto.SSLProtocolState],
    issubclass(asyncio.sslproto.AppProtocolState, enum.Enum),
    [(m.name, m.value) for m in asyncio.sslproto.AppProtocolState],
    asyncio.sslproto.SSLAgainErrors == (ssl.SSLWantReadError, ssl.SSLSyscallError),
)

print(
    "sslproto_flowcontrol:",
    asyncio.sslproto.add_flowcontrol_defaults(None, None, 256),
    asyncio.sslproto.add_flowcontrol_defaults(100, None, 256),
    asyncio.sslproto.add_flowcontrol_defaults(None, 20, 256),
    asyncio.sslproto.add_flowcontrol_defaults(64, 16, 256),
)
try:
    asyncio.sslproto.add_flowcontrol_defaults(10, 20, 256)
    fc_err = None
except ValueError:
    fc_err = "ValueError"
try:
    asyncio.sslproto._create_transport_context(True, None)
    srv_err = None
except ValueError:
    srv_err = "ValueError"
cli_ctx = asyncio.sslproto._create_transport_context(False, None)
print(
    "sslproto_ctx:",
    fc_err,
    srv_err,
    isinstance(cli_ctx, ssl.SSLContext),
    cli_ctx.check_hostname,
)

loop = asyncio.new_event_loop()
try:
    app_proto = asyncio.Protocol()
    waiter = loop.create_future()
    ssl_proto = asyncio.sslproto.SSLProtocol(loop, app_proto, cli_ctx, waiter)
    tr = ssl_proto._app_transport
    print(
        "sslproto_inst:",
        isinstance(ssl_proto, asyncio.protocols.BufferedProtocol),
        isinstance(tr, asyncio.sslproto._SSLProtocolTransport),
        isinstance(tr, asyncio.transports.Transport),
        ssl_proto._state is asyncio.sslproto.SSLProtocolState.UNWRAPPED,
        ssl_proto._app_state is asyncio.sslproto.AppProtocolState.STATE_INIT,
        tr.get_protocol() is app_proto,
        tr.get_extra_info("sslcontext") is cli_ctx,
        tr.get_extra_info("missing", "def"),
        tr.is_closing(),
        tr.can_write_eof(),
        tr.get_write_buffer_size(),
    )
    try:
        asyncio.sslproto.SSLProtocol(loop, app_proto, cli_ctx, None, ssl_handshake_timeout=0)
        hs_err = None
    except ValueError:
        hs_err = "ValueError"
    try:
        asyncio.sslproto.SSLProtocol(loop, app_proto, cli_ctx, None, ssl_shutdown_timeout=-1)
        sd_err = None
    except ValueError:
        sd_err = "ValueError"
    tr.close()
    print("sslproto_timeouts:", hs_err, sd_err)
finally:
    loop.close()
