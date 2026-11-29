# CPython 3.12.3 parity tests for the 100% native `sysconfig` module
# (issue #3521).  Every printed line is host independent: host-specific
# prefixes are never printed, paths are expanded from explicit `vars` and
# normalised to forward slashes, and platform differences (`nt` vs `posix`)
# are folded into booleans.

import io
import os
import sys
import sysconfig
import warnings

NT = os.name == "nt"


def norm(path):
    return path.replace(os.sep, "/")


def norm_dict(paths):
    return [(k, norm(paths[k])) for k in sorted(paths)]


def show_error(label, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except Exception as e:
        print(label, "->", type(e).__name__, e.args)
    else:
        print(label, "-> no error:", result)


# 1. Module metadata ---------------------------------------------------------
print("module:", sysconfig.__name__, sysconfig.__doc__)
print("__all__:", sysconfig.__all__)
for name in sysconfig.__all__:
    assert hasattr(sysconfig, name), name
print(
    "public callables:",
    sorted(
        n
        for n in dir(sysconfig)
        if not n.startswith("_") and callable(getattr(sysconfig, n))
    ),
)
print("os/sys/realpath:", sysconfig.os is os, sysconfig.sys is sys, sysconfig.realpath is os.path.realpath)
for func in (
    sysconfig.get_paths,
    sysconfig.get_path,
    sysconfig.get_config_vars,
    sysconfig.get_platform,
    sysconfig.parse_config_h,
    sysconfig.is_python_build,
):
    print("func:", func.__name__, func.__module__, func.__doc__.strip().splitlines()[0] if func.__doc__ else None)

# 2. Version ------------------------------------------------------------------
print("get_python_version:", sysconfig.get_python_version(), sysconfig.get_python_version() == f"{sys.version_info[0]}.{sys.version_info[1]}")
print("get_path_names:", sysconfig.get_path_names())
print("path names is _SCHEME_KEYS:", sysconfig.get_path_names() is sysconfig._SCHEME_KEYS)

# 3. Schemes ------------------------------------------------------------------
names = sysconfig.get_scheme_names()
print("scheme names type:", type(names).__name__, list(names) == sorted(names))
print("scheme names:", sorted(set(names) - {"deb_system", "posix_local"}))
venv_alias = "nt_venv" if NT else "posix_venv"
print("venv alias:", sysconfig._INSTALL_SCHEMES["venv"] is sysconfig._INSTALL_SCHEMES[venv_alias])
in_venv = sys.prefix != sys.base_prefix
expected_default = "venv" if in_venv else ("nt" if NT else "posix_prefix")
print("get_default_scheme:", sysconfig.get_default_scheme() == expected_default)
print("get_default_scheme == preferred prefix:", sysconfig.get_default_scheme() == sysconfig.get_preferred_scheme("prefix"))
print("preferred home:", sysconfig.get_preferred_scheme("home"))
print("preferred user:", sysconfig.get_preferred_scheme("user") == ("nt_user" if NT else "posix_user") or sys.platform == "darwin")
show_error("preferred invalid", sysconfig.get_preferred_scheme, "bogus")
show_error("preferred missing arg", sysconfig.get_preferred_scheme)
show_error("preferred too many", sysconfig.get_preferred_scheme, "prefix", 1)

# 4. Unexpanded schemes -------------------------------------------------------
for scheme in ("posix_prefix", "posix_home", "nt", "posix_user", "nt_user", "osx_framework_user"):
    raw = sysconfig.get_paths(scheme, expand=False)
    print("raw", scheme, list(raw.items()))
    assert raw is sysconfig._INSTALL_SCHEMES[scheme]
    for key in raw:
        assert sysconfig.get_path(key, scheme, expand=False) == raw[key]

# 5. Expanded schemes with explicit vars --------------------------------------
custom_vars = {
    "base": "/custom/base",
    "installed_base": "/custom/inst",
    "platbase": "/custom/plat",
    "installed_platbase": "/custom/inst_plat",
    "platlibdir": "lib",
    "py_version_short": "3.12",
    "py_version_nodot": "312",
    "py_version_nodot_plat": "312",
    "abiflags": "",
    "userbase": "/custom/user",
    "srcdir": "/custom/src",
    "projectbase": "/custom/proj",
}
for scheme in (
    "posix_prefix",
    "posix_home",
    "nt",
    "posix_user",
    "nt_user",
    "osx_framework_user",
    "posix_venv",
    "nt_venv",
    "venv",
):
    exp = sysconfig.get_paths(scheme, vars=dict(custom_vars), expand=True)
    print("expanded", scheme, norm_dict(exp))
    for key in sysconfig.get_path_names():
        got = sysconfig.get_path(key, scheme, vars=dict(custom_vars), expand=True)
        assert norm(got) == norm(exp[key]), (scheme, key)
        got = sysconfig.get_path(key, scheme=scheme, vars=dict(custom_vars))
        assert norm(got) == norm(exp[key]), (scheme, key)

# `vars` is extended with the configuration variables, never overridden.
passed = dict(custom_vars)
sysconfig.get_paths("nt", vars=passed)
print("vars extended:", passed["base"], "prefix" in passed, passed["platlibdir"], len(passed) > len(custom_vars))
print("vars default:", sorted(sysconfig.get_paths("nt").keys()))
print("default paths keys:", list(sysconfig.get_paths().keys()))
print("default path matches:", all(sysconfig.get_path(k) == sysconfig.get_paths()[k] for k in sysconfig.get_path_names()))

# 6. Errors -------------------------------------------------------------------
show_error("unknown scheme (expand)", sysconfig.get_paths, "no_such_scheme", vars=dict(custom_vars))
show_error("unknown scheme (raw)", sysconfig.get_paths, "no_such_scheme", None, False)
show_error("unknown path", sysconfig.get_path, "no_such_path", "nt", dict(custom_vars))
show_error("unknown path (raw)", sysconfig.get_path, "no_such_path", "nt", None, False)
show_error("get_path no args", sysconfig.get_path)
show_error("get_paths too many", sysconfig.get_paths, "nt", None, True, 1)
show_error("get_paths bad keyword", sysconfig.get_paths, bogus=1)
show_error("get_platform extra", sysconfig.get_platform, 1)
show_error("get_config_vars keyword", sysconfig.get_config_vars, foo=1)
show_error("get_config_var no args", sysconfig.get_config_var)

# 7. Template substitution -----------------------------------------------------
print("subst:", sysconfig._subst_vars("{a}/{b}", {"a": "x", "b": "y"}))
os.environ["SYSCONFIG_PARITY_VAR"] = "from-env"
print("subst env fallback:", sysconfig._subst_vars("{SYSCONFIG_PARITY_VAR}/z", {}))
del os.environ["SYSCONFIG_PARITY_VAR"]
try:
    sysconfig._subst_vars("{definitely_missing_var}", {})
except AttributeError as e:
    print("subst missing:", type(e).__name__, e, e.__cause__, e.__suppress_context__)
target = {"a": 1}
sysconfig._extend_dict(target, {"a": 2, "b": 3})
print("extend_dict:", target)

# 8. Late-bound module state --------------------------------------------------
sysconfig._INSTALL_SCHEMES["parity_custom"] = {"stdlib": "{base}/custom-{py_version_short}", "data": "{base}/data"}
print("custom scheme:", "parity_custom" in sysconfig.get_scheme_names())
print("custom paths:", norm_dict(sysconfig.get_paths("parity_custom", vars=dict(custom_vars))))
print("custom path:", norm(sysconfig.get_path("stdlib", "parity_custom", dict(custom_vars))))
del sysconfig._INSTALL_SCHEMES["parity_custom"]
print("custom removed:", "parity_custom" not in sysconfig.get_scheme_names())

saved_build, saved_base = sysconfig._PYTHON_BUILD, sysconfig._PROJECT_BASE
sysconfig._PYTHON_BUILD = True
sysconfig._PROJECT_BASE = "/parity/project"
print("makefile (build):", norm(sysconfig.get_makefile_filename()))
print("config.h (build):", norm(sysconfig.get_config_h_filename()))
sysconfig._PYTHON_BUILD = False
print("makefile (installed):", os.path.basename(sysconfig.get_makefile_filename()), os.path.basename(os.path.dirname(sysconfig.get_makefile_filename())).startswith("config"))
print("config.h (installed):", os.path.basename(sysconfig.get_config_h_filename()))
sysconfig._PYTHON_BUILD, sysconfig._PROJECT_BASE = saved_build, saved_base

# 9. Configuration variables --------------------------------------------------
cfg = sysconfig.get_config_vars()
print("config vars:", type(cfg).__name__, cfg is sysconfig.get_config_vars(), cfg is sysconfig._CONFIG_VARS, sysconfig._CONFIG_VARS_INITIALIZED)
for key in (
    "prefix",
    "exec_prefix",
    "py_version",
    "py_version_short",
    "py_version_nodot",
    "installed_base",
    "base",
    "installed_platbase",
    "platbase",
    "projectbase",
    "platlibdir",
    "abiflags",
    "py_version_nodot_plat",
    "LIBDEST",
    "BINLIBDEST",
    "INCLUDEPY",
    "EXT_SUFFIX",
    "EXE",
    "VERSION",
    "BINDIR",
    "TZPATH",
    "srcdir",
):
    assert key in cfg, key
print("py_version:", cfg["py_version_short"], cfg["py_version_nodot"], cfg["py_version"].startswith("3.12"))
# On POSIX CPython the Makefile dump overrides `prefix` / `exec_prefix` with the
# build-time values, so only the derived variables are compared there.
print("prefixes:",
    cfg["base"] == os.path.normpath(sys.prefix),
    cfg["platbase"] == os.path.normpath(sys.exec_prefix),
    cfg["installed_base"] == os.path.normpath(sys.base_prefix),
    cfg["installed_platbase"] == os.path.normpath(sys.base_exec_prefix),
    cfg["prefix"] == os.path.normpath(sys.prefix) or not NT,
    cfg["exec_prefix"] == os.path.normpath(sys.exec_prefix) or not NT,
)
print("platform vars:", cfg["EXE"] == (".exe" if NT else ""), cfg["VERSION"] == ("312" if NT else "3.12"), cfg["py_version_nodot_plat"] == ("312" if NT else ""), cfg["TZPATH"] == "" or not NT)
print("EXT_SUFFIX:", isinstance(cfg["EXT_SUFFIX"], str), cfg["EXT_SUFFIX"].endswith(".pyd" if NT else ".so"))
print("srcdir/BINDIR:", os.path.isabs(cfg["srcdir"]), os.path.isabs(cfg["BINDIR"]))
print("userbase:", os.path.basename(cfg["userbase"]) == ("Python" if NT else ".local") or "PYTHONUSERBASE" in os.environ)
# POSIX CPython reports the build-time directories for these.
print("LIBDEST:", norm(cfg["LIBDEST"]) == norm(sysconfig.get_path("stdlib")) or not NT, norm(cfg["INCLUDEPY"]) == norm(sysconfig.get_path("include")) or not NT)
print("get_config_var:", sysconfig.get_config_var("py_version_short"), sysconfig.get_config_var("py_version_nodot"), sysconfig.get_config_var("NONEXISTENT_KEY"))
multi = sysconfig.get_config_vars("py_version_short", "NONEXISTENT_KEY", "py_version_nodot")
print("get_config_vars multi:", type(multi).__name__, multi)
ext, missing = sysconfig.get_config_vars("EXT_SUFFIX", "NONEXISTENT_KEY")
print("get_config_vars EXT_SUFFIX:", isinstance(ext, str), missing)
print("get_config_vars()[]:", sysconfig.get_config_vars("NONEXISTENT_KEY"))

# Resetting the cache recomputes the variables.
sysconfig._CONFIG_VARS = None
sysconfig._CONFIG_VARS_INITIALIZED = False
fresh = sysconfig.get_config_vars()
print("reinit:", fresh is not cfg, fresh["prefix"] == cfg["prefix"], fresh["py_version_short"], sysconfig._CONFIG_VARS_INITIALIZED, sysconfig._CONFIG_VARS is fresh)

# 10. User base ---------------------------------------------------------------
saved_user_base = os.environ.get("PYTHONUSERBASE")
os.environ["PYTHONUSERBASE"] = "/parity/userbase"
print("PYTHONUSERBASE:", sysconfig._getuserbase())
del os.environ["PYTHONUSERBASE"]
if saved_user_base is not None:
    os.environ["PYTHONUSERBASE"] = saved_user_base
print("user base default:", os.path.basename(sysconfig._getuserbase()) in ("Python", ".local") or saved_user_base is not None)
print("preferred schemes:", sorted(sysconfig._get_preferred_schemes()))

# 11. get_platform ------------------------------------------------------------
plat = sysconfig.get_platform()
print("platform:", isinstance(plat, str), " " not in plat, plat.startswith(("linux-", "win", "macosx-", "freebsd", "openbsd", "netbsd")) or "-" in plat)
if NT:
    print("platform nt:", plat in ("win-amd64", "win-arm64", "win-arm32", "win32"))
elif sys.platform.startswith("linux"):
    print("platform linux:", plat == "linux-" + os.uname().machine.replace(" ", "_").replace("/", "-"))
saved_host = os.environ.get("_PYTHON_HOST_PLATFORM")
os.environ["_PYTHON_HOST_PLATFORM"] = "parity-host-platform"
print("host platform override:", (sysconfig.get_platform() == "parity-host-platform") == (not NT))
if saved_host is None:
    del os.environ["_PYTHON_HOST_PLATFORM"]
else:
    os.environ["_PYTHON_HOST_PLATFORM"] = saved_host

# 12. is_python_build ---------------------------------------------------------
print("is_python_build:", type(sysconfig.is_python_build()).__name__)
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    result = sysconfig.is_python_build(check_home=True)
    print("is_python_build(check_home):", type(result).__name__, [(w.category.__name__, str(w.message)) for w in caught])
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    sysconfig.is_python_build()
    print("no warning without check_home:", caught)

# 13. parse_config_h ----------------------------------------------------------
sample = io.StringIO(
    "#define HAVE_STDIO_H 1\n"
    '#define PY_FORMAT_SIZE_T "z"\n'
    "/* #undef HAVE_FOO_H */\n"
    "/* ignored comment */\n"
    "#define HEX_VALUE 0x10\n"
    "#define NEGATIVE -5\n"
    "#define PADDED  7\n"
    "#define EMPTY_VALUE \n"
    "#define NO_VALUE\n"
    "#define MACOSX_DEPLOYMENT_TARGET 10\n"
    "#define lowercase 1\n"
    "#define X 1\n"
    "#define Y1 1_0\n"
    "# define SPACED 1\n"
    "/*  #undef DOUBLE_SPACE */\n"
    "/* #undef ONLY_UNDEF */ trailing\n"
    '#define WITH_SPACES "a b" // c\n'
    "#define CRLF_VALUE 3\r\n"
    "#define PY_FORMAT_SIZE_T 2\n"
    "#define LAST_NO_NEWLINE 9"
)
parsed = sysconfig.parse_config_h(sample)
print("parse_config_h:", list(parsed.items()))
existing = {"EXISTING": 1, "HAVE_STDIO_H": 99}
result = sysconfig.parse_config_h(io.StringIO("#define HAVE_STDIO_H 1\n#define NEW_ONE two\n"), existing)
print("parse_config_h vars:", result is existing, list(existing.items()))
print("parse_config_h empty:", sysconfig.parse_config_h(io.StringIO("")))
print("parse_config_h kwargs:", sysconfig.parse_config_h(fp=io.StringIO("#define KW 1\n"), vars=None))
show_error("parse_config_h bytes", sysconfig.parse_config_h, io.BytesIO(b"#define A 1\n"))
show_error("parse_config_h no args", sysconfig.parse_config_h)

# 14. expand_makefile_vars ----------------------------------------------------
print("expand 1:", sysconfig.expand_makefile_vars("$(a)-${b}-$(a)", {"a": "1", "b": "2"}))
print("expand nested:", sysconfig.expand_makefile_vars("$(c)/x", {"c": "${a}", "a": "A"}))
print("expand untouched:", sysconfig.expand_makefile_vars("$(1bad) ${a $(a} $a", {"a": "1"}))
print("expand none:", sysconfig.expand_makefile_vars("plain", {}))
show_error("expand missing", sysconfig.expand_makefile_vars, "$(nope)", {})
show_error("expand non-str", sysconfig.expand_makefile_vars, 5, {})
