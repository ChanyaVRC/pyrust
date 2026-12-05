//! `sys.stdin` / `sys.stdout` / `sys.stderr` as CPython 3.12.3
//! `TextIOWrapper`s (issue #3837): the text attributes, `reconfigure()`, the
//! `.buffer` / `.buffer.raw` layers, `-u` / `PYTHONUNBUFFERED`,
//! `PYTHONIOENCODING`, closed and detached streams, and `print()` / `input()`
//! over them.
//!
//! Every expectation below is CPython 3.12.3's output for the same command
//! line with piped stdio.  When `PYRUST_PYTHON` names a CPython, each case is
//! also run there and must produce the same output.  Output is compared with
//! `\r\n` folded to `\n` so one expectation serves every platform; the raw
//! bytes of the Windows newline translation are pinned in
//! `stdio_newline_translation.rs` (issue #3858).

use std::env;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn pyrust_bin() -> PathBuf {
    PathBuf::from(
        env::var("CARGO_BIN_EXE_pyrust")
            .expect("CARGO_BIN_EXE_pyrust is not set; run with cargo test"),
    )
}

/// The environment variables that change the standard streams.
const STDIO_ENV: &[&str] = &[
    "PYTHONIOENCODING",
    "PYTHONUNBUFFERED",
    "PYTHONUTF8",
    "PYTHONLEGACYWINDOWSSTDIO",
    "PYTHONWARNINGS",
    "PYTHONSTARTUP",
];

fn run(program: &PathBuf, args: &[&str], envs: &[(&str, &str)], stdin: &[u8]) -> Output {
    let mut cmd = Command::new(program);
    for key in STDIO_ENV {
        cmd.env_remove(key);
    }
    for (key, value) in envs {
        cmd.env(key, value);
    }
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn interpreter");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(stdin)
        .expect("write stdin");
    child.wait_with_output().expect("wait for interpreter")
}

/// `\r\n` folded to `\n`, so CPython's Windows stdout translation compares
/// equal.
fn fold_newlines(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(data[i]);
        i += 1;
    }
    out
}

fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(&fold_newlines(data)).into_owned()
}

/// The CPython to cross-check against, when one is configured.
fn reference_python() -> Option<PathBuf> {
    env::var_os("PYRUST_PYTHON").map(PathBuf::from)
}

struct Case<'a> {
    args: &'a [&'a str],
    envs: &'a [(&'a str, &'a str)],
    stdin: &'a [u8],
}

impl Case<'_> {
    /// Run the case on pyrust (and CPython when configured) and check the
    /// exit status, stdout bytes and stderr bytes.
    fn expect(&self, code: i32, stdout: &[u8], stderr: &[u8]) {
        let mut programs = vec![("pyrust", pyrust_bin())];
        if let Some(python) = reference_python() {
            programs.push(("CPython", python));
        }
        for (label, program) in programs {
            let output = run(&program, self.args, self.envs, self.stdin);
            let context = format!(
                "{label} {:?} env={:?}\n--- stdout\n{}\n--- stderr\n{}",
                self.args,
                self.envs,
                text(&output.stdout),
                text(&output.stderr)
            );
            assert_eq!(output.status.code(), Some(code), "{context}");
            assert_eq!(
                text(&output.stdout),
                text(stdout),
                "stdout differs: {context}"
            );
            assert_eq!(
                text(&output.stderr),
                text(stderr),
                "stderr differs: {context}"
            );
        }
    }

    fn expect_stdout(&self, stdout: &str) {
        self.expect(0, stdout.as_bytes(), b"");
    }
}

fn script(source: &str) -> [&str; 4] {
    ["-X", "utf8", "-c", source]
}

