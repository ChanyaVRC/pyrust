// Drivers for `pyrust -m <stdlib module>` (issue #3817).
//
// Each driver mirrors the `if __name__ == "__main__":` block of the matching
// CPython 3.12.3 module (or, for `unittest`, its `__main__.py`). Modules whose
// native `main()` already implements the whole command line are called
// directly; for the few whose native `main()` is a minimal stand-in
// (`ast`, `compileall`, `py_compile`, `tabnanny`, `zipapp`) the driver carries
// CPython's own `main()` body and calls the native module APIs it relies on.
//
// `sys.argv[0]` is rewritten to `<module>.py` first so `argparse`'s default
// `prog` (the basename of `sys.argv[0]`) reads like CPython's
// `.../Lib/<module>.py`.

macro_rules! cli_main {
    ($argv0:literal, $body:literal) => {
        concat!("import sys\nsys.argv[0] = '", $argv0, "'\n", $body)
    };
}

/// `python -m http.server`: CPython 3.12.3's `http/server.py` main block.
const HTTP_SERVER_MAIN_SOURCE: &str = cli_main!(
    "server.py",
    r#"import argparse
import contextlib
import os
import socket
from http.server import (
    CGIHTTPRequestHandler,
    SimpleHTTPRequestHandler,
    ThreadingHTTPServer,
    test,
)

parser = argparse.ArgumentParser()
parser.add_argument('--cgi', action='store_true',
                    help='run as CGI server')
parser.add_argument('-b', '--bind', metavar='ADDRESS',
                    help='bind to this address '
                         '(default: all interfaces)')
parser.add_argument('-d', '--directory', default=os.getcwd(),
                    help='serve this directory '
                         '(default: current directory)')
parser.add_argument('-p', '--protocol', metavar='VERSION',
                    default='HTTP/1.0',
                    help='conform to this HTTP version '
                         '(default: %(default)s)')
parser.add_argument('port', default=8000, type=int, nargs='?',
                    help='bind to this port '
                         '(default: %(default)s)')
args = parser.parse_args()
if args.cgi:
    handler_class = CGIHTTPRequestHandler
else:
    handler_class = SimpleHTTPRequestHandler


class DualStackServer(ThreadingHTTPServer):

    def server_bind(self):
        with contextlib.suppress(Exception):
            self.socket.setsockopt(
                socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0)
        return super().server_bind()

    def finish_request(self, request, client_address):
        self.RequestHandlerClass(request, client_address, self,
                                 directory=args.directory)


test(
    HandlerClass=handler_class,
    ServerClass=DualStackServer,
    port=args.port,
    bind=args.bind,
    protocol=args.protocol,
)
"#
);

/// `python -m code`: CPython 3.12.3's `code.py` main block.
const CODE_MAIN_SOURCE: &str = cli_main!(
    "code.py",
    r#"import argparse
from code import interact

parser = argparse.ArgumentParser()
parser.add_argument('-q', action='store_true',
                    help="don't print version and copyright messages")
args = parser.parse_args()
if args.q or sys.flags.quiet:
    banner = ''
else:
    banner = None
interact(banner)
"#
);

/// `python -m ast`: CPython 3.12.3's `ast.main()`.
const AST_MAIN_SOURCE: &str = cli_main!(
    "ast.py",
    r#"import argparse
from ast import dump, parse


def main():
    parser = argparse.ArgumentParser(prog='python -m ast')
    parser.add_argument('infile', type=argparse.FileType(mode='rb'), nargs='?',
                        default='-',
                        help='the file to parse; defaults to stdin')
    parser.add_argument('-m', '--mode', default='exec',
                        choices=('exec', 'single', 'eval', 'func_type'),
                        help='specify what kind of code must be parsed')
    parser.add_argument('--no-type-comments', default=True, action='store_false',
                        help="don't add information about type comments")
    parser.add_argument('-a', '--include-attributes', action='store_true',
                        help='include attributes such as line numbers and '
                             'column offsets')
    parser.add_argument('-i', '--indent', type=int, default=3,
                        help='indentation of nodes (number of spaces)')
    args = parser.parse_args()

    with args.infile as infile:
        source = infile.read()
    tree = parse(source, args.infile.name, args.mode, type_comments=args.no_type_comments)
    print(dump(tree, include_attributes=args.include_attributes, indent=args.indent))


main()
"#
);

