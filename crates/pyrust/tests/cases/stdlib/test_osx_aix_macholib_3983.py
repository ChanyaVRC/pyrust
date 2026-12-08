"""CPython 3.12.3 differential parity tests for _osx_support, _aix_support,
ctypes.macholib (dyld, dylib, framework), and ctypes._aix (issue #3983).
"""

import ctypes
import ctypes._aix as ctypes_aix
import ctypes.macholib
import ctypes.macholib.dyld as dyld
import ctypes.macholib.dylib as dylib
import ctypes.macholib.framework as framework
import io
import os
import re
import sys
import sysconfig
import tempfile
import _aix_support
import _osx_support


# --- 1. Package binding, metadata, and exports ------------------------------

assert sys.modules["_osx_support"] is _osx_support
assert sys.modules["_aix_support"] is _aix_support
assert sys.modules["ctypes.macholib"] is ctypes.macholib
assert sys.modules["ctypes.macholib.dylib"] is dylib
assert sys.modules["ctypes.macholib.framework"] is framework
assert sys.modules["ctypes.macholib.dyld"] is dyld
assert sys.modules["ctypes._aix"] is ctypes_aix

assert ctypes.macholib is sys.modules["ctypes.macholib"]
assert ctypes._aix is ctypes_aix
assert ctypes.macholib.dylib is dylib
assert ctypes.macholib.framework is framework
assert ctypes.macholib.dyld is dyld

assert _osx_support.__name__ == "_osx_support"
assert _osx_support.__package__ == ""
assert _osx_support.__all__ == [
    "compiler_fixup",
    "customize_config_vars",
    "customize_compiler",
    "get_platform_osx",
]
assert _aix_support.__name__ == "_aix_support"
assert _aix_support.__package__ == ""

assert ctypes.macholib.__name__ == "ctypes.macholib"
assert ctypes.macholib.__package__ == "ctypes.macholib"
assert ctypes.macholib.__version__ == "1.0"
assert isinstance(ctypes.macholib.__path__, list)

assert dylib.__name__ == "ctypes.macholib.dylib"
assert dylib.__package__ == "ctypes.macholib"
assert dylib.__all__ == ["dylib_info"]

assert framework.__name__ == "ctypes.macholib.framework"
assert framework.__package__ == "ctypes.macholib"
assert framework.__all__ == ["framework_info"]

assert dyld.__name__ == "ctypes.macholib.dyld"
assert dyld.__package__ == "ctypes.macholib"
assert dyld.__all__ == [
    "dyld_find",
    "framework_find",
    "framework_info",
    "dylib_info",
]
assert dyld.framework_info is framework.framework_info
assert dyld.dylib_info is dylib.dylib_info
assert hasattr(dyld, "chain")
assert hasattr(dyld, "islice")

assert ctypes_aix.__name__ == "ctypes._aix"
assert ctypes_aix.__package__ == "ctypes"
assert ctypes_aix.AIX_ABI == ctypes.sizeof(ctypes.c_void_p) * 8

def _pub_dir(mod):
    return sorted(
        x
        for x in dir(mod)
        if not x.startswith("__")
        or x in ("__all__", "__version__", "__path__", "__author__", "__package__")
    )

assert _pub_dir(_osx_support) == [
    "_COMPILER_CONFIG_VARS",
    "_INITPRE",
    "_SYSTEM_VERSION",
    "_SYSTEM_VERSION_TUPLE",
    "_UNIVERSAL_CONFIG_VARS",
    "__all__",
    "__package__",
    "_cache_default_sysroot",
    "_check_for_unavailable_sdk",
    "_default_sysroot",
    "_find_appropriate_compiler",
    "_find_build_tool",
    "_find_executable",
    "_get_system_version",
    "_get_system_version_tuple",
    "_override_all_archs",
    "_read_output",
    "_remove_original_values",
    "_remove_universal_flags",
    "_remove_unsupported_archs",
    "_save_modified_value",
    "_supports_arm64_builds",
    "_supports_universal_builds",
    "compiler_fixup",
    "customize_compiler",
    "customize_config_vars",
    "get_platform_osx",
    "os",
    "re",
    "sys",
]
assert _pub_dir(_aix_support) == [
    "__package__",
    "_aix_bgt",
    "_aix_bos_rte",
    "_aix_tag",
    "_aix_vrtl",
    "_read_cmd_output",
    "aix_buildtag",
    "aix_platform",
    "sys",
    "sysconfig",
]
assert _pub_dir(dylib) == ["DYLIB_RE", "__all__", "__package__", "dylib_info", "re"]
assert _pub_dir(framework) == [
    "STRICT_FRAMEWORK_RE",
    "__all__",
    "__package__",
    "framework_info",
    "re",
]
assert _pub_dir(ctypes_aix) == [
    "AIX_ABI",
    "DEVNULL",
    "PIPE",
    "Popen",
    "__author__",
    "__package__",
    "_last_version",
    "c_void_p",
    "environ",
    "executable",
    "find_library",
    "find_shared",
    "get_ld_header",
    "get_ld_header_info",
    "get_ld_headers",
    "get_legacy",
    "get_libpaths",
    "get_member",
    "get_one_match",
    "get_shared",
    "get_version",
    "maxsize",
    "path",
    "re",
    "sizeof",
]