#[test]
fn text_layer_attributes_match_textiowrapper() {
    let source = r#"
import sys
inp, out, err = sys.stdin, sys.stdout, sys.stderr
for s in (inp, out, err):
    print((s.name, s.mode, s.encoding, s.errors, s.line_buffering,
           s.write_through, s.newlines, s.closed, s.fileno(), s.readable(),
           s.writable(), s.isatty()))
print(repr(inp)); print(repr(out)); print(repr(err))
print(repr(out.buffer), repr(out.buffer.raw))
print(repr(inp.buffer), repr(inp.buffer.raw))
print(repr(err.buffer))
print(out.buffer is out.buffer, out.buffer.raw is out.buffer.raw)
print(sys.__stdin__ is inp, sys.__stdout__ is out, sys.__stderr__ is err)
print(out.buffer.name, out.buffer.mode, out.buffer.raw.name, out.buffer.raw.mode,
      out.buffer.raw.closefd, inp.buffer.mode, inp.buffer.raw.mode)
print(out.buffer.closed, out.buffer.raw.closed, out.buffer.fileno(),
      out.buffer.raw.fileno(), inp.buffer.fileno())
print(out.buffer.readable(), out.buffer.writable())
print(inp.buffer.readable(), inp.buffer.writable())
print(out.buffer.raw.readable(), out.buffer.raw.writable())
print(out._CHUNK_SIZE)
"#;
    // `seekable()` is left out: CPython on Windows reports the anonymous
    // pipes the test harness creates as seekable.
    Case {
        args: &script(source),
        envs: &[],
        stdin: b"",
    }
    .expect_stdout(
        "('<stdin>', 'r', 'utf-8', 'surrogateescape', False, False, None, False, 0, True, False, False)\n\
         ('<stdout>', 'w', 'utf-8', 'surrogateescape', False, False, None, False, 1, False, True, False)\n\
         ('<stderr>', 'w', 'utf-8', 'backslashreplace', True, False, None, False, 2, False, True, False)\n\
         <_io.TextIOWrapper name='<stdin>' mode='r' encoding='utf-8'>\n\
         <_io.TextIOWrapper name='<stdout>' mode='w' encoding='utf-8'>\n\
         <_io.TextIOWrapper name='<stderr>' mode='w' encoding='utf-8'>\n\
         <_io.BufferedWriter name='<stdout>'> <_io.FileIO name='<stdout>' mode='wb' closefd=False>\n\
         <_io.BufferedReader name='<stdin>'> <_io.FileIO name='<stdin>' mode='rb' closefd=False>\n\
         <_io.BufferedWriter name='<stderr>'>\n\
         True True\n\
         True True True\n\
         <stdout> wb <stdout> wb False rb rb\n\
         False False 1 1 0\n\
         False True\n\
         True False\n\
         False True\n\
         8192\n",
    );
}

/// Command-line arguments, environment and expected stdout of one `-u` case.
type UnbufferedCase<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)], &'a str);

const UNBUFFERED_PROBE: &str = r#"
import sys
print([(s.line_buffering, s.write_through) for s in (sys.stdin, sys.stdout, sys.stderr)])
print(repr(sys.stdout.buffer), repr(sys.stderr.buffer), repr(sys.stdin.buffer))
print(hasattr(sys.stdout.buffer, 'raw'), hasattr(sys.stdin.buffer, 'raw'))
"#;

#[test]
fn dash_u_and_pythonunbuffered_write_through_every_stream() {
    let unbuffered = "[(False, True), (False, True), (False, True)]\n\
         <_io.FileIO name='<stdout>' mode='wb' closefd=False> \
         <_io.FileIO name='<stderr>' mode='wb' closefd=False> \
         <_io.BufferedReader name='<stdin>'>\n\
         False True\n";
    let buffered = "[(False, False), (False, False), (True, False)]\n\
         <_io.BufferedWriter name='<stdout>'> \
         <_io.BufferedWriter name='<stderr>'> \
         <_io.BufferedReader name='<stdin>'>\n\
         True True\n";
    let cases: [UnbufferedCase<'_>; 7] = [
        (&["-u", "-c", UNBUFFERED_PROBE], &[], unbuffered),
        // `_Py_get_env_flag`: a number counts by its value, anything else
        // as 1.
        (
            &["-c", UNBUFFERED_PROBE],
            &[("PYTHONUNBUFFERED", "1")],
            unbuffered,
        ),
        (
            &["-c", UNBUFFERED_PROBE],
            &[("PYTHONUNBUFFERED", "yes")],
            unbuffered,
        ),
        (
            &["-c", UNBUFFERED_PROBE],
            &[("PYTHONUNBUFFERED", "0")],
            buffered,
        ),
        (
            &["-c", UNBUFFERED_PROBE],
            &[("PYTHONUNBUFFERED", "")],
            buffered,
        ),
        (
            &["-E", "-c", UNBUFFERED_PROBE],
            &[("PYTHONUNBUFFERED", "1")],
            buffered,
        ),
        (
            &["-I", "-c", UNBUFFERED_PROBE],
            &[("PYTHONUNBUFFERED", "1")],
            buffered,
        ),
    ];
    for (args, envs, expected) in cases {
        Case {
            args,
            envs,
            stdin: b"",
        }
        .expect_stdout(expected);
    }
}