/// `python -m compileall`: CPython 3.12.3's `compileall.main()`.
const COMPILEALL_MAIN_SOURCE: &str = cli_main!(
    "compileall.py",
    r#"import os
import py_compile
from compileall import compile_dir, compile_file, compile_path


def main():
    """Script main program."""
    import argparse

    parser = argparse.ArgumentParser(
        description='Utilities to support installing Python libraries.')
    parser.add_argument('-l', action='store_const', const=0,
                        default=None, dest='maxlevels',
                        help="don't recurse into subdirectories")
    parser.add_argument('-r', type=int, dest='recursion',
                        help=('control the maximum recursion level. '
                              'if `-l` and `-r` options are specified, '
                              'then `-r` takes precedence.'))
    parser.add_argument('-f', action='store_true', dest='force',
                        help='force rebuild even if timestamps are up to date')
    parser.add_argument('-q', action='count', dest='quiet', default=0,
                        help='output only error messages; -qq will suppress '
                             'the error messages as well.')
    parser.add_argument('-b', action='store_true', dest='legacy',
                        help='use legacy (pre-PEP3147) compiled file locations')
    parser.add_argument('-d', metavar='DESTDIR',  dest='ddir', default=None,
                        help=('directory to prepend to file paths for use in '
                              'compile-time tracebacks and in runtime '
                              'tracebacks in cases where the source file is '
                              'unavailable'))
    parser.add_argument('-s', metavar='STRIPDIR',  dest='stripdir',
                        default=None,
                        help=('part of path to left-strip from path '
                              'to source file - for example buildroot. '
                              '`-d` and `-s` options cannot be '
                              'specified together.'))
    parser.add_argument('-p', metavar='PREPENDDIR',  dest='prependdir',
                        default=None,
                        help=('path to add as prefix to path '
                              'to source file - for example / to make '
                              'it absolute when some part is removed '
                              'by `-s` option. '
                              '`-d` and `-p` options cannot be '
                              'specified together.'))
    parser.add_argument('-x', metavar='REGEXP', dest='rx', default=None,
                        help=('skip files matching the regular expression; '
                              'the regexp is searched for in the full path '
                              'of each file considered for compilation'))
    parser.add_argument('-i', metavar='FILE', dest='flist',
                        help=('add all the files and directories listed in '
                              'FILE to the list considered for compilation; '
                              'if "-", names are read from stdin'))
    parser.add_argument('compile_dest', metavar='FILE|DIR', nargs='*',
                        help=('zero or more file and directory names '
                              'to compile; if no arguments given, defaults '
                              'to the equivalent of -l sys.path'))
    parser.add_argument('-j', '--workers', default=1,
                        type=int, help='Run compileall concurrently')
    invalidation_modes = [mode.name.lower().replace('_', '-')
                          for mode in py_compile.PycInvalidationMode]
    parser.add_argument('--invalidation-mode',
                        choices=sorted(invalidation_modes),
                        help=('set .pyc invalidation mode; defaults to '
                              '"checked-hash" if the SOURCE_DATE_EPOCH '
                              'environment variable is set, and '
                              '"timestamp" otherwise.'))
    parser.add_argument('-o', action='append', type=int, dest='opt_levels',
                        help=('Optimization levels to run compilation with. '
                              'Default is -1 which uses the optimization level '
                              'of the Python interpreter itself (see -O).'))
    parser.add_argument('-e', metavar='DIR', dest='limit_sl_dest',
                        help='Ignore symlinks pointing outsite of the DIR')
    parser.add_argument('--hardlink-dupes', action='store_true',
                        dest='hardlink_dupes',
                        help='Hardlink duplicated pyc files')

    args = parser.parse_args()
    compile_dests = args.compile_dest

    if args.rx:
        import re
        args.rx = re.compile(args.rx)

    if args.limit_sl_dest == "":
        args.limit_sl_dest = None

    if args.recursion is not None:
        maxlevels = args.recursion
    else:
        maxlevels = args.maxlevels

    if args.opt_levels is None:
        args.opt_levels = [-1]

    if len(args.opt_levels) == 1 and args.hardlink_dupes:
        parser.error(("Hardlinking of duplicated bytecode makes sense "
                      "only for more than one optimization level."))

    if args.ddir is not None and (
        args.stripdir is not None or args.prependdir is not None
    ):
        parser.error("-d cannot be used in combination with -s or -p")

    # if flist is provided then load it
    if args.flist:
        try:
            with (sys.stdin if args.flist=='-' else
                    open(args.flist, encoding="utf-8")) as f:
                for line in f:
                    compile_dests.append(line.strip())
        except OSError:
            if args.quiet < 2:
                print("Error reading file list {}".format(args.flist))
            return False

    if args.invalidation_mode:
        ivl_mode = args.invalidation_mode.replace('-', '_').upper()
        invalidation_mode = py_compile.PycInvalidationMode[ivl_mode]
    else:
        invalidation_mode = None

    success = True
    try:
        if compile_dests:
            for dest in compile_dests:
                if os.path.isfile(dest):
                    if not compile_file(dest, args.ddir, args.force, args.rx,
                                        args.quiet, args.legacy,
                                        invalidation_mode=invalidation_mode,
                                        stripdir=args.stripdir,
                                        prependdir=args.prependdir,
                                        optimize=args.opt_levels,
                                        limit_sl_dest=args.limit_sl_dest,
                                        hardlink_dupes=args.hardlink_dupes):
                        success = False
                else:
                    if not compile_dir(dest, maxlevels, args.ddir,
                                       args.force, args.rx, args.quiet,
                                       args.legacy, workers=args.workers,
                                       invalidation_mode=invalidation_mode,
                                       stripdir=args.stripdir,
                                       prependdir=args.prependdir,
                                       optimize=args.opt_levels,
                                       limit_sl_dest=args.limit_sl_dest,
                                       hardlink_dupes=args.hardlink_dupes):
                        success = False
            return success
        else:
            return compile_path(legacy=args.legacy, force=args.force,
                                quiet=args.quiet,
                                invalidation_mode=invalidation_mode)
    except KeyboardInterrupt:
        if args.quiet < 2:
            print("\n[interrupted]")
        return False
    return True


exit_status = int(not main())
sys.exit(exit_status)
"#
);