print("metadata_ok", True)


# --- 2. ctypes.macholib.dylib -----------------------------------------------

assert isinstance(dylib.DYLIB_RE, re.Pattern)

assert dylib.dylib_info("completely/invalid") is None
assert dylib.dylib_info("completely/invalide_debug") is None
assert dylib.dylib_info("P/Foo.dylib") == {
    "location": "P",
    "name": "Foo.dylib",
    "shortname": "Foo",
    "version": None,
    "suffix": None,
}
assert dylib.dylib_info("P/Foo_debug.dylib") == {
    "location": "P",
    "name": "Foo_debug.dylib",
    "shortname": "Foo",
    "version": None,
    "suffix": "debug",
}
assert dylib.dylib_info("P/Foo.A.dylib") == {
    "location": "P",
    "name": "Foo.A.dylib",
    "shortname": "Foo",
    "version": "A",
    "suffix": None,
}
assert dylib.dylib_info("P/Foo_debug.A.dylib") == {
    "location": "P",
    "name": "Foo_debug.A.dylib",
    "shortname": "Foo_debug",
    "version": "A",
    "suffix": None,
}
assert dylib.dylib_info("P/Foo.A_debug.dylib") == {
    "location": "P",
    "name": "Foo.A_debug.dylib",
    "shortname": "Foo",
    "version": "A",
    "suffix": "debug",
}
assert dylib.dylib_info("libfoo.1.dylib") == {
    "location": "",
    "name": "libfoo.1.dylib",
    "shortname": "libfoo",
    "version": "1",
    "suffix": None,
}
assert dylib.dylib_info("/usr/lib/libSystem.B_profile.dylib") == {
    "location": "/usr/lib",
    "name": "libSystem.B_profile.dylib",
    "shortname": "libSystem",
    "version": "B",
    "suffix": "profile",
}
print("dylib_ok", True)


# --- 3. ctypes.macholib.framework -------------------------------------------

assert isinstance(framework.STRICT_FRAMEWORK_RE, re.Pattern)

assert framework.framework_info("completely/invalid") is None
assert framework.framework_info("completely/invalid/_debug") is None
assert framework.framework_info("P/F.framework") is None
assert framework.framework_info("P/F.framework/_debug") is None
assert framework.framework_info("P/F.framework/F") == {
    "location": "P",
    "name": "F.framework/F",
    "shortname": "F",
    "version": None,
    "suffix": None,
}
assert framework.framework_info("P/F.framework/F_debug") == {
    "location": "P",
    "name": "F.framework/F_debug",
    "shortname": "F",
    "version": None,
    "suffix": "debug",
}
assert framework.framework_info("P/F.framework/Versions") is None
assert framework.framework_info("P/F.framework/Versions/A") is None
assert framework.framework_info("P/F.framework/Versions/A/F") == {
    "location": "P",
    "name": "F.framework/Versions/A/F",
    "shortname": "F",
    "version": "A",
    "suffix": None,
}
assert framework.framework_info("P/F.framework/Versions/A/F_debug") == {
    "location": "P",
    "name": "F.framework/Versions/A/F_debug",
    "shortname": "F",
    "version": "A",
    "suffix": "debug",
}
assert framework.framework_info("Foo.framework/Versions/A/Foo") == {
    "location": "",
    "name": "Foo.framework/Versions/A/Foo",
    "shortname": "Foo",
    "version": "A",
    "suffix": None,
}
assert framework.framework_info("P/F.framework/G") is None
print("framework_ok", True)


# --- 4. ctypes.macholib.dyld ------------------------------------------------

assert len(dyld.DEFAULT_FRAMEWORK_FALLBACK) == 4
assert dyld.DEFAULT_FRAMEWORK_FALLBACK[1:] == [
    "/Library/Frameworks",
    "/Network/Library/Frameworks",
    "/System/Library/Frameworks",
]
assert len(dyld.DEFAULT_LIBRARY_FALLBACK) == 4
assert dyld.DEFAULT_LIBRARY_FALLBACK[1:] == [
    "/usr/local/lib",
    "/lib",
    "/usr/lib",
]