#[test]
fn layers_write_in_program_order() {
    // Unbuffered streams need no flushes between layers.
    Case {
        args: &[
            "-u",
            "-c",
            "import sys\n\
             sys.stdout.write('a')\n\
             sys.stdout.buffer.write(b'b')\n\
             print('c', end='')\n\
             sys.stdout.buffer.write(memoryview(b'd'))\n\
             sys.stdout.write('e\\n')\n",
        ],
        envs: &[],
        stdin: b"",
    }
    .expect_stdout("abcde\n");
    // Buffered streams are ordered at every flush.
    Case {
        args: &script(
            "import sys\n\
             sys.stdout.write('a'); sys.stdout.flush()\n\
             sys.stdout.buffer.write(b'b'); sys.stdout.buffer.flush()\n\
             sys.stdout.buffer.raw.write(b'c')\n\
             print('d', flush=True)\n\
             sys.stdout.buffer.writelines([b'e', bytearray(b'f\\n')])\n\
             sys.stdout.buffer.flush()\n\
             sys.stdout.writelines(['g', 'h\\n'])\n",
        ),
        envs: &[],
        stdin: b"",
    }
    .expect_stdout("abcd\nef\ngh\n");
}

const ENCODING_PROBE: &str = "import sys\n\
     print(sys.stdin.encoding, sys.stdin.errors, sys.stdout.encoding, \
     sys.stdout.errors, sys.stderr.encoding, sys.stderr.errors)\n";

#[test]
fn pythonioencoding_selects_encoding_and_errors() {
    let cases: [(&[&str], &str, &str); 11] = [
        (
            &[],
            "latin-1",
            "iso8859-1 strict iso8859-1 strict iso8859-1 backslashreplace\n",
        ),
        (
            &[],
            "latin-1:replace",
            "iso8859-1 replace iso8859-1 replace iso8859-1 backslashreplace\n",
        ),
        (
            &[],
            ":ignore",
            "utf-8 ignore utf-8 ignore utf-8 backslashreplace\n",
        ),
        (
            &[],
            "UTF8",
            "utf-8 strict utf-8 strict utf-8 backslashreplace\n",
        ),
        (
            &[],
            "utf-8:",
            "utf-8 strict utf-8 strict utf-8 backslashreplace\n",
        ),
        (
            &[],
            ":",
            "utf-8 surrogateescape utf-8 surrogateescape utf-8 backslashreplace\n",
        ),
        (
            &[],
            "",
            "utf-8 surrogateescape utf-8 surrogateescape utf-8 backslashreplace\n",
        ),
        // The error handler is only looked up when it is needed.
        (
            &[],
            "latin-1:bogus",
            "iso8859-1 bogus iso8859-1 bogus iso8859-1 backslashreplace\n",
        ),
        (
            &[],
            "cp1252:xmlcharrefreplace",
            "cp1252 xmlcharrefreplace cp1252 xmlcharrefreplace cp1252 backslashreplace\n",
        ),
        (
            &["-E"],
            "latin-1",
            "utf-8 surrogateescape utf-8 surrogateescape utf-8 backslashreplace\n",
        ),
        (
            &["-I"],
            "latin-1",
            "utf-8 surrogateescape utf-8 surrogateescape utf-8 backslashreplace\n",
        ),
    ];
    for (flags, value, expected) in cases {
        let mut args = vec!["-X", "utf8"];
        args.extend_from_slice(flags);
        args.extend_from_slice(&["-c", ENCODING_PROBE]);
        Case {
            args: &args,
            envs: &[("PYTHONIOENCODING", value)],
            stdin: b"",
        }
        .expect_stdout(expected);
    }
}

#[test]
fn pythonioencoding_encodes_output_and_decodes_input() {
    Case {
        args: &["-c", "print('caf\\xe9')"],
        envs: &[("PYTHONIOENCODING", "latin-1")],
        stdin: b"",
    }
    .expect(0, b"caf\xe9\n", b"");
    Case {
        args: &[
            "-c",
            "import sys\nprint('caf\\xe9')\nprint('\\xe9', file=sys.stderr)",
        ],
        envs: &[("PYTHONIOENCODING", "ascii:replace")],
        stdin: b"",
    }
    .expect(0, b"caf?\n", b"\\xe9\n");
    Case {
        args: &[
            "-c",
            "import sys\n\
             try:\n    print('\\xe9')\n\
             except UnicodeEncodeError as e:\n    print(e.encoding, e.start, e.end, e.reason, file=sys.stderr)\n",
        ],
        envs: &[("PYTHONIOENCODING", "ascii")],
        stdin: b"",
    }
    .expect(0, b"", b"ascii 0 1 ordinal not in range(128)\n");
    // input() writes the prompt and decodes the line with the streams'
    // encodings.
    Case {
        args: &[
            "-c",
            "x = input('p> ')\nprint(ascii(x))\nprint(ascii(input()))",
        ],
        envs: &[("PYTHONIOENCODING", "latin-1")],
        stdin: b"caf\xe9\nnext\n",
    }
    .expect(0, b"p> 'caf\\xe9'\n'next'\n", b"");
    Case {
        args: &["-c", "import sys\nprint(ascii(sys.stdin.read()))"],
        envs: &[("PYTHONIOENCODING", "latin-1")],
        stdin: b"\xe9\xff",
    }
    .expect(0, b"'\\xe9\\xff'\n", b"");
}