/// `python -m py_compile`: CPython 3.12.3's `py_compile.main()`.
const PY_COMPILE_MAIN_SOURCE: &str = cli_main!(
    "py_compile.py",
    r#"from py_compile import PyCompileError, compile


def main():
    import argparse

    description = 'A simple command-line interface for py_compile module.'
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument(
        '-q', '--quiet',
        action='store_true',
        help='Suppress error output',
    )
    parser.add_argument(
        'filenames',
        nargs='+',
        help='Files to compile',
    )
    args = parser.parse_args()
    if args.filenames == ['-']:
        filenames = [filename.rstrip('\n') for filename in sys.stdin.readlines()]
    else:
        filenames = args.filenames
    for filename in filenames:
        try:
            compile(filename, doraise=True)
        except PyCompileError as error:
            if args.quiet:
                parser.exit(1)
            else:
                parser.exit(1, error.msg)
        except OSError as error:
            if args.quiet:
                parser.exit(1)
            else:
                parser.exit(1, str(error))


main()
"#
);

/// `python -m tabnanny`: CPython 3.12.3's `tabnanny.main()`.
const TABNANNY_MAIN_SOURCE: &str = cli_main!(
    "tabnanny.py",
    r#"import tabnanny
from tabnanny import check, errprint


def main():
    import getopt

    try:
        opts, args = getopt.getopt(sys.argv[1:], "qv")
    except getopt.error as msg:
        errprint(msg)
    for o, a in opts:
        if o == '-q':
            tabnanny.filename_only = tabnanny.filename_only + 1
        if o == '-v':
            tabnanny.verbose = tabnanny.verbose + 1
    if not args:
        errprint("Usage:", sys.argv[0], "[-v] file_or_directory ...")
    for arg in args:
        check(arg)


main()
"#
);

