# Differential CPython 3.12.3 parity fixture for ChanyaVRC/pyrust#4279 (T16):
# Focused smoke parity for zero-reference private/__main__ modules
# (`_compat_pickle`, `importlib._abc`, `asyncio.__main__`, `sqlite3.__main__`)
# and remaining private/internal stdlib submodules.

import abc
import argparse
import code
import importlib
import importlib.abc
import sqlite3
import sys
import textwrap
import threading

import _compat_pickle
import asyncio.__main__ as asyncio_main
import importlib._abc as importlib_private_abc
import sqlite3.__main__ as sqlite3_main


def check_meta(name, expected_name=None, expected_pkg="", expected_spec=None):
    mod = importlib.import_module(name)
    exp_name = name if expected_name is None else expected_name
    exp_spec = name if expected_spec is None else expected_spec
    spec = getattr(mod, "__spec__", None)
    spec_name = None if spec is None else spec.name
    assert sys.modules[name] is mod, name
    assert mod.__name__ == exp_name, (name, mod.__name__, exp_name)
    assert mod.__package__ == expected_pkg, (name, mod.__package__, expected_pkg)
    assert spec_name == exp_spec, (name, spec_name, exp_spec)
    return mod


# ── 1. _compat_pickle ────────────────────────────────────────────────────────

check_meta("_compat_pickle")
cp_public = sorted(k for k in vars(_compat_pickle) if not k.startswith("__"))
print("compat_pickle_attrs:", cp_public)
print(
    "compat_pickle_types:",
    type(_compat_pickle.IMPORT_MAPPING).__name__,
    type(_compat_pickle.NAME_MAPPING).__name__,
    type(_compat_pickle.REVERSE_IMPORT_MAPPING).__name__,
    type(_compat_pickle.REVERSE_NAME_MAPPING).__name__,
    type(_compat_pickle.MULTIPROCESSING_EXCEPTIONS).__name__,
    type(_compat_pickle.PYTHON2_EXCEPTIONS).__name__,
    type(_compat_pickle.PYTHON3_OSERROR_EXCEPTIONS).__name__,
    type(_compat_pickle.PYTHON3_IMPORTERROR_EXCEPTIONS).__name__,
)
print(
    "compat_pickle_imports:",
    _compat_pickle.IMPORT_MAPPING["__builtin__"],
    _compat_pickle.IMPORT_MAPPING["copy_reg"],
    _compat_pickle.IMPORT_MAPPING["Queue"],
    _compat_pickle.IMPORT_MAPPING["cPickle"],
    _compat_pickle.IMPORT_MAPPING["StringIO"],
    _compat_pickle.IMPORT_MAPPING["urlparse"],
    _compat_pickle.IMPORT_MAPPING["_abcoll"],
)
print(
    "compat_pickle_names:",
    _compat_pickle.NAME_MAPPING[("__builtin__", "xrange")],
    _compat_pickle.NAME_MAPPING[("__builtin__", "reduce")],
    _compat_pickle.NAME_MAPPING[("exceptions", "StandardError")],
    _compat_pickle.NAME_MAPPING[("multiprocessing", "ProcessError")],
    _compat_pickle.NAME_MAPPING[("urllib", "quote")],
)
print(
    "compat_pickle_reverse:",
    _compat_pickle.REVERSE_IMPORT_MAPPING["builtins"],
    _compat_pickle.REVERSE_IMPORT_MAPPING["copyreg"],
    _compat_pickle.REVERSE_IMPORT_MAPPING["queue"],
    _compat_pickle.REVERSE_IMPORT_MAPPING["_pickle"],
    _compat_pickle.REVERSE_NAME_MAPPING[("builtins", "range")],
    _compat_pickle.REVERSE_NAME_MAPPING[("builtins", "FileNotFoundError")],
    _compat_pickle.REVERSE_NAME_MAPPING[("builtins", "ModuleNotFoundError")],
    _compat_pickle.REVERSE_NAME_MAPPING[("multiprocessing.context", "TimeoutError")],
)
print(
    "compat_pickle_excs:",
    _compat_pickle.MULTIPROCESSING_EXCEPTIONS,
    "ValueError" in _compat_pickle.PYTHON2_EXCEPTIONS,
    "WindowsError" in _compat_pickle.PYTHON2_EXCEPTIONS,
    "FileNotFoundError" in _compat_pickle.PYTHON3_OSERROR_EXCEPTIONS,
    _compat_pickle.PYTHON3_IMPORTERROR_EXCEPTIONS,
)
assert all(
    isinstance(k, str) and isinstance(v, str)
    for k, v in _compat_pickle.IMPORT_MAPPING.items()
)
assert all(
    isinstance(k, tuple) and len(k) == 2 and isinstance(v, tuple) and len(v) == 2
    for k, v in _compat_pickle.NAME_MAPPING.items()
)