#[test]
fn pythonioencoding_rejects_unknown_and_binary_codecs_at_startup() {
    let cases = [
        (
            "bogus",
            "Fatal Python error: init_stdio_encoding: failed to get the Python codec name of the stdio encoding\n\
             Python runtime state: core initialized\n\
             LookupError: unknown encoding: bogus\n",
        ),
        (
            "hex",
            "Fatal Python error: init_sys_streams: can't initialize sys standard streams\n\
             Python runtime state: core initialized\n\
             LookupError: 'hex' is not a text encoding; use codecs.open() to handle arbitrary codecs\n",
        ),
    ];
    let mut programs = vec![pyrust_bin()];
    programs.extend(reference_python());
    for program in &programs {
        for (value, prefix) in cases {
            let output = run(
                program,
                &["-c", "print('unreachable')"],
                &[("PYTHONIOENCODING", value)],
                b"",
            );
            let stderr = text(&output.stderr);
            assert_eq!(
                output.status.code(),
                Some(1),
                "{program:?} {value}: {stderr}"
            );
            assert!(output.stdout.is_empty(), "{program:?} {value}");
            assert!(
                stderr.starts_with(prefix),
                "{program:?} {value}: unexpected stderr:\n{stderr}"
            );
        }
    }
}

const PROBE_HELPER: &str = r#"
import sys
def t(label, f, out=None):
    try:
        r = f()
        print(label, 'ok', repr(r), file=out or sys.stdout)
    except Exception as e:
        print(label, type(e).__name__, e, file=out or sys.stdout)
    (out or sys.stdout).flush()
"#;

#[test]
fn reconfigure_validates_and_applies_settings() {
    let source = format!(
        "{PROBE_HELPER}{}",
        r#"
out = sys.stdout
t('pos', lambda: out.reconfigure('utf-8'))
t('kw', lambda: out.reconfigure(foo=1))
t('enc-type', lambda: out.reconfigure(encoding=1))
t('err-type', lambda: out.reconfigure(errors=b'x'))
t('nl-type', lambda: out.reconfigure(newline=1))
t('nl-value', lambda: out.reconfigure(newline='x'))
t('lb-type', lambda: out.reconfigure(line_buffering='x'))
t('bogus', lambda: out.reconfigure(encoding='bogus'))
t('hex', lambda: out.reconfigure(encoding='hex'))
t('lb', lambda: (out.reconfigure(line_buffering=True), out.line_buffering)[1])
t('wt', lambda: (out.reconfigure(write_through=1), out.write_through)[1])
t('errors-only', lambda: (out.reconfigure(errors='replace'), out.encoding, out.errors)[1:])
t('enc-only', lambda: (out.reconfigure(encoding='ascii'), out.encoding, out.errors)[1:])
t('both', lambda: (out.reconfigure(encoding='latin-1', errors='replace'), out.encoding, out.errors)[1:])
out.reconfigure(encoding='ascii', errors='replace')
print('caf\xe9')
out.reconfigure(encoding='UTF8', errors='strict')
print(out.encoding, out.errors, 'caf\xe9')
t('stdin-before-read', lambda: sys.stdin.reconfigure(errors='strict'))
print(repr(sys.stdin.readline()))
t('after-read', lambda: sys.stdin.reconfigure(encoding='utf-8'))
t('after-read-newline', lambda: sys.stdin.reconfigure(newline=None))
t('after-read-lb', lambda: sys.stdin.reconfigure(line_buffering=True))
sys.stderr.reconfigure(errors='strict')
print(sys.stderr.errors)
"#
    );
    Case {
        args: &script(&source),
        envs: &[],
        stdin: b"x\ny\n",
    }
    .expect_stdout(
        "pos TypeError reconfigure() takes no positional arguments\n\
         kw TypeError 'foo' is an invalid keyword argument for reconfigure()\n\
         enc-type TypeError reconfigure() argument 'encoding' must be str or None, not int\n\
         err-type TypeError reconfigure() argument 'errors' must be str or None, not bytes\n\
         nl-type TypeError reconfigure() argument 'newline' must be str or None, not int\n\
         nl-value ValueError illegal newline value: x\n\
         lb-type TypeError 'str' object cannot be interpreted as an integer\n\
         bogus LookupError unknown encoding: bogus\n\
         hex LookupError 'hex' is not a text encoding; use codecs.open() to handle arbitrary codecs\n\
         lb ok True\n\
         wt ok True\n\
         errors-only ok ('utf-8', 'replace')\n\
         enc-only ok ('ascii', 'strict')\n\
         both ok ('latin-1', 'replace')\n\
         caf?\n\
         UTF8 strict caf\u{e9}\n\
         stdin-before-read ok None\n\
         'x\\n'\n\
         after-read UnsupportedOperation It is not possible to set the encoding or newline of stream after the first read\n\
         after-read-newline UnsupportedOperation It is not possible to set the encoding or newline of stream after the first read\n\
         after-read-lb ok None\n\
         strict\n",
    );
}