sample_env = {
    "DYLD_FRAMEWORK_PATH": "/fw1:/fw2",
    "DYLD_LIBRARY_PATH": "/lib1:/lib2",
    "DYLD_FALLBACK_FRAMEWORK_PATH": "/fbfw1",
    "DYLD_FALLBACK_LIBRARY_PATH": "/fblib1:/fblib2",
    "DYLD_IMAGE_SUFFIX": "_debug",
}
assert dyld.dyld_env(sample_env, "DYLD_LIBRARY_PATH") == ["/lib1", "/lib2"]
assert dyld.dyld_env(sample_env, "MISSING_VAR") == []
assert dyld.dyld_image_suffix(sample_env) == "_debug"
assert dyld.dyld_image_suffix({}) is None
assert dyld.dyld_framework_path(sample_env) == ["/fw1", "/fw2"]
assert dyld.dyld_library_path(sample_env) == ["/lib1", "/lib2"]
assert dyld.dyld_fallback_framework_path(sample_env) == ["/fbfw1"]
assert dyld.dyld_fallback_library_path(sample_env) == ["/fblib1", "/fblib2"]

# dyld_image_suffix_search: passthrough when unset, suffixed-first when set
raw_iter = iter(["/a/libx.dylib", "/a/Foo.framework/Foo"])
assert dyld.dyld_image_suffix_search(raw_iter, env={}) is raw_iter
assert list(
    dyld.dyld_image_suffix_search(
        ["/a/libx.dylib", "/a/Foo.framework/Foo"], env=sample_env
    )
) == [
    "/a/libx_debug.dylib",
    "/a/libx.dylib",
    "/a/Foo.framework/Foo_debug",
    "/a/Foo.framework/Foo",
]

# dyld_override_search
fw_override = list(
    dyld.dyld_override_search("Foo.framework/Versions/A/Foo", env=sample_env)
)
assert fw_override == [
    os.path.join("/fw1", "Foo.framework/Versions/A/Foo"),
    os.path.join("/fw2", "Foo.framework/Versions/A/Foo"),
    os.path.join("/lib1", "Foo"),
    os.path.join("/lib2", "Foo"),
]

lib_override = list(dyld.dyld_override_search("/opt/libbar.dylib", env=sample_env))
assert lib_override == [
    os.path.join("/lib1", "libbar.dylib"),
    os.path.join("/lib2", "libbar.dylib"),
]

# dyld_executable_path_search
assert list(
    dyld.dyld_executable_path_search("@executable_path/libz.dylib", "/app/bin")
) == [os.path.join("/app/bin", "libz.dylib")]
assert list(dyld.dyld_executable_path_search("@executable_path/libz.dylib")) == []
assert list(dyld.dyld_executable_path_search("/usr/lib/libz.dylib", "/app/bin")) == []

# dyld_default_search with explicit fallbacks
fw_default_fb = list(
    dyld.dyld_default_search("Foo.framework/Versions/A/Foo", env=sample_env)
)
assert fw_default_fb == [
    "Foo.framework/Versions/A/Foo",
    os.path.join("/fbfw1", "Foo.framework/Versions/A/Foo"),
    os.path.join("/fblib1", "Foo"),
    os.path.join("/fblib2", "Foo"),
]

# dyld_default_search with empty env uses defaults
lib_default_empty = list(dyld.dyld_default_search("libz.dylib", env={}))
assert lib_default_empty[0] == "libz.dylib"
assert lib_default_empty[1:] == [
    os.path.join(p, "libz.dylib") for p in dyld.DEFAULT_LIBRARY_FALLBACK
]

# dyld_find & framework_find against real temporary files
with tempfile.TemporaryDirectory() as tmpdir:
    lib_file = os.path.join(tmpdir, "libsample.dylib")
    lib_dbg_file = os.path.join(tmpdir, "libsample_debug.dylib")
    with open(lib_file, "wb") as f:
        f.write(b"")
    with open(lib_dbg_file, "wb") as f:
        f.write(b"")

    # Direct path lookup via dyld_default_search and @executable_path/
    assert dyld.dyld_find(lib_file, env={}) == lib_file
    assert (
        dyld.dyld_find(
            lib_file, env={"DYLD_IMAGE_SUFFIX": "_debug"}
        )
        == lib_dbg_file
    )

    found_exe = dyld.dyld_find(
        "@executable_path/libsample.dylib", executable_path=tmpdir, env={}
    )
    assert found_exe == lib_file

    # DYLD_LIBRARY_PATH & DYLD_IMAGE_SUFFIX lookup (colon-separated env var)
    orig_isfile = os.path.isfile
    try:
        virtual_plain = os.path.join("/vlib", "libsample.dylib")
        virtual_dbg = os.path.join("/vlib", "libsample_debug.dylib")
        os.path.isfile = lambda p: p in (virtual_plain, virtual_dbg)
        assert (
            dyld.dyld_find("libsample.dylib", env={"DYLD_LIBRARY_PATH": "/vlib"})
            == virtual_plain
        )
        assert (
            dyld.dyld_find(
                "libsample.dylib",
                env={"DYLD_LIBRARY_PATH": "/vlib", "DYLD_IMAGE_SUFFIX": "_debug"},
            )
            == virtual_dbg
        )
    finally:
        os.path.isfile = orig_isfile

    # framework_find loose forms
    fw_dir = os.path.join(tmpdir, "MyFw.framework")
    os.makedirs(fw_dir)
    fw_bin = os.path.join(fw_dir, "MyFw")
    with open(fw_bin, "wb") as f:
        f.write(b"")

    assert dyld.framework_find(fw_bin, env={}) == fw_bin
    assert dyld.framework_find(fw_dir, env={}) == fw_bin
    assert dyld.framework_find(os.path.join(tmpdir, "MyFw"), env={}) == fw_bin

    # Missing library raises ValueError with exact message
    try:
        dyld.dyld_find("nonexistent_xyz_3983.dylib", env={})
        assert False, "expected ValueError"
    except ValueError as exc:
        assert str(exc) == "dylib nonexistent_xyz_3983.dylib could not be found"

    # Missing framework raises first ValueError
    try:
        dyld.framework_find("NonExistentFw3983", env={})
        assert False, "expected ValueError"
    except ValueError as exc:
        assert str(exc) == "dylib NonExistentFw3983 could not be found"

    # Mock _dyld_shared_cache_contains_path
    orig_cache_fn = dyld._dyld_shared_cache_contains_path
    try:
        target = os.path.join("/usr/lib", "libSystem.B.dylib")
        dyld._dyld_shared_cache_contains_path = lambda p: p == target
        assert dyld.dyld_find("libSystem.B.dylib", env={}) == target
    finally:
        dyld._dyld_shared_cache_contains_path = orig_cache_fn