# ── 2. importlib._abc ────────────────────────────────────────────────────────

check_meta("importlib._abc", expected_pkg="importlib")
print(
    "importlib_private_abc:",
    isinstance(importlib_private_abc.Loader, abc.ABCMeta),
    importlib.abc.Loader is importlib_private_abc.Loader,
    hasattr(importlib_private_abc.Loader, "create_module"),
    hasattr(importlib_private_abc.Loader, "load_module"),
    callable(importlib_private_abc.Loader.create_module),
    callable(importlib_private_abc.Loader.load_module),
    importlib_private_abc.abc is abc,
    importlib_private_abc._bootstrap is importlib._bootstrap,
)


class _DummyLoader(importlib_private_abc.Loader):
    pass


dummy_loader = _DummyLoader()
print("importlib_private_abc_create:", dummy_loader.create_module(None))
try:
    dummy_loader.load_module("_nonexistent_t16_mod")
    load_err = "no-error"
except ImportError:
    load_err = "ImportError"
print("importlib_private_abc_load:", load_err)

# ── 3. asyncio.__main__ (plain import must not start REPL or hang) ───────────

check_meta("asyncio.__main__", expected_pkg="asyncio")
print(
    "asyncio_main:",
    issubclass(asyncio_main.AsyncIOInteractiveConsole, code.InteractiveConsole),
    issubclass(asyncio_main.REPLThread, threading.Thread),
    callable(asyncio_main.AsyncIOInteractiveConsole.runcode),
    callable(asyncio_main.REPLThread.run),
    hasattr(asyncio_main, "console"),
    hasattr(asyncio_main, "repl_future"),
    sorted(
        k
        for k in (
            "AsyncIOInteractiveConsole",
            "REPLThread",
            "ast",
            "asyncio",
            "code",
            "concurrent",
            "futures",
            "inspect",
            "sys",
            "threading",
            "types",
            "warnings",
        )
        if hasattr(asyncio_main, k)
    ),
)

# ── 4. sqlite3.__main__ (plain import must not start shell or hang) ──────────

check_meta("sqlite3.__main__", expected_pkg="sqlite3")
print(
    "sqlite3_main:",
    issubclass(sqlite3_main.SqliteInteractiveConsole, code.InteractiveConsole),
    callable(sqlite3_main.SqliteInteractiveConsole.runsource),
    callable(sqlite3_main.execute),
    callable(sqlite3_main.main),
    sqlite3_main.sqlite3 is sqlite3,
    sqlite3_main.ArgumentParser is argparse.ArgumentParser,
    sqlite3_main.InteractiveConsole is code.InteractiveConsole,
    sqlite3_main.dedent is textwrap.dedent,
)
con = sqlite3.connect(":memory:")
sql_console = sqlite3_main.SqliteInteractiveConsole(con)
print("sqlite3_main_incomplete:", sql_console.runsource("SELECT 1"))
sqlite3_main.execute(con, "SELECT 2 + 3, 'ok'")
con.close()

# ── 5. Remaining private/internal & __main__ submodules ──────────────────────