/// `python -m zipapp`: CPython 3.12.3's `zipapp.main()`.
const ZIPAPP_MAIN_SOURCE: &str = cli_main!(
    "zipapp.py",
    r#"import os
from zipapp import create_archive, get_interpreter


def main(args=None):
    import argparse

    parser = argparse.ArgumentParser()
    parser.add_argument('--output', '-o', default=None,
            help="The name of the output archive. "
                 "Required if SOURCE is an archive.")
    parser.add_argument('--python', '-p', default=None,
            help="The name of the Python interpreter to use "
                 "(default: no shebang line).")
    parser.add_argument('--main', '-m', default=None,
            help="The main function of the application "
                 "(default: use an existing __main__.py).")
    parser.add_argument('--compress', '-c', action='store_true',
            help="Compress files with the deflate method. "
                 "Files are stored uncompressed by default.")
    parser.add_argument('--info', default=False, action='store_true',
            help="Display the interpreter from the archive.")
    parser.add_argument('source',
            help="Source directory (or existing archive).")

    args = parser.parse_args(args)

    # Handle `python -m zipapp archive.pyz --info`.
    if args.info:
        if not os.path.isfile(args.source):
            raise SystemExit("Can only get info for an archive file")
        interpreter = get_interpreter(args.source)
        print("Interpreter: {}".format(interpreter or "<none>"))
        sys.exit(0)

    if os.path.isfile(args.source):
        if args.output is None or (os.path.exists(args.output) and
                                   os.path.samefile(args.source, args.output)):
            raise SystemExit("In-place editing of archives is not supported")
        if args.main:
            raise SystemExit("Cannot change the main function when copying")

    create_archive(args.source, args.output,
                   interpreter=args.python, main=args.main,
                   compressed=args.compress)


main()
"#
);

/// `python -m unittest`: CPython 3.12.3's `unittest/__main__.py`.
const UNITTEST_MAIN_SOURCE: &str = concat!(
    "import sys, os.path\n",
    "sys.argv[0] = os.path.basename(sys.executable) + ' -m unittest'\n",
    "__unittest = True\n",
    "from unittest import main\n",
    "main(module=None)\n",
);

/// Source of the `__main__` driver for a natively ported stdlib module run
/// with `-m`, or `None` when the module has no native command line.
fn stdlib_cli_main_source(module_name: &str) -> Option<&'static str> {
    Some(match module_name {
        "calendar" => cli_main!("calendar.py", "import calendar\ncalendar.main(sys.argv)\n"),
        "gzip" => cli_main!("gzip.py", "import gzip\ngzip.main()\n"),
        "base64" => cli_main!("base64.py", "import base64\nbase64.main()\n"),
        "zipfile" | "zipfile.__main__" => {
            cli_main!("__main__.py", "import zipfile\nzipfile.main()\n")
        }
        "tarfile" => cli_main!("tarfile.py", "import tarfile\ntarfile.main()\n"),
        "ast" => AST_MAIN_SOURCE,
        "compileall" => COMPILEALL_MAIN_SOURCE,
        "py_compile" => PY_COMPILE_MAIN_SOURCE,
        "unittest" | "unittest.__main__" => UNITTEST_MAIN_SOURCE,
        "doctest" => cli_main!("doctest.py", "import doctest\nsys.exit(doctest._test())\n"),
        "http.server" => HTTP_SERVER_MAIN_SOURCE,
        "quopri" => cli_main!("quopri.py", "import quopri\nquopri.main()\n"),
        "code" => CODE_MAIN_SOURCE,
        "tabnanny" => TABNANNY_MAIN_SOURCE,
        "filecmp" => cli_main!("filecmp.py", "import filecmp\nfilecmp.demo()\n"),
        "zipapp" => ZIPAPP_MAIN_SOURCE,
        _ => return None,
    })
}