#[test]
fn closed_and_detached_streams_raise_cpython_errors() {
    let source = format!(
        "{PROBE_HELPER}{}",
        r#"
err = sys.stderr
out = sys.stdout
buf = out.buffer
raw = buf.raw
out.close()
t('closed', lambda: (out.closed, buf.closed, raw.closed), err)
t('print', lambda: print('x'), err)
t('write', lambda: out.write('x'), err)
t('flush', lambda: out.flush(), err)
t('fileno', lambda: out.fileno(), err)
t('isatty', lambda: out.isatty(), err)
t('readable', lambda: out.readable(), err)
t('writable', lambda: out.writable(), err)
t('seekable', lambda: out.seekable(), err)
t('reconfigure', lambda: out.reconfigure(line_buffering=True), err)
t('enter', lambda: out.__enter__(), err)
t('buf.write', lambda: buf.write(b'x'), err)
t('buf.flush', lambda: buf.flush(), err)
t('buf.fileno', lambda: buf.fileno(), err)
t('buf.seek', lambda: buf.seek(0), err)
t('buf.truncate', lambda: buf.truncate(), err)
t('raw.write', lambda: raw.write(b'x'), err)
t('raw.flush', lambda: raw.flush(), err)
t('repr', lambda: (repr(out), repr(buf), repr(raw)), err)
t('close-again', lambda: out.close(), err)
sys.stdin.close()
t('input', lambda: input(), err)
t('readline', lambda: sys.stdin.readline(), err)
t('buf.read', lambda: sys.stdin.buffer.read(), err)
t('buf.readline', lambda: sys.stdin.buffer.readline(), err)
t('buf.peek', lambda: sys.stdin.buffer.peek(), err)
t('buf.readinto', lambda: sys.stdin.buffer.readinto(bytearray(1)), err)
t('stdin.writable', lambda: sys.stdin.writable(), err)
"#
    );
    Case {
        args: &script(&source),
        envs: &[],
        stdin: b"data\n",
    }
    .expect(
        0,
        b"",
        "closed ok (True, True, True)\n\
         print ValueError I/O operation on closed file.\n\
         write ValueError I/O operation on closed file.\n\
         flush ValueError I/O operation on closed file.\n\
         fileno ValueError I/O operation on closed file\n\
         isatty ValueError I/O operation on closed file\n\
         readable ok False\n\
         writable ValueError I/O operation on closed file\n\
         seekable ValueError I/O operation on closed file\n\
         reconfigure ValueError I/O operation on closed file.\n\
         enter ValueError I/O operation on closed file.\n\
         buf.write ValueError write to closed file\n\
         buf.flush ValueError flush of closed file\n\
         buf.fileno ValueError I/O operation on closed file\n\
         buf.seek ValueError seek of closed file\n\
         buf.truncate ValueError truncate of closed file\n\
         raw.write ValueError I/O operation on closed file\n\
         raw.flush ValueError I/O operation on closed file.\n\
         repr ok (\"<_io.TextIOWrapper name='<stdout>' mode='w' encoding='utf-8'>\", \"<_io.BufferedWriter name='<stdout>'>\", '<_io.FileIO [closed]>')\n\
         close-again ok None\n\
         input ValueError I/O operation on closed file.\n\
         readline ValueError I/O operation on closed file.\n\
         buf.read ValueError read of closed file\n\
         buf.readline ValueError readline of closed file\n\
         buf.peek ValueError peek of closed file\n\
         buf.readinto ValueError readinto of closed file\n\
         stdin.writable ok False\n"
            .as_bytes(),
    );

    Case {
        args: &script(
            "import sys\n\
             b = sys.stdout.detach()\n\
             print(repr(b), file=sys.stderr)\n\
             print(repr(sys.stdout), file=sys.stderr)\n\
             for f in (lambda: sys.stdout.write('x'), lambda: print('x'), sys.stdout.flush, sys.stdout.fileno):\n\
             \x20   try:\n\
             \x20       f()\n\
             \x20   except ValueError as e:\n\
             \x20       print('E', e, file=sys.stderr)\n\
             b.write(b'after\\n')\n\
             b.flush()\n\
             sys.stdout = None\n",
        ),
        envs: &[],
        stdin: b"",
    }
    .expect(
        0,
        b"after\n",
        b"<_io.BufferedWriter name='<stdout>'>\n\
          <_io.TextIOWrapper mode='w' encoding='utf-8'>\n\
          E underlying buffer has been detached\n\
          E underlying buffer has been detached\n\
          E underlying buffer has been detached\n\
          E underlying buffer has been detached\n",
    );
}