PRIVATE_SUBMODULES = [
    ("_aix_support", "_aix_support", "", "_aix_support", ("aix_platform", "aix_buildtag")),
    ("_collections_abc", "collections.abc", "", "_collections_abc", ("Sequence", "Mapping", "Iterable")),
    ("_compression", "_compression", "", "_compression", ("BUFFER_SIZE", "BaseStream", "DecompressReader")),
    ("_frozen_importlib", "importlib._bootstrap", "importlib", "_frozen_importlib", ("ModuleSpec",)),
    ("_frozen_importlib_external", "importlib._bootstrap_external", "importlib", "_frozen_importlib_external", ("SourceFileLoader",)),
    ("importlib._bootstrap", "importlib._bootstrap", "importlib", "_frozen_importlib", ("ModuleSpec",)),
    ("importlib._bootstrap_external", "importlib._bootstrap_external", "importlib", "_frozen_importlib_external", ("SourceFileLoader",)),
    ("_markupbase", "_markupbase", "", "_markupbase", ("ParserBase",)),
    ("_osx_support", "_osx_support", "", "_osx_support", ("compiler_fixup", "customize_compiler")),
    ("_py_abc", "_py_abc", "", "_py_abc", ("ABCMeta", "get_cache_token")),
    ("_pydatetime", "_pydatetime", "", "_pydatetime", ("date", "datetime", "time", "timedelta", "UTC")),
    ("_pydecimal", "decimal", "", "_pydecimal", ("Decimal", "Context", "getcontext", "__xname__")),
    ("_pyio", "_pyio", "", "_pyio", ("IOBase", "StringIO", "BytesIO", "open", "valid_seek_flags")),
    ("_pylong", "_pylong", "", "_pylong", ("int_to_decimal_string", "int_from_string")),
    ("_sitebuiltins", "_sitebuiltins", "", "_sitebuiltins", ("Quitter", "_Printer", "_Helper")),
    ("_strptime", "_strptime", "", "_strptime", ("LocaleTime", "TimeRE", "_strptime_time")),
    ("_threading_local", "_threading_local", "", "_threading_local", ("local", "__all__")),
    ("_weakrefset", "_weakrefset", "", "_weakrefset", ("WeakSet", "__all__")),
    ("concurrent.futures._base", "concurrent.futures._base", "concurrent.futures", "concurrent.futures._base", ("Future", "Executor", "FIRST_COMPLETED")),
    ("ctypes._aix", "ctypes._aix", "ctypes", "ctypes._aix", ("find_library",)),
    ("ctypes._endian", "ctypes._endian", "ctypes", "ctypes._endian", ("BigEndianStructure", "LittleEndianStructure")),
    ("email._encoded_words", "email._encoded_words", "email", "email._encoded_words", ("encode_q", "decode_q")),
    ("email._header_value_parser", "email._header_value_parser", "email", "email._header_value_parser", ("get_address_list",)),
    ("email._parseaddr", "email._parseaddr", "email", "email._parseaddr", ("parsedate", "AddressList")),
    ("email._policybase", "email._policybase", "email", "email._policybase", ("Policy", "Compat32")),
    ("encodings.aliases", "encodings.aliases", "encodings", "encodings.aliases", ("aliases",)),
    ("ensurepip.__main__", "ensurepip.__main__", "ensurepip", "ensurepip.__main__", ("ensurepip", "sys")),
    ("ensurepip._uninstall", "ensurepip._uninstall", "ensurepip", "ensurepip._uninstall", ("argparse", "ensurepip", "sys", "_main")),
    ("importlib.metadata._adapters", "importlib.metadata._adapters", "importlib.metadata", "importlib.metadata._adapters", ("Message",)),
    ("importlib.metadata._collections", "importlib.metadata._collections", "importlib.metadata", "importlib.metadata._collections", ("FreezableDefaultDict", "Pair")),
    ("importlib.metadata._functools", "importlib.metadata._functools", "importlib.metadata", "importlib.metadata._functools", ("method_cache", "pass_none")),
    ("importlib.metadata._itertools", "importlib.metadata._itertools", "importlib.metadata", "importlib.metadata._itertools", ("unique_everseen", "always_iterable")),
    ("importlib.metadata._meta", "importlib.metadata._meta", "importlib.metadata", "importlib.metadata._meta", ("PackageMetadata", "SimplePath")),
    ("importlib.metadata._text", "importlib.metadata._text", "importlib.metadata", "importlib.metadata._text", ("FoldedCase",)),
    ("importlib.resources._adapters", "importlib.resources._adapters", "importlib.resources", "importlib.resources._adapters", ("SpecLoaderAdapter",)),
    ("importlib.resources._common", "importlib.resources._common", "importlib.resources", "importlib.resources._common", ("files", "as_file")),
    ("importlib.resources._itertools", "importlib.resources._itertools", "importlib.resources", "importlib.resources._itertools", ("only",)),
    ("importlib.resources._legacy", "importlib.resources._legacy", "importlib.resources", "importlib.resources._legacy", ("contents", "is_resource")),
    ("re._casefix", "re._casefix", "re", "re._casefix", ("_EXTRA_CASES",)),
    ("re._compiler", "re._compiler", "re", "re._compiler", ("compile",)),
    ("re._constants", "re._constants", "re", "re._constants", ("MAGIC", "LITERAL")),
    ("re._parser", "re._parser", "re", "re._parser", ("parse", "SubPattern")),
    ("tomllib._parser", "tomllib._parser", "tomllib", "tomllib._parser", ("loads", "TOMLDecodeError")),
    ("tomllib._re", "tomllib._re", "tomllib", "tomllib._re", ("RE_NUMBER", "RE_DATETIME")),
    ("tomllib._types", "tomllib._types", "tomllib", "tomllib._types", ("Pos",)),
    ("unittest._log", "unittest._log", "unittest", "unittest._log", ("_LoggingWatcher", "_CapturingHandler", "_AssertLogsContext")),
    ("xml.dom.minicompat", "xml.dom.minicompat", "xml.dom", "xml.dom.minicompat", ("NodeList", "EmptyNodeList", "defproperty")),
    ("xml.sax._exceptions", "xml.sax._exceptions", "xml.sax", "xml.sax._exceptions", ("SAXException", "SAXParseException")),
    ("zipfile._path", "zipfile._path", "zipfile._path", "zipfile._path", ("Path", "CompleteDirs")),
    ("zipfile._path.glob", "zipfile._path.glob", "zipfile._path", "zipfile._path.glob", ("translate", "separate")),
    ("zoneinfo._common", "zoneinfo._common", "zoneinfo", "zoneinfo._common", ("ZoneInfoNotFoundError", "load_data")),
    ("zoneinfo._tzpath", "zoneinfo._tzpath", "zoneinfo", "zoneinfo._tzpath", ("TZPATH", "reset_tzpath")),
    ("zoneinfo._zoneinfo", "zoneinfo._zoneinfo", "zoneinfo", "zoneinfo._zoneinfo", ("ZoneInfo", "EPOCH")),
]