print("dyld_ok", True)


# --- 5. _aix_support --------------------------------------------------------

assert _aix_support._aix_vrtl("7.1.4.34") == [7, 1, 4]
assert _aix_support._aix_vrtl("powerpc-ibm-aix7.2.0.0") == [7, 2, 0]
assert _aix_support._aix_vrtl("6.1.7.0") == [6, 1, 7]

try:
    _aix_support._aix_vrtl("7.1")
    assert False, "expected ValueError"
except ValueError:
    pass

expected_bits = 32 if sys.maxsize == (2**31 - 1) else 64
assert _aix_support._aix_tag([7, 1, 4], 1806) == f"aix-7104-1806-{expected_bits}"
assert _aix_support._aix_tag([7, 2, 0], 0) == f"aix-7200-9988-{expected_bits}"
assert _aix_support._aix_tag([10, 3, 12], 42) == f"aix-a312-0042-{expected_bits}"

# Mock sysconfig.get_config_var for _aix_bgt & aix_buildtag
orig_get_cv = sysconfig.get_config_var
try:
    fake_cv = {
        "BUILD_GNU_TYPE": "powerpc-ibm-aix7.2.0.0",
        "AIX_BUILDDATE": "1938",
    }
    sysconfig.get_config_var = lambda k: fake_cv.get(k)
    assert _aix_support._aix_bgt() == [7, 2, 0]
    assert _aix_support.aix_buildtag() == f"aix-7200-1938-{expected_bits}"

    fake_cv["AIX_BUILDDATE"] = None
    try:
        _aix_support.aix_buildtag()
        assert False, "expected ValueError for None AIX_BUILDDATE"
    except ValueError as exc:
        assert "AIX_BUILDDATE is not defined or invalid: None" in str(exc)

    fake_cv["AIX_BUILDDATE"] = "notanint"
    try:
        _aix_support.aix_buildtag()
        assert False, "expected ValueError for invalid AIX_BUILDDATE"
    except ValueError as exc:
        assert "AIX_BUILDDATE is not defined or invalid: 'notanint'" in str(exc)

    fake_cv["BUILD_GNU_TYPE"] = None
    try:
        _aix_support._aix_bgt()
        assert False, "expected ValueError for missing BUILD_GNU_TYPE"
    except ValueError as exc:
        assert str(exc) == "BUILD_GNU_TYPE is not defined"
finally:
    sysconfig.get_config_var = orig_get_cv

# Mock _aix_bos_rte for aix_platform
orig_bos_rte = _aix_support._aix_bos_rte
try:
    _aix_support._aix_bos_rte = lambda: ("7.1.4.34", 1806)
    assert _aix_support.aix_platform() == f"aix-7104-1806-{expected_bits}"
finally:
    _aix_support._aix_bos_rte = orig_bos_rte

print("aix_support_ok", True)


# --- 6. ctypes._aix ---------------------------------------------------------

assert ctypes_aix._last_version(
    ["libfoo.so.1", "libfoo.so.10", "libfoo.so.2", "libfoo.so.10.1"], "."
) == "libfoo.so.10.1"
assert ctypes_aix._last_version(["libfoo.so.1", "libfoo.so"], ".") == "libfoo.so"
assert ctypes_aix._last_version(["a.1", "b.1"], ".") == "b.1"

# get_ld_header & get_ld_header_info with fake Popen-like object
class FakeProc:
    def __init__(self, text):
        self.stdout = io.StringIO(text)