#[test]
fn stdin_text_reads_and_iteration() {
    Case {
        args: &script(
            "import sys\n\
             i = sys.stdin\n\
             print(repr(i.readline()))\n\
             print(repr(i.read(3)))\n\
             print(repr(i.readline(2)))\n\
             print(repr(i.readline()))\n\
             print(repr(next(i)))\n\
             print(repr(i.readlines()))\n\
             print(repr(i.read()), repr(i.readline()))\n",
        ),
        envs: &[],
        stdin: b"alpha\nbeta\ngamma\ndelta\nlast",
    }
    .expect_stdout("'alpha\\n'\n'bet'\n'a\\n'\n'gamma\\n'\n'delta\\n'\n['last']\n'' ''\n");
    Case {
        args: &script("import sys\nprint([line for line in sys.stdin])\n"),
        envs: &[],
        stdin: b"a\nb\n",
    }
    .expect_stdout("['a\\n', 'b\\n']\n");
    Case {
        args: &script("import sys\nprint(sys.stdin.readlines(2))\nprint(repr(sys.stdin.read()))\n"),
        envs: &[],
        stdin: b"a\nbb\nccc\n",
    }
    // `IOBase.readlines(hint)` stops once the total exceeds the hint.
    .expect_stdout("['a\\n', 'bb\\n']\n'ccc\\n'\n");
    // Undecodable input follows the stream's error handler.
    Case {
        args: &script("import sys\nprint(ascii(sys.stdin.read()))\n"),
        envs: &[],
        stdin: b"ok\xff\n",
    }
    .expect_stdout("'ok\\udcff\\n'\n");
    Case {
        args: &script(
            "print(ascii(input('?')))\n\
             try:\n    input()\n\
             except EOFError as e:\n    print('EOF', e)\n",
        ),
        envs: &[],
        stdin: b"answer\n",
    }
    .expect_stdout("?'answer'\nEOF EOF when reading a line\n");
}

#[test]
fn stdin_newline_modes_after_reconfigure() {
    let probe = |newline: &str| {
        format!(
            "import sys\n\
             sys.stdin.reconfigure(newline={newline})\n\
             print(repr(sys.stdin.newlines))\n\
             print(repr(sys.stdin.readlines()))\n\
             print(repr(sys.stdin.newlines))\n"
        )
    };
    Case {
        args: &script(&probe("None")),
        envs: &[],
        stdin: b"a\r\nb\rc\nd",
    }
    .expect_stdout("None\n['a\\n', 'b\\n', 'c\\n', 'd']\n('\\r', '\\n', '\\r\\n')\n");
    Case {
        args: &script(&probe("''")),
        envs: &[],
        stdin: b"a\r\nb\rc\nd",
    }
    .expect_stdout("None\n['a\\r\\n', 'b\\r', 'c\\n', 'd']\n('\\r', '\\n', '\\r\\n')\n");
    Case {
        args: &script(&probe("'\\r'")),
        envs: &[],
        stdin: b"a\rb\nc\r",
    }
    .expect_stdout("None\n['a\\r', 'b\\nc\\r']\nNone\n");
}

#[test]
fn stdin_buffer_reads() {
    Case {
        args: &script(
            "import sys\n\
             b = sys.stdin.buffer\n\
             print(b.readline())\n\
             print(b.read(4))\n\
             ba = bytearray(3)\n\
             print(b.readinto(ba), ba)\n\
             print(b.readline(2))\n\
             print(b.readlines())\n\
             print(b.read(), b.read1(5), b.readline(), b.peek())\n",
        ),
        envs: &[],
        stdin: b"one\ntwo\nthree\nfour\n",
    }
    .expect_stdout(
        "b'one\\n'\nb'two\\n'\n3 bytearray(b'thr')\nb'ee'\n[b'\\n', b'four\\n']\nb'' b'' b'' b''\n",
    );
    Case {
        args: &script("import sys\nprint(list(sys.stdin.buffer))\n"),
        envs: &[],
        stdin: b"x\ny",
    }
    .expect_stdout("[b'x\\n', b'y']\n");
}

