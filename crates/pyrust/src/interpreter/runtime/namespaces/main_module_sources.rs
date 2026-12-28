// Dispatchers for `pyrust -m <stdlib module>` (issue #3817).
//
// Every natively ported stdlib module that ships a command line implements it
// in Rust (`main()` of the module body); the entry here is only the
// `if __name__ == "__main__":` line of the CPython module that calls it.
// `http.server` and `code` have no `main()` in CPython (their block is bare
// module code), so theirs go through the private native `_pyrust_cli` module,
// which keeps `code` and `http.server` namespaces identical to CPython's.

/// `import <module>` the way `runpy` does for `-m`: a module's import-time
/// `DeprecationWarning` is attributed to `runpy` there, which the default
/// filters hide, whereas here the importer is `__main__`.
macro_rules! quiet_import {
    ($module:literal, $rest:literal) => {
        concat!(
            "import warnings\nwith warnings.catch_warnings():\n    \
             warnings.simplefilter(\"ignore\", DeprecationWarning)\n    import ",
            $module,
            "\n",
            $rest
        )
    };
}

/// The `__main__` source and `sys.argv[0]` to run `-m <module_name>` with, for
/// a natively ported stdlib module that has a command line.
///
/// `sys.argv[0]` is CPython's file name for the module (`<module>.py`,
/// `__main__.py` for the `zipfile` package), so `argparse`'s default `prog`
/// (the basename of `sys.argv[0]`) reads like CPython's.
fn stdlib_cli_main(module_name: &str) -> Option<(String, &'static str)> {
    let (argv0, source) = match module_name {
        "calendar" => (
            "calendar.py",
            "import sys, calendar\ncalendar.main(sys.argv)\n",
        ),
        "gzip" => ("gzip.py", "import gzip\ngzip.main()\n"),
        "base64" => ("base64.py", "import base64\nbase64.main()\n"),
        "zipfile" | "zipfile.__main__" => ("__main__.py", "import zipfile\nzipfile.main()\n"),
        "tarfile" => ("tarfile.py", "import tarfile\ntarfile.main()\n"),
        "ast" => ("ast.py", "import ast\nast.main()\n"),
        "compileall" => (
            "compileall.py",
            "import sys, compileall\nsys.exit(int(not compileall.main()))\n",
        ),
        "py_compile" => ("py_compile.py", "import py_compile\npy_compile.main()\n"),
        "doctest" => (
            "doctest.py",
            "import sys, doctest\nsys.exit(doctest._test())\n",
        ),
        "http.server" => (
            "server.py",
            "import _pyrust_cli\n_pyrust_cli.http_server()\n",
        ),
        "quopri" => ("quopri.py", "import quopri\nquopri.main()\n"),
        "code" => ("code.py", "import _pyrust_cli\n_pyrust_cli.code()\n"),
        "tabnanny" => ("tabnanny.py", "import tabnanny\ntabnanny.main()\n"),
        "filecmp" => ("filecmp.py", "import filecmp\nfilecmp.demo()\n"),
        "zipapp" => ("zipapp.py", "import zipapp\nzipapp.main()\n"),
        "cProfile" => ("cProfile.py", "import cProfile\ncProfile.main()\n"),
        "profile" => ("profile.py", "import profile\nprofile.main()\n"),
        "trace" => ("trace.py", "import trace\ntrace.main()\n"),
        "pdb" => ("pdb.py", "import pdb\npdb.main()\n"),
        "uuid" => ("uuid.py", "import uuid\nuuid.main()\n"),
        "tokenize" => ("tokenize.py", "import tokenize\ntokenize.main()\n"),
        "inspect" => ("inspect.py", "import inspect\ninspect._main()\n"),
        "sysconfig" => ("sysconfig.py", "import sysconfig\nsysconfig._main()\n"),
        "platform" => (
            "platform.py",
            "import _pyrust_cli\n_pyrust_cli.platform()\n",
        ),
        "mimetypes" => ("mimetypes.py", "import mimetypes\nmimetypes._main()\n"),
        "symtable" => (
            "symtable.py",
            "import _pyrust_cli\n_pyrust_cli.symtable()\n",
        ),
        "pyclbr" => ("pyclbr.py", "import pyclbr\npyclbr._main()\n"),
        "modulefinder" => (
            "modulefinder.py",
            "import _pyrust_cli\n_pyrust_cli.modulefinder()\n",
        ),
        "pickletools" => (
            "pickletools.py",
            "import _pyrust_cli\n_pyrust_cli.pickletools()\n",
        ),
        // The module-level `__main__` blocks of these are plain calls into
        // names the native modules bind like CPython's.
        "difflib" => ("difflib.py", "import difflib\ndifflib._test()\n"),
        "random" => ("random.py", "import random\nrandom._test()\n"),
        "pickle" => ("pickle.py", "import _pyrust_cli\n_pyrust_cli.pickle()\n"),
        "pstats" => ("pstats.py", "import _pyrust_cli\n_pyrust_cli.pstats()\n"),
        "uu" => ("uu.py", quiet_import!("uu", "uu.test()\n")),
        "imghdr" => ("imghdr.py", quiet_import!("imghdr", "imghdr.test()\n")),
        "sndhdr" => ("sndhdr.py", quiet_import!("sndhdr", "sndhdr.test()\n")),
        "mailcap" => ("mailcap.py", quiet_import!("mailcap", "mailcap.test()\n")),
        "runpy" => (
            "runpy.py",
            "import sys, runpy\nif len(sys.argv) < 2:\n    print(\"No module specified for execution\", file=sys.stderr)\nelse:\n    del sys.argv[0]\n    runpy._run_module_as_main(sys.argv[0])\n",
        ),
        "textwrap" => (
            "textwrap.py",
            "import textwrap\nprint(textwrap.dedent(\"Hello there.\\n  This is indented.\"))\n",
        ),
        "getopt" => (
            "getopt.py",
            "import sys, getopt\nprint(getopt.getopt(sys.argv[1:], \"a:b\", [\"alpha=\", \"beta\"]))\n",
        ),
        "http.cookies" => ("cookies.py", "import http.cookies\n"),
        "encodings.rot_13" => (
            "rot_13.py",
            "import sys, encodings.rot_13\nencodings.rot_13.rot13(sys.stdin, sys.stdout)\n",
        ),
        "this" => ("this.py", "import _pyrust_cli\n_pyrust_cli.this()\n"),
        "string" => ("string.py", "import string\n"),
        "heapq" => ("heapq.py", "import _pyrust_cli\n_pyrust_cli.heapq()\n"),
        "shlex" => ("shlex.py", "import _pyrust_cli\n_pyrust_cli.shlex()\n"),
        "cgi" => ("cgi.py", "import _pyrust_cli\n_pyrust_cli.cgi()\n"),
        "webbrowser" => ("webbrowser.py", "import webbrowser\nwebbrowser.main()\n"),
        "wsgiref.simple_server" => (
            "simple_server.py",
            "import _pyrust_cli\n_pyrust_cli.wsgiref_simple_server()\n",
        ),
        "sqlite3" | "sqlite3.__main__" => (
            "__main__.py",
            "import sys, sqlite3.__main__\nsqlite3.__main__.main(sys.argv[1:])\n",
        ),
        "asyncio" | "asyncio.__main__" => {
            ("__main__.py", "import _pyrust_cli\n_pyrust_cli.asyncio()\n")
        }
        // `unittest/__main__.py` names its prog `<python> -m unittest` and
        // hides the frames of `__main__` from failure tracebacks.
        "unittest" | "unittest.__main__" => {
            let exe = std::env::current_exe()
                .ok()
                .and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "pyrust".to_string());
            return Some((
                format!("{exe} -m unittest"),
                "__unittest = True\nimport unittest\nunittest.main(module=None)\n",
            ));
        }
        _ => return None,
    };
    Some((argv0.to_string(), source))
}