dump_sample = """
/usr/lib/libc.a[shr_64.o]:

                        ***Loader Section***
                      Loader Header Information
VERSION#         #SYMtableENT     #RELOCent        LENidSTR
0x00000001       0x00000010       0x00000020       0x00000030

                        ***Import File Strings***
INDEX  PATH                          BASE                MEMBER
0      /usr/lib:/lib
1                                    libc.a              shr_64.o

/usr/lib/libc.a[shr.o]:
INDEX  PATH                          BASE                MEMBER
0      /opt/lib
"""
fp = FakeProc(dump_sample)
hdr1 = ctypes_aix.get_ld_header(fp)
assert hdr1 == "/usr/lib/libc.a[shr_64.o]:"
info1 = ctypes_aix.get_ld_header_info(fp)
assert len(info1) == 2
assert info1[0].startswith("0")
assert info1[1].startswith("1")

hdr2 = ctypes_aix.get_ld_header(fp)
assert hdr2 == "/usr/lib/libc.a[shr.o]:"
info2 = ctypes_aix.get_ld_header_info(fp)
assert len(info2) == 1
assert ctypes_aix.get_ld_header(fp) is None

# get_shared
shared = ctypes_aix.get_shared(
    [
        ("/usr/lib/libc.a[shr_64.o]:", []),
        ("/usr/lib/plain.o:", []),
        ("/usr/lib/libz.a[libz.so.1]:", []),
    ]
)
assert shared == ["[shr_64.o]", "[libz.so.1]"]

# get_one_match
assert ctypes_aix.get_one_match(r"libfoo\.so", ["[libfoo.so]", "[shr.o]"]) == "libfoo.so"
assert ctypes_aix.get_one_match(r"libfoo\.so", ["[libfoo.so]", "[libfoo.so]"]) is None
assert ctypes_aix.get_one_match(r"libfoo\.so", ["[shr.o]"]) is None

# get_legacy & get_member for 64-bit and 32-bit
orig_abi = ctypes_aix.AIX_ABI
try:
    ctypes_aix.AIX_ABI = 64
    assert ctypes_aix.get_legacy(["[shr.o]", "[shr_64.o]"]) == "shr_64.o"
    assert ctypes_aix.get_legacy(["[shr64.o]"]) == "shr64.o"
    assert ctypes_aix.get_legacy(["[shr4_64.o]"]) == "shr4_64.o"
    assert ctypes_aix.get_legacy(["[shr64.o]", "[shr_64.o]"]) is None
    assert ctypes_aix.get_legacy(["[shr.o]"]) is None

    assert ctypes_aix.get_member("foo", ["[libfoo.so]", "[libfoo.so.2]", "[shr_64.o]"]) == "libfoo.so"
    assert ctypes_aix.get_member("foo", ["[libfoo64.so]", "[libfoo.so.2]"]) == "libfoo64.so"
    assert ctypes_aix.get_member("foo", ["[libfoo.so.1]", "[libfoo.so.2.1]", "[shr_64.o]"]) == "libfoo.so.2.1"
    assert ctypes_aix.get_member("foo", ["[libfoo_64.so.1.2]", "[libfoo_64.so.1.10]"]) == "libfoo_64.so.1.10"
    assert ctypes_aix.get_member("foo", ["[shr_64.o]"]) == "shr_64.o"

    ctypes_aix.AIX_ABI = 32
    assert ctypes_aix.get_legacy(["[shr.o]", "[shr4.o]"]) == "shr.o"
    assert ctypes_aix.get_legacy(["[shr4.o]"]) == "shr4.o"
    assert ctypes_aix.get_legacy(["[shr_64.o]"]) is None
    assert ctypes_aix.get_member("foo", ["[libfoo64.so]", "[shr.o]"]) == "shr.o"
finally:
    ctypes_aix.AIX_ABI = orig_abi

# get_libpaths, find_shared, find_library with mocked get_ld_headers & temp dir
orig_get_ld_headers = ctypes_aix.get_ld_headers
orig_aix_environ = ctypes_aix.environ
orig_get_libpaths = ctypes_aix.get_libpaths
try:
    with tempfile.TemporaryDirectory() as tmpdir:
        ctypes_aix.environ = {"LD_LIBRARY_PATH": "/lib:/fake/dir"}
        ctypes_aix.get_ld_headers = lambda f: [
            ("/usr/bin/python:", ["0 /usr/lib:/opt/extra\n", "1 libc.a shr_64.o\n"])
        ]
        lp = ctypes_aix.get_libpaths()
        assert lp == ["/lib", "/fake/dir", "/usr/lib", "/opt/extra"]

        # Test LIBPATH fallback when LD_LIBRARY_PATH absent
        ctypes_aix.environ = {"LIBPATH": "/custom/lib"}
        assert ctypes_aix.get_libpaths()[:1] == ["/custom/lib"]

        # Test find_shared + find_library with archive (.a)
        arch_path = os.path.join(tmpdir, "libdemo.a")
        with open(arch_path, "wb") as f:
            f.write(b"")

        def fake_headers(file):
            if file == arch_path:
                return [(f"{arch_path}[libdemo.so.1]:", [])]
            return []

        ctypes_aix.get_ld_headers = fake_headers
        ctypes_aix.get_libpaths = lambda: ["/lib", tmpdir]
        assert ctypes_aix.find_shared(["/lib", tmpdir], "demo") == (
            "libdemo.a",
            "libdemo.so.1",
        )
        assert ctypes_aix.find_library("demo") == "libdemo.a(libdemo.so.1)"

        # Test .so fallback when no .a archive exists
        so_path = os.path.join(tmpdir, "libonlyso.so")
        with open(so_path, "wb") as f:
            f.write(b"")
        assert ctypes_aix.find_shared([tmpdir], "onlyso") == (None, None)
        assert ctypes_aix.find_library("onlyso") == "libonlyso.so"
        assert ctypes_aix.find_library("nonexistent_aix_3983") is None