#[test]
fn argument_and_mode_errors_match_cpython() {
    let source = format!(
        "{PROBE_HELPER}{}",
        r#"
out = sys.stdout
t('write-int', lambda: out.write(1))
t('write-none', lambda: out.write(None))
t('write-noargs', lambda: out.write())
t('write-kw', lambda: out.write(s='x'))
t('flush-arg', lambda: out.flush(1))
t('writelines-int', lambda: out.writelines(1))
t('writelines-item', lambda: out.writelines([1]))
t('read', lambda: out.read())
t('next', lambda: next(out))
t('tell-arg', lambda: out.tell(1))
t('stdin-write', lambda: sys.stdin.write('x'))
t('stdin-read-type', lambda: sys.stdin.read('x'))
t('stdin-readline-none', lambda: sys.stdin.readline(None))
t('buf-write-int', lambda: out.buffer.write(1))
t('buf-write-noargs', lambda: out.buffer.write())
t('buf-flush-arg', lambda: out.buffer.flush(1))
t('buf-seek-noargs', lambda: out.buffer.seek())
t('buf-read1', lambda: out.buffer.read1())
t('buf-readinto', lambda: out.buffer.readinto(bytearray(1)))
t('buf-readline', lambda: out.buffer.readline())
t('buf-peek', lambda: out.buffer.peek)
t('buf-detach', lambda: callable(out.buffer.detach))
t('stdin-buf-write', lambda: sys.stdin.buffer.write(b'x'))
t('stdin-buf-writelines', lambda: sys.stdin.buffer.writelines([b'x']))
t('stdin-readinto-bytes', lambda: sys.stdin.buffer.readinto(b'xy'))
t('stdin-read1-none', lambda: sys.stdin.buffer.read1(None))
t('stdin-read-type', lambda: sys.stdin.buffer.read('x'))
t('stdin-truncate', lambda: sys.stdin.buffer.truncate())
t('raw-read', lambda: out.buffer.raw.read())
t('raw-write-str', lambda: out.buffer.raw.write('x'))
t('raw-close-arg', lambda: out.buffer.raw.close(1))
t('raw-detach', lambda: out.buffer.raw.detach)
t('raw-stdin-write', lambda: sys.stdin.buffer.raw.write(b'x'))
t('raw-stdin-truncate', lambda: sys.stdin.buffer.raw.truncate())
t('write-count', lambda: out.write('h\xe9llo'))
class S(str): pass
t('write-str-subclass', lambda: out.write(S('sub')))
t('buf-write-count', lambda: out.buffer.write(memoryview(b'mv')))
"#
    );
    Case {
        args: &script(&source),
        envs: &[],
        stdin: b"",
    }
    .expect_stdout(
        "write-int TypeError write() argument must be str, not int\n\
         write-none TypeError write() argument must be str, not None\n\
         write-noargs TypeError TextIOWrapper.write() takes exactly one argument (0 given)\n\
         write-kw TypeError TextIOWrapper.write() takes no keyword arguments\n\
         flush-arg TypeError TextIOWrapper.flush() takes no arguments (1 given)\n\
         writelines-int TypeError 'int' object is not iterable\n\
         writelines-item TypeError write() argument must be str, not int\n\
         read UnsupportedOperation not readable\n\
         next UnsupportedOperation not readable\n\
         tell-arg TypeError TextIOWrapper.tell() takes no arguments (1 given)\n\
         stdin-write UnsupportedOperation not writable\n\
         stdin-read-type TypeError argument should be integer or None, not 'str'\n\
         stdin-readline-none TypeError 'NoneType' object cannot be interpreted as an integer\n\
         buf-write-int TypeError a bytes-like object is required, not 'int'\n\
         buf-write-noargs TypeError BufferedWriter.write() takes exactly one argument (0 given)\n\
         buf-flush-arg TypeError BufferedWriter.flush() takes no arguments (1 given)\n\
         buf-seek-noargs TypeError seek expected at least 1 argument, got 0\n\
         buf-read1 UnsupportedOperation read1\n\
         buf-readinto UnsupportedOperation read\n\
         buf-readline UnsupportedOperation read\n\
         buf-peek AttributeError '_io.BufferedWriter' object has no attribute 'peek'\n\
         buf-detach ok True\n\
         stdin-buf-write UnsupportedOperation write\n\
         stdin-buf-writelines UnsupportedOperation write\n\
         stdin-readinto-bytes TypeError readinto() argument must be read-write bytes-like object, not bytes\n\
         stdin-read1-none TypeError 'NoneType' object cannot be interpreted as an integer\n\
         stdin-read-type TypeError argument should be integer or None, not 'str'\n\
         stdin-truncate UnsupportedOperation truncate\n\
         raw-read UnsupportedOperation File not open for reading\n\
         raw-write-str TypeError a bytes-like object is required, not 'str'\n\
         raw-close-arg TypeError close() takes no arguments\n\
         raw-detach AttributeError '_io.FileIO' object has no attribute 'detach'\n\
         raw-stdin-write UnsupportedOperation File not open for writing\n\
         raw-stdin-truncate UnsupportedOperation File not open for writing\n\
         h\u{e9}llowrite-count ok 5\n\
         subwrite-str-subclass ok 3\n\
         mvbuf-write-count ok 2\n",
    );
}