for mod_name, exp_name, exp_pkg, exp_spec, req_attrs in PRIVATE_SUBMODULES:
    mod = check_meta(mod_name, exp_name, exp_pkg, exp_spec)
    missing = [a for a in req_attrs if not hasattr(mod, a)]
    assert not missing, (mod_name, missing)

print("private_submodules_ok:", len(PRIVATE_SUBMODULES))

# Also verify metadata of private C-extension shims (including `_decimal.__name__ == "decimal"`).
PRIVATE_SHIMS = (
    "_abc", "_ast", "_asyncio", "_bisect", "_blake2", "_bz2", "_codecs", "_collections",
    "_contextvars", "_csv", "_ctypes", "_datetime", "_elementtree", "_functools",
    "_hashlib", "_heapq", "_imp", "_io", "_json", "_locale", "_lsprof", "_lzma", "_md5",
    "_multiprocessing", "_opcode", "_operator", "_pickle", "_queue", "_random", "_sha1",
    "_sha2", "_sha3", "_signal", "_socket", "_sqlite3", "_sre", "_ssl", "_stat", "_statistics",
    "_string", "_struct", "_symtable", "_thread", "_tokenize", "_tracemalloc", "_typing",
    "_uuid", "_warnings", "_weakref", "_zoneinfo",
)
for shim_name in PRIVATE_SHIMS:
    check_meta(shim_name)
check_meta("_decimal", expected_name="decimal", expected_pkg="", expected_spec="_decimal")
print("private_shims_ok:", len(PRIVATE_SHIMS) + 1)

print(
    "bootstrap_identities:",
    sys.modules["_frozen_importlib"] is sys.modules["importlib._bootstrap"],
    sys.modules["_frozen_importlib_external"] is sys.modules["importlib._bootstrap_external"],
    sys.modules["encodings.aliases"].aliases["utf8"],
    sys.modules["encodings.aliases"].aliases["latin1"],
)

# ── 6. Platform-guarded multiprocessing.popen_* ──────────────────────────────

if sys.platform == "win32":
    mp_win = check_meta("multiprocessing.popen_spawn_win32", expected_pkg="multiprocessing")
    print(
        "mp_popen_win32:",
        mp_win.__all__,
        mp_win.Popen.method,
        isinstance(mp_win.TERMINATE, int),
    )
else:
    mp_fork = check_meta("multiprocessing.popen_fork", expected_pkg="multiprocessing")
    mp_spawn = check_meta("multiprocessing.popen_spawn_posix", expected_pkg="multiprocessing")
    mp_fs = check_meta("multiprocessing.popen_forkserver", expected_pkg="multiprocessing")
    print(
        "mp_popen_posix:",
        (mp_fork.__all__, mp_fork.Popen.method),
        (mp_spawn.__all__, mp_spawn.Popen.method),
        (mp_fs.__all__, mp_fs.Popen.method),
    )