finally:
    ctypes_aix.get_ld_headers = orig_get_ld_headers
    ctypes_aix.environ = orig_aix_environ
    ctypes_aix.get_libpaths = orig_get_libpaths

print("ctypes_aix_ok", True)


# --- 7. _osx_support --------------------------------------------------------

assert _osx_support._INITPRE == "_OSX_SUPPORT_INITIAL_"
assert "CFLAGS" in _osx_support._UNIVERSAL_CONFIG_VARS
assert "CC" in _osx_support._COMPILER_CONFIG_VARS
assert _osx_support._COMPILER_CONFIG_VARS == ("BLDSHARED", "LDSHARED", "CC", "CXX")

# _save_modified_value & _remove_original_values
cv = {"CFLAGS": "-O2 -arch x86_64"}
_osx_support._save_modified_value(cv, "CFLAGS", "-O2")
assert cv["CFLAGS"] == "-O2"
assert cv["_OSX_SUPPORT_INITIAL_CFLAGS"] == "-O2 -arch x86_64"
# Second modification does not overwrite initial saved value
_osx_support._save_modified_value(cv, "CFLAGS", "-O3")
assert cv["CFLAGS"] == "-O3"
assert cv["_OSX_SUPPORT_INITIAL_CFLAGS"] == "-O2 -arch x86_64"
# Saving unchanged value on unseen key does not create _OSX_SUPPORT_INITIAL_
_osx_support._save_modified_value(cv, "NEWVAR", "")
assert "_OSX_SUPPORT_INITIAL_NEWVAR" not in cv
_osx_support._remove_original_values(cv)
assert "_OSX_SUPPORT_INITIAL_CFLAGS" not in cv
assert cv["CFLAGS"] == "-O3"

# _find_executable
with tempfile.TemporaryDirectory() as tmpdir:
    exe_name = "mytool3983.exe" if sys.platform == "win32" else "mytool3983"
    exe_path = os.path.join(tmpdir, exe_name)
    with open(exe_path, "wb") as f:
        f.write(b"")
    assert _osx_support._find_executable("mytool3983", path=tmpdir) == exe_path
    assert _osx_support._find_executable("missing_tool_3983", path=tmpdir) is None