#[test]
fn attributes_follow_textiowrapper_setattr_rules() {
    let source = format!(
        "{PROBE_HELPER}{}",
        r#"
o = sys.stdout
for name in ('encoding', 'errors', 'line_buffering', 'write_through', 'buffer',
             'newlines', 'name', 'closed'):
    t('set ' + name, lambda: setattr(o, name, 'x'))
    t('del ' + name, lambda: delattr(o, name))
o.mode = 'wb'
print(o.mode, repr(o))
del o.mode
print(hasattr(o, 'mode'), repr(o))
o.custom = 5
print(o.custom)
del o.custom
t('del custom', lambda: delattr(o, 'custom'))
t('chunk 0', lambda: setattr(o, '_CHUNK_SIZE', 0))
t('chunk str', lambda: setattr(o, '_CHUNK_SIZE', 'x'))
t('chunk del', lambda: delattr(o, '_CHUNK_SIZE'))
o._CHUNK_SIZE = 16
print(o._CHUNK_SIZE)
b = o.buffer
t('buf set name', lambda: setattr(b, 'name', 'x'))
t('buf set raw', lambda: setattr(b, 'raw', 'x'))
b.custom = 1
print(b.custom)
t('raw set mode', lambda: setattr(b.raw, 'mode', 'x'))
b.raw.name = 'renamed'
print(repr(b), repr(b.raw))
"#
    );
    Case {
        args: &script(&source),
        envs: &[],
        stdin: b"",
    }
    .expect_stdout(
        "set encoding AttributeError readonly attribute\n\
         del encoding AttributeError readonly attribute\n\
         set errors AttributeError attribute 'errors' of '_io.TextIOWrapper' objects is not writable\n\
         del errors AttributeError attribute 'errors' of '_io.TextIOWrapper' objects is not writable\n\
         set line_buffering AttributeError readonly attribute\n\
         del line_buffering AttributeError readonly attribute\n\
         set write_through AttributeError readonly attribute\n\
         del write_through AttributeError readonly attribute\n\
         set buffer AttributeError readonly attribute\n\
         del buffer AttributeError readonly attribute\n\
         set newlines AttributeError attribute 'newlines' of '_io.TextIOWrapper' objects is not writable\n\
         del newlines AttributeError attribute 'newlines' of '_io.TextIOWrapper' objects is not writable\n\
         set name AttributeError attribute 'name' of '_io.TextIOWrapper' objects is not writable\n\
         del name AttributeError attribute 'name' of '_io.TextIOWrapper' objects is not writable\n\
         set closed AttributeError attribute 'closed' of '_io.TextIOWrapper' objects is not writable\n\
         del closed AttributeError attribute 'closed' of '_io.TextIOWrapper' objects is not writable\n\
         wb <_io.TextIOWrapper name='<stdout>' mode='wb' encoding='utf-8'>\n\
         False <_io.TextIOWrapper name='<stdout>' encoding='utf-8'>\n\
         5\n\
         del custom AttributeError '_io.TextIOWrapper' object has no attribute 'custom'\n\
         chunk 0 ValueError a strictly positive integer is required\n\
         chunk str TypeError 'str' object cannot be interpreted as an integer\n\
         chunk del AttributeError cannot delete attribute\n\
         16\n\
         buf set name AttributeError attribute 'name' of '_io.BufferedWriter' objects is not writable\n\
         buf set raw AttributeError readonly attribute\n\
         1\n\
         raw set mode AttributeError attribute 'mode' of '_io.FileIO' objects is not writable\n\
         <_io.BufferedWriter name='renamed'> <_io.FileIO name='renamed' mode='wb' closefd=False>\n",
    );
}

#[test]
fn print_and_input_follow_stream_reassignment() {
    Case {
        args: &script(
            "import sys, io, contextlib\n\
             sys.stdout = sys.stderr\n\
             print('to-stderr')\n\
             sys.stdout = sys.__stdout__\n\
             f = io.StringIO()\n\
             with contextlib.redirect_stdout(f):\n\
             \x20   print('captured', end='!')\n\
             print(repr(f.getvalue()))\n\
             print('x', file=sys.stderr)\n\
             sys.stdout = None\n\
             print('dropped')\n\
             sys.stdout = sys.__stdout__\n\
             print('back', 1, 2, sep='-', end='.\\n')\n\
             sys.stdin = io.StringIO('from-stringio\\n')\n\
             print(input('q:'))\n",
        ),
        envs: &[],
        stdin: b"",
    }
    .expect(
        0,
        b"'captured!'\nback-1-2.\nq:from-stringio\n",
        b"to-stderr\nx\n",
    );
}