# Version helpers + universal/arm64 support checks
orig_sysver = _osx_support._SYSTEM_VERSION
orig_sysver_tup = _osx_support._SYSTEM_VERSION_TUPLE
orig_sysroot = _osx_support._cache_default_sysroot
orig_read_out = _osx_support._read_output
orig_find_exe = _osx_support._find_executable
try:
    _osx_support._SYSTEM_VERSION = ""
    _osx_support._SYSTEM_VERSION_TUPLE = None
    assert _osx_support._get_system_version() == ""
    assert _osx_support._get_system_version_tuple() is None
    assert _osx_support._supports_universal_builds() is False
    assert _osx_support._supports_arm64_builds() is False

    _osx_support._SYSTEM_VERSION = "10.3"
    _osx_support._SYSTEM_VERSION_TUPLE = None
    assert _osx_support._get_system_version_tuple() == (10, 3)
    assert _osx_support._supports_universal_builds() is False
    assert _osx_support._supports_arm64_builds() is False

    _osx_support._SYSTEM_VERSION = "10.15"
    _osx_support._SYSTEM_VERSION_TUPLE = None
    assert _osx_support._get_system_version_tuple() == (10, 15)
    assert _osx_support._supports_universal_builds() is True
    assert _osx_support._supports_arm64_builds() is False

    _osx_support._SYSTEM_VERSION = "14.2"
    _osx_support._SYSTEM_VERSION_TUPLE = None
    assert _osx_support._get_system_version_tuple() == (14, 2)
    assert _osx_support._supports_universal_builds() is True
    assert _osx_support._supports_arm64_builds() is True

    _osx_support._SYSTEM_VERSION = "bad.ver"
    _osx_support._SYSTEM_VERSION_TUPLE = None
    assert _osx_support._get_system_version_tuple() == ()
    assert _osx_support._supports_universal_builds() is False

    # _default_sysroot
    _osx_support._cache_default_sysroot = None
    _osx_support._read_output = lambda cmd, capture_stderr=False: (
        "#include <...> search starts here:\n"
        " /Library/Developer/CommandLineTools/SDKs/MacOSX14.sdk/usr/include\n"
        "End of search list.\n"
    )
    assert (
        _osx_support._default_sysroot("clang")
        == "/Library/Developer/CommandLineTools/SDKs/MacOSX14.sdk"
    )
    # Cached result returned on second call
    _osx_support._read_output = lambda cmd, capture_stderr=False: ""
    assert (
        _osx_support._default_sysroot("clang")
        == "/Library/Developer/CommandLineTools/SDKs/MacOSX14.sdk"
    )

    # _find_build_tool
    _osx_support._find_executable = lambda tool, path=None: None
    _osx_support._read_output = lambda cmd, capture_stderr=False: "/usr/bin/clang"
    assert _osx_support._find_build_tool("clang") == "/usr/bin/clang"
    _osx_support._read_output = lambda cmd, capture_stderr=False: None
    assert _osx_support._find_build_tool("missing") == ""

    # _remove_universal_flags, _override_all_archs, _check_for_unavailable_sdk
    saved_env = {k: os.environ.get(k) for k in ("CFLAGS", "LDFLAGS", "ARCHFLAGS", "CC")}
    try:
        for k in saved_env:
            if k in os.environ:
                del os.environ[k]

        cfg = {
            "CFLAGS": "-arch x86_64 -arch arm64 -isysroot /nonexistent/sdk/3983 -O2",
            "LDFLAGS": "-arch x86_64 -L/usr/lib",
        }
        _osx_support._remove_universal_flags(cfg)
        assert "-arch" not in cfg["CFLAGS"]
        assert "-isysroot" not in cfg["CFLAGS"]
        assert "-O2" in cfg["CFLAGS"]
        assert "_OSX_SUPPORT_INITIAL_CFLAGS" in cfg

        cfg2 = {"CFLAGS": "-arch x86_64 -O2", "LDFLAGS": "-L/usr/lib"}
        os.environ["ARCHFLAGS"] = "-arch arm64"
        _osx_support._override_all_archs(cfg2)
        assert "-arch arm64" in cfg2["CFLAGS"]
        assert "x86_64" not in cfg2["CFLAGS"]
        assert cfg2["LDFLAGS"] == "-L/usr/lib"
        del os.environ["ARCHFLAGS"]

        cfg3 = {"CFLAGS": "-isysroot /nonexistent/sdk/path/3983 -O2"}
        _osx_support._check_for_unavailable_sdk(cfg3)
        assert "-isysroot" not in cfg3["CFLAGS"]
        assert "-O2" in cfg3["CFLAGS"]

        # _find_appropriate_compiler: CC env override skips search
        os.environ["CC"] = "custom-cc"
        cfg4 = {"CC": "nonexistent-cc"}
        assert _osx_support._find_appropriate_compiler(cfg4) is cfg4
        del os.environ["CC"]

        # _find_appropriate_compiler: missing compiler raises SystemError
        _osx_support._find_executable = lambda tool, path=None: None
        _osx_support._read_output = lambda cmd, capture_stderr=False: None
        try:
            _osx_support._find_appropriate_compiler({"CC": "nonexistent-cc"})
            assert False, "expected SystemError"
        except SystemError as exc:
            assert "Cannot locate working compiler" in str(exc)

        # _find_appropriate_compiler: replaces with clang
        _osx_support._find_executable = lambda tool, path=None: (
            "/usr/bin/clang" if tool == "clang" else None
        )
        cfg5 = {"CC": "oldcc -O2", "CXX": "oldcxx -O2", "LDSHARED": "oldcc -bundle"}
        _osx_support._find_appropriate_compiler(cfg5)
        assert cfg5["CC"] == "/usr/bin/clang -O2"
        assert cfg5["CXX"] == "/usr/bin/clang++ -O2"
        assert cfg5["LDSHARED"] == "/usr/bin/clang -bundle"

        # compiler_fixup
        _osx_support._SYSTEM_VERSION = "10.15"
        _osx_support._SYSTEM_VERSION_TUPLE = (10, 15)
        fixed = _osx_support.compiler_fixup(
            ["clang", "-arch", "x86_64", "-arch", "arm64", "-O2"], []
        )
        assert fixed == ["clang", "-arch", "x86_64", "-O2"]

        _osx_support._SYSTEM_VERSION = "14.0"
        _osx_support._SYSTEM_VERSION_TUPLE = (14, 0)
        fixed2 = _osx_support.compiler_fixup(
            ["clang", "-arch", "x86_64", "-arch", "arm64", "-O2"], []
        )
        assert fixed2 == ["clang", "-arch", "x86_64", "-arch", "arm64", "-O2"]

        captured_err = io.StringIO()
        orig_stderr = sys.stderr
        try:
            sys.stderr = captured_err
            fixed3 = _osx_support.compiler_fixup(
                ["clang", "-arch", "x86_64", "-isysroot", "/tmp", "-O2"],
                ["-arch", "arm64", "-isysroot/nonexistent_sdk_3983"],
            )
        finally:
            sys.stderr = orig_stderr
        assert fixed3 == ["clang", "-O2"]
        assert "Compiling with an SDK that doesn't seem to exist: /nonexistent_sdk_3983" in captured_err.getvalue()
        assert "Please check your Xcode installation" in captured_err.getvalue()

        # customize_config_vars
        _osx_support._SYSTEM_VERSION = "10.3"
        _osx_support._SYSTEM_VERSION_TUPLE = (10, 3)
        cfg6 = {"CFLAGS": "-arch x86_64 -O2"}
        _osx_support.customize_config_vars(cfg6)
        assert "-arch" not in cfg6["CFLAGS"]

        # get_platform_osx
        _osx_support._SYSTEM_VERSION = "14.2"
        _osx_support._SYSTEM_VERSION_TUPLE = (14, 2)
        assert _osx_support.get_platform_osx(
            {"MACOSX_DEPLOYMENT_TARGET": "14", "CFLAGS": "-arch arm64 -arch x86_64"},
            "darwin",
            "23.0",
            "arm64",
        ) == ("macosx", "14.0", "universal2")

        assert _osx_support.get_platform_osx(
            {"MACOSX_DEPLOYMENT_TARGET": "10.9", "CFLAGS": "-arch i386 -arch x86_64"},
            "darwin",
            "13.0",
            "i386",
        ) == ("macosx", "10.9", "intel")

        assert _osx_support.get_platform_osx(
            {"MACOSX_DEPLOYMENT_TARGET": "10.6", "CFLAGS": "-arch i386 -arch ppc"},
            "darwin",
            "10.0",
            "i386",
        ) == ("macosx", "10.6", "fat")

        assert _osx_support.get_platform_osx(
            {"MACOSX_DEPLOYMENT_TARGET": "10.6", "CFLAGS": "-arch i386 -arch ppc -arch x86_64"},
            "darwin",
            "10.0",
            "i386",
        ) == ("macosx", "10.6", "fat3")

        assert _osx_support.get_platform_osx(
            {"MACOSX_DEPLOYMENT_TARGET": "10.6", "CFLAGS": "-arch ppc64 -arch x86_64"},
            "darwin",
            "10.0",
            "x86_64",
        ) == ("macosx", "10.6", "fat64")

        assert _osx_support.get_platform_osx(
            {
                "MACOSX_DEPLOYMENT_TARGET": "10.6",
                "CFLAGS": "-arch i386 -arch ppc -arch ppc64 -arch x86_64",
            },
            "darwin",
            "10.0",
            "x86_64",
        ) == ("macosx", "10.6", "universal")

        assert _osx_support.get_platform_osx(
            {
                "MACOSX_DEPLOYMENT_TARGET": "12.0",
                "CFLAGS": "-O2",
                "_OSX_SUPPORT_INITIAL_CFLAGS": "-arch arm64",
            },
            "darwin",
            "21.0",
            "x86_64",
        ) == ("macosx", "12.0", "arm64")

        expected_i386 = "x86_64" if sys.maxsize >= 2**32 else "i386"
        assert _osx_support.get_platform_osx(
            {"MACOSX_DEPLOYMENT_TARGET": "10.15", "CFLAGS": "-O2"},
            "darwin",
            "19.0",
            "i386",
        ) == ("macosx", "10.15", expected_i386)

        expected_ppc = "ppc64" if sys.maxsize >= 2**32 else "ppc"
        assert _osx_support.get_platform_osx(
            {"MACOSX_DEPLOYMENT_TARGET": "10.5", "CFLAGS": "-O2"},
            "darwin",
            "9.0",
            "PowerPC",
        ) == ("macosx", "10.5", expected_ppc)

        try:
            _osx_support.get_platform_osx(
                {"MACOSX_DEPLOYMENT_TARGET": "14.0", "CFLAGS": "-arch arm64 -arch ppc"},
                "darwin",
                "23.0",
                "arm64",
            )
            assert False, "expected ValueError for unknown archs"
        except ValueError as exc:
            assert "Don't know machine value for archs=('arm64', 'ppc')" in str(exc)
    finally:
        for k, v in saved_env.items():
            if v is None:
                if k in os.environ:
                    del os.environ[k]
            else:
                os.environ[k] = v
finally:
    _osx_support._SYSTEM_VERSION = orig_sysver
    _osx_support._SYSTEM_VERSION_TUPLE = orig_sysver_tup
    _osx_support._cache_default_sysroot = orig_sysroot
    _osx_support._read_output = orig_read_out
    _osx_support._find_executable = orig_find_exe

print("osx_support_ok", True)
print("ALL_3983_OK")
