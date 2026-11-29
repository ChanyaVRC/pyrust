# CPython 3.12.3 parity fixture for the native `subprocess` port (#3548).
#
# Every child process is `sys.executable -c ...`, so the fixture runs the same
# way under CPython and PyRust on both POSIX and Windows.  Platform-specific
# behaviour (signals, Windows constants, `kill is terminate`, timeout output)
# is printed per platform: each run is compared with CPython on the same OS.

import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import threading
import time
import warnings

WIN = sys.platform == "win32"
PY = sys.executable


def child(code, **kwargs):
    return subprocess.run([PY, "-c", code], **kwargs)


def show_error(label, fn):
    try:
        result = fn()
        print(label, "OK", repr(result))
    except Exception as e:
        print(label, type(e).__name__, str(e))


# --- module surface --------------------------------------------------------------

print("constants", subprocess.PIPE, subprocess.STDOUT, subprocess.DEVNULL)
print("all", subprocess.__all__)
print("all-type", type(subprocess.__all__).__name__)
print("list2cmdline-not-in-all", "list2cmdline" in subprocess.__all__)
print("doc-first-line", subprocess.__doc__.splitlines()[0])
print("mswindows", subprocess._mswindows == WIN, subprocess._can_fork_exec, subprocess._USE_VFORK)
print("active", subprocess._active if WIN else type(subprocess._active).__name__)
print("args-from-flags", subprocess._args_from_interpreter_flags())
print("optim-args", subprocess._optim_args_from_interpreter_flags())
print("cleanup", subprocess._cleanup())
omitted = {"signal", "threading", "_winapi", "_fork_exec"}
print(
    "namespace",
    [k for k in vars(subprocess) if not (k.startswith("__") and k != "__all__") and k not in omitted],
)
if WIN:
    for name in (
        "CREATE_NEW_CONSOLE",
        "CREATE_NEW_PROCESS_GROUP",
        "STD_INPUT_HANDLE",
        "STD_OUTPUT_HANDLE",
        "STD_ERROR_HANDLE",
        "SW_HIDE",
        "STARTF_USESTDHANDLES",
        "STARTF_USESHOWWINDOW",
        "ABOVE_NORMAL_PRIORITY_CLASS",
        "BELOW_NORMAL_PRIORITY_CLASS",
        "HIGH_PRIORITY_CLASS",
        "IDLE_PRIORITY_CLASS",
        "NORMAL_PRIORITY_CLASS",
        "REALTIME_PRIORITY_CLASS",
        "CREATE_NO_WINDOW",
        "DETACHED_PROCESS",
        "CREATE_DEFAULT_ERROR_MODE",
        "CREATE_BREAKAWAY_FROM_JOB",
    ):
        print("win-const", name, getattr(subprocess, name))
    si = subprocess.STARTUPINFO(dwFlags=subprocess.STARTF_USESHOWWINDOW, wShowWindow=subprocess.SW_HIDE)
    print("startupinfo", si.dwFlags, si.wShowWindow, si.hStdInput, si.lpAttributeList)
    si.lpAttributeList["handle_list"].append(7)
    si2 = si.copy()
    print("startupinfo-copy", si2.dwFlags, si2.lpAttributeList, si2.lpAttributeList is si.lpAttributeList)
    print("startupinfo-handle-list-copied", si2.lpAttributeList["handle_list"] is si.lpAttributeList["handle_list"])
    h = subprocess.Handle(12345)
    print("handle", repr(h), int(h), h.closed, isinstance(h, int))
    print("handle-detach", h.Detach(), h.closed)
    show_error("handle-detach-again", h.Detach)
    h2 = subprocess.Handle(99)
    h2.Close(lambda handle: print("custom-close", int(handle)))
    h2.Close(lambda handle: print("never"))
    print("handle-closed", h2.closed)
    print("handle-class-dict", [k for k in vars(subprocess.Handle) if k not in ("__dict__", "__weakref__")])
    print("startupinfo-class-dict", [k for k in vars(subprocess.STARTUPINFO) if k not in ("__dict__", "__weakref__")])
    print("kill-is-terminate", subprocess.Popen.kill is subprocess.Popen.terminate)
else:
    print("posix-no-startupinfo", hasattr(subprocess, "STARTUPINFO"), hasattr(subprocess, "Handle"))
    print("kill-is-terminate", subprocess.Popen.kill is subprocess.Popen.terminate)

# The handle / fd plumbing of `_get_handles` and `_execute_child` has no
# counterpart in the native port (the child is started by the runtime).
not_ported = {
    "__dict__",
    "__weakref__",
    "_get_devnull",
    "_close_pipe_fds",
    "_on_error_fd_closer",
    "_get_handles",
    "_make_inheritable",
    "_filter_handle_list",
    "_execute_child",
    "_readerthread",
    "_posix_spawn",
    "_handle_exitstatus",
    "_try_wait",
    "_save_input",
}
for cls in (
    subprocess.SubprocessError,
    subprocess.CalledProcessError,
    subprocess.TimeoutExpired,
    subprocess.CompletedProcess,
    subprocess.Popen,
):
    print(
        "class",
        cls.__name__,
        cls.__module__,
        cls.__qualname__,
        [k for k in vars(cls) if k not in not_ported],
    )
print("mro", [c.__name__ for c in subprocess.CalledProcessError.__mro__])
print("mro2", [c.__name__ for c in subprocess.TimeoutExpired.__mro__])

# --- docstrings --------------------------------------------------------------------

for obj in (
    subprocess.run,
    subprocess.call,
    subprocess.check_call,
    subprocess.check_output,
    subprocess.getstatusoutput,
    subprocess.getoutput,
    subprocess.list2cmdline,
    subprocess.CompletedProcess,
    subprocess.CompletedProcess.check_returncode,
    subprocess.CalledProcessError,
    subprocess.TimeoutExpired,
    subprocess.Popen,
    subprocess.Popen.__init__,
    subprocess.Popen.communicate,
    subprocess.Popen.poll,
    subprocess.Popen.wait,
    subprocess.Popen.send_signal,
    subprocess.Popen.terminate,
    subprocess.Popen.kill,
    subprocess.Popen._wait,
    subprocess.Popen._internal_poll,
    subprocess._args_from_interpreter_flags,
):
    print("doc", getattr(obj, "__qualname__", obj), repr(obj.__doc__))
print("doc-none", subprocess.SubprocessError.__doc__, subprocess.Popen.__repr__.__doc__)

# --- list2cmdline ------------------------------------------------------------------

for seq in (
    [],
    [""],
    ["a"],
    ["a", "b c", "d\te", ""],
    ['a"b', "a\\b", 'a\\"b', 'a\\\\"b', "trailing\\"],
    ["has space\\", "has space\\\\", '"quoted"', "\\", '\\"'],
    ["ab\\\\cd", "x y\\z", "\\\\server\\share\\path with space\\"],
    ["日本 語", "café\\", "tab\there\\\\"],
    ("tuple", "args"),
    iter(["from", "iterator"]),
    [pathlib.PurePath("rel/path"), b"bytes arg", "plain"],
):
    print("l2c", repr(subprocess.list2cmdline(seq)))
show_error("l2c-int-item", lambda: subprocess.list2cmdline([1]))
show_error("l2c-not-iterable", lambda: subprocess.list2cmdline(5))
show_error("l2c-no-args", lambda: subprocess.list2cmdline())

# --- exceptions --------------------------------------------------------------------

cpe = subprocess.CalledProcessError(3, ["prog", "x"], output=b"out", stderr=b"err")
print("cpe", cpe.returncode, cpe.cmd, cpe.output, cpe.stdout, cpe.stderr, cpe.args)
print("cpe-str", str(cpe))
print("cpe-repr", repr(cpe))
cpe.stdout = "changed"
print("cpe-alias", cpe.output, cpe.stdout)
print("cpe-positional", subprocess.CalledProcessError(1, "c", "o", "e").stderr)
print("cpe-sigterm", str(subprocess.CalledProcessError(-signal.SIGTERM, "x")))
print("cpe-sigint", str(subprocess.CalledProcessError(-2, "x")))
print("cpe-unknown-signal", str(subprocess.CalledProcessError(-99, "x")))
print("cpe-float", str(subprocess.CalledProcessError(1.5, "x")))
print("cpe-zero", str(subprocess.CalledProcessError(0, "x")))
print("cpe-list-cmd", str(subprocess.CalledProcessError(5, ["a", "b"])))
show_error("cpe-none-rc", lambda: str(subprocess.CalledProcessError(None, "x")))
show_error("cpe-missing", lambda: subprocess.CalledProcessError(1))
show_error("cpe-too-many", lambda: subprocess.CalledProcessError(1, 2, 3, 4, 5))

te = subprocess.TimeoutExpired(["sleep", "9"], 1.25, output=b"partial")
print("te", te.cmd, te.timeout, te.output, te.stdout, te.stderr, te.args)
print("te-str", str(te))
te.stdout = b"x"
print("te-alias", te.output)
print("te-str-int", str(subprocess.TimeoutExpired("c", 3)))
show_error("te-missing", lambda: subprocess.TimeoutExpired("c"))
print("exc-subclass", issubclass(subprocess.TimeoutExpired, subprocess.SubprocessError),
      issubclass(subprocess.CalledProcessError, subprocess.SubprocessError),
      issubclass(subprocess.SubprocessError, Exception))
try:
    raise subprocess.CalledProcessError(4, "boom")
except subprocess.SubprocessError as e:
    print("caught-as-base", type(e).__name__, e.returncode)

# --- CompletedProcess --------------------------------------------------------------

cp = subprocess.CompletedProcess(["a", "b"], 0)
print("cp", cp.args, cp.returncode, cp.stdout, cp.stderr)
print("cp-repr", repr(cp))
print("cp-repr-out", repr(subprocess.CompletedProcess("cmd", 1, stdout=b"o")))
print("cp-repr-err", repr(subprocess.CompletedProcess("cmd", 1, stderr="e")))
print("cp-repr-both", repr(subprocess.CompletedProcess("cmd", 2, "o", "e")))
print("cp-check-ok", cp.check_returncode())
try:
    subprocess.CompletedProcess(["x"], 7, "so", "se").check_returncode()
except subprocess.CalledProcessError as e:
    print("cp-check-raise", e.returncode, e.cmd, e.stdout, e.stderr, str(e))


class MyCompleted(subprocess.CompletedProcess):
    pass


print("cp-subclass-repr", repr(MyCompleted(["y"], 0, b"")))
alias = subprocess.CompletedProcess[str]
print("cp-generic", alias.__origin__ is subprocess.CompletedProcess, alias.__args__)
print("popen-generic", subprocess.Popen[bytes].__origin__ is subprocess.Popen, subprocess.Popen[bytes].__args__)
show_error("cp-missing", lambda: subprocess.CompletedProcess())

# --- run() ---------------------------------------------------------------------------

r = child("import sys; sys.stdout.write('hello'); sys.stderr.write('oops')", capture_output=True)
print("run-bytes", r.returncode, r.stdout, r.stderr, r.args[1:])
print("run-repr", repr(subprocess.CompletedProcess(r.args[1:], r.returncode, r.stdout, r.stderr)))
r = child("print('line1'); print('line2')", capture_output=True, text=True)
print("run-text", r.returncode, repr(r.stdout), repr(r.stderr))
# The shell's `echo` ends its line with os.linesep, so these see `\r\n` on
# Windows and `\n` elsewhere.
r = subprocess.run("echo first", shell=True, stdout=subprocess.PIPE)
print("run-newlines-binary", r.stdout == ("first" + os.linesep).encode())
r = subprocess.run("echo first", shell=True, stdout=subprocess.PIPE, universal_newlines=True)
print("run-newlines", repr(r.stdout), r.stderr)
r = child("import sys; sys.stdout.write('a\\rb\\rc')", stdout=subprocess.PIPE, text=True)
print("run-lone-cr", repr(r.stdout))
r = child("import sys; sys.stdout.write('caf\\u00e9')", stdout=subprocess.PIPE, encoding="utf-8")
print("run-encoding", repr(r.stdout))
r = child("import sys; sys.stdout.write('caf\\u00e9')", stdout=subprocess.PIPE, encoding="ascii", errors="replace")
print("run-errors", repr(r.stdout))
r = child("import sys; sys.stdout.write('caf\\u00e9')", stdout=subprocess.PIPE, encoding="latin-1")
print("run-latin-1", repr(r.stdout))
try:
    child("import sys; sys.stdout.write('caf\\u00e9')", stdout=subprocess.PIPE, encoding="ascii")
except UnicodeDecodeError as e:
    print("run-decode-error", e.encoding, e.reason)
r = child("import sys; sys.stdout.write(sys.stdin.read().upper())", input="alpha\nbeta\n", capture_output=True, text=True)
print("run-text-input", repr(r.stdout))
r = child("import sys; sys.stdout.write(sys.stdin.read().upper())", input=b"bytes in", capture_output=True)
print("run-input-bytes", r.stdout)
r = child("import sys; sys.stdout.write(sys.stdin.read())", input=bytearray(b"ba"), capture_output=True)
print("run-input-bytearray", r.stdout)
r = child("import sys; sys.stdout.write(sys.stdin.read())", input=memoryview(b"mv"), capture_output=True)
print("run-input-memoryview", r.stdout)
r = child(
    "import sys; sys.stdout.write('OUT'); sys.stdout.flush(); sys.stderr.write('ERR'); sys.stderr.flush()",
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    text=True,
)
print("run-merged", repr(r.stdout), r.stderr)
r = child("import sys; print(len(sys.stdin.read())); print('noise')", stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
print("run-devnull", r.returncode, r.stdout, r.stderr)
r = child("import sys; print(len(sys.stdin.read()))", stdin=subprocess.DEVNULL, capture_output=True, text=True)
print("run-stdin-devnull", r.stdout.strip())
r = child("import sys; sys.exit(0)", check=True)
print("run-check-ok", r.returncode, r.args[1:])
try:
    child("import sys; print('o'); sys.stderr.write('e'); sys.exit(9)", capture_output=True, text=True, check=True)
except subprocess.CalledProcessError as e:
    print("run-check-fail", e.returncode, repr(e.stdout), repr(e.stderr), e.cmd[1:])
r = child("import sys; sys.exit(4)")
print("run-nonzero-nocheck", r.returncode, r.stdout, r.stderr)
r = subprocess.run((pathlib.Path(PY), "-c", "print('pathlike exe')"), capture_output=True, text=True)
print("run-pathlike", r.stdout.strip(), type(r.args).__name__)
r = subprocess.run([PY.encode(), b"-c", b"print('bytes args')"], capture_output=True, text=True)
print("run-bytes-args", r.stdout.strip())
r = subprocess.run(["ignored-argv0", "-c", "print('exe override')"], executable=PY, capture_output=True, text=True)
print("run-executable", r.stdout.strip())
r = subprocess.run("echo shell_ok", shell=True, capture_output=True, text=True)
print("run-shell", r.returncode, r.stdout.strip())
r = subprocess.run("exit 3", shell=True)
print("run-shell-exit", r.returncode)

with tempfile.TemporaryDirectory() as tmp:
    real = os.path.realpath(tmp)
    r = child("import os; print(os.path.realpath(os.getcwd()))", cwd=pathlib.Path(tmp), capture_output=True, text=True)
    print("run-cwd-path", r.stdout.strip() == real)
    r = child("import os; print(os.path.realpath(os.getcwd()))", cwd=tmp.encode(), capture_output=True, text=True)
    print("run-cwd-bytes", r.stdout.strip() == real)
    env = dict(os.environ)
    env["PYRUST_NATIVE_SUBPROCESS"] = "value 42"
    r = child("import os; print(os.environ.get('PYRUST_NATIVE_SUBPROCESS'))", env=env, capture_output=True, text=True)
    print("run-env", r.stdout.strip())
    with tempfile.TemporaryFile() as f:
        r = child("import sys; sys.stdout.write('to file')", stdout=f)
        f.seek(0)
        print("run-stdout-file", r.returncode, f.read())
    fd, path = tempfile.mkstemp(dir=tmp)
    try:
        r = child("import sys; sys.stdout.write('to fd')", stdout=fd)
    finally:
        os.close(fd)
    with open(path, "rb") as fh:
        print("run-stdout-fd", fh.read())

try:
    child("import time; print('started', flush=True); time.sleep(10)", capture_output=True, text=True, timeout=0.3)
    print("run-timeout", "NO-ERROR")
except subprocess.TimeoutExpired as e:
    if WIN:
        output_ok = isinstance(e.stdout, str) and isinstance(e.stderr, str)
    else:
        output_ok = e.stdout is None or isinstance(e.stdout, bytes)
    print("run-timeout", e.timeout, e.cmd[1], output_ok, str(e).endswith("timed out after 0.3 seconds"))

for label, fn in (
    ("cap+stdout", lambda: child("pass", capture_output=True, stdout=subprocess.PIPE)),
    ("cap+stderr", lambda: child("pass", capture_output=True, stderr=subprocess.DEVNULL)),
    ("input+stdin", lambda: child("pass", input=b"x", stdin=subprocess.PIPE)),
    ("input-str-binary", lambda: child("pass", input="x")),
    ("input-bytes-text", lambda: child("pass", input=b"x", text=True)),
    ("text-un-conflict", lambda: child("pass", text=True, universal_newlines=False)),
    ("bufsize", lambda: child("pass", bufsize="1")),
    ("pipesize", lambda: child("pass", pipesize=1.5)),
    ("bogus-kw", lambda: child("pass", bogus=1)),
    ("no-args", lambda: subprocess.run()),
    ("popen-no-args", lambda: subprocess.Popen()),
    ("stdout-object", lambda: child("pass", stdout=object())),
    ("stdout-bad-fd", lambda: child("pass", stdout=-7)),
    ("encoding-unknown", lambda: child("pass", stdout=subprocess.PIPE, encoding="no-such-codec")),
    ("encoding-type", lambda: child("pass", stdout=subprocess.PIPE, encoding=5)),
    ("args-int", lambda: subprocess.run(5)),
    ("args-item-int", lambda: subprocess.run([PY, 5])),
    ("nul-in-arg", lambda: child("pass\0")),
    ("env-value-int", lambda: child("pass", env={"A": 5} if WIN else {b"A": 5})),
    ("env-name-equals", lambda: child("pass", env={"A=B": "1"})),
    ("env-not-mapping", lambda: child("pass", env=[("A", "B")])),
    ("shell-pathlike", lambda: subprocess.run(pathlib.Path(PY), shell=True)),
    ("check_output-stdout", lambda: subprocess.check_output([PY, "-c", "pass"], stdout=subprocess.PIPE)),
    ("check_output-check", lambda: subprocess.check_output([PY, "-c", "pass"], check=True)),
    ("check_call-no-args", lambda: subprocess.check_call()),
    ("getoutput-extra", lambda: subprocess.getoutput("echo", "x")),
    ("getstatusoutput-kw", lambda: subprocess.getstatusoutput(cmd="exit 0", bogus=1)),
):
    show_error("val-" + label, fn)

if WIN:
    show_error("val-preexec", lambda: child("pass", preexec_fn=lambda: None))
    show_error("val-group", lambda: child("pass", group=0))
    show_error("val-user", lambda: child("pass", user=0))
    show_error("val-extra-groups", lambda: child("pass", extra_groups=[]))
    show_error("val-bytes-shell", lambda: subprocess.run(b"echo x", shell=True))
    r = child("pass", creationflags=subprocess.CREATE_NO_WINDOW)
    print("run-creationflags", r.returncode)
else:
    show_error("val-startupinfo", lambda: child("pass", startupinfo=object()))
    show_error("val-creationflags", lambda: child("pass", creationflags=8))
    r = child("pass", start_new_session=True)
    print("run-new-session", r.returncode)
    r = child("pass", process_group=0)
    print("run-process-group", r.returncode)
    show_error("val-group-type", lambda: child("pass", group=1.5))
    show_error("val-group-negative", lambda: child("pass", group=-1))
    show_error("val-extra-groups-str", lambda: child("pass", extra_groups="wheel"))
    show_error("val-user-type", lambda: child("pass", user=1.5))

try:
    subprocess.run(["__pyrust_no_such_program_3548__"])
except OSError as e:
    print("fnf", type(e).__name__, e.errno)
try:
    child("pass", cwd="__pyrust_no_such_dir_3548__")
except OSError as e:
    print("fnf-cwd", type(e).__name__, e.errno)

# --- call / check_call / check_output / getstatusoutput / getoutput -------------------

print("call", subprocess.call([PY, "-c", "import sys; sys.exit(6)"]))
print("call-kw", subprocess.call(args=[PY, "-c", "pass"]))
try:
    subprocess.call([PY, "-c", "import time; time.sleep(10)"], timeout=0.2)
except subprocess.TimeoutExpired as e:
    print("call-timeout", e.timeout)
print("check_call", subprocess.check_call([PY, "-c", "pass"]))
try:
    subprocess.check_call([PY, "-c", "import sys; sys.exit(2)"])
except subprocess.CalledProcessError as e:
    print("check_call-fail", e.returncode, e.cmd[1:], e.output)
try:
    subprocess.check_call(args=[PY, "-c", "import sys; sys.exit(3)"])
except subprocess.CalledProcessError as e:
    print("check_call-fail-kw", e.returncode, e.cmd[1:])
print("check_output", subprocess.check_output([PY, "-c", "print('co')"]).strip())
print("check_output-text", repr(subprocess.check_output([PY, "-c", "print('co')"], text=True)))
print("check_output-input", subprocess.check_output([PY, "-c", "import sys; print(sys.stdin.read()[::-1])"], input=b"abc").strip())
print(
    "check_output-input-none",
    repr(subprocess.check_output([PY, "-c", "import sys; print(len(sys.stdin.read()))"], input=None, text=True)),
)
print(
    "check_output-merged",
    repr(subprocess.check_output([PY, "-c", "import sys; sys.stdout.write('1'); sys.stdout.flush(); sys.stderr.write('2')"], stderr=subprocess.STDOUT)),
)
try:
    subprocess.check_output([PY, "-c", "import sys; sys.stdout.write('part'); sys.exit(5)"], text=True)
except subprocess.CalledProcessError as e:
    print("check_output-fail", e.returncode, repr(e.output), e.stderr)
print("getstatusoutput", subprocess.getstatusoutput("echo gso"))
print("getstatusoutput-fail", subprocess.getstatusoutput("exit 3"))
print("getoutput", repr(subprocess.getoutput("echo go")))
print("getoutput-kw", repr(subprocess.getoutput(cmd="echo kw", encoding="utf-8", errors="strict")))

# --- Popen -------------------------------------------------------------------------

code = (
    "import sys\n"
    "while True:\n"
    "    line = sys.stdin.readline()\n"
    "    if not line:\n"
    "        break\n"
    "    sys.stdout.write('ECHO:' + line)\n"
    "    sys.stdout.flush()\n"
)
with subprocess.Popen([PY, "-c", code], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as p:
    print("popen-attrs", p.returncode, type(p.pid).__name__, p.text_mode, p.universal_newlines, p.stderr)
    print("popen-repr", repr(p).startswith("<Popen: returncode: None args: ["))
    p.stdin.write("one\n")
    p.stdin.flush()
    print("popen-readline", repr(p.stdout.readline()))
    p.stdin.write("two\nthree\n")
    p.stdin.close()
    print("popen-rest", list(p.stdout))
print("popen-after-with", p.returncode, p.stdin.closed, p.stdout.closed, p.poll())
print("popen-repr-done", repr(p).startswith("<Popen: returncode: 0 args: ["))

p = subprocess.Popen([PY, "-c", "import sys; sys.exit(sys.stdin.read() == 'xyz')"], stdin=subprocess.PIPE)
print("popen-communicate-stdin-only", p.communicate(b"xyz"), p.returncode)

p = subprocess.Popen([PY, "-c", "import sys; sys.stdout.write(sys.stdin.read()); sys.stderr.write('E')"],
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
out, err = p.communicate(input=b"payload")
print("popen-communicate", out, err, p.returncode, p.stdout.closed, p.stderr.closed)
print("popen-communicate-again", p.communicate())
show_error("popen-communicate-input-again", lambda: p.communicate(b"more"))

p = subprocess.Popen([PY, "-c", "import sys; sys.stdout.write('only out')"], stdout=subprocess.PIPE)
print("popen-communicate-stdout-only", p.communicate(), p.returncode)

p = subprocess.Popen([PY, "-c", "import sys; sys.stderr.write('only err')"], stderr=subprocess.PIPE, text=True)
print("popen-communicate-stderr-only", p.communicate(), p.returncode)

big = "0123456789abcdef" * 65536  # 1 MiB
p = subprocess.Popen(
    [PY, "-c", "import sys; d = sys.stdin.read(); sys.stdout.write(d); sys.stderr.write(d[:70000])"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
    text=True,
)
out, err = p.communicate(big)
print("popen-big", p.returncode, len(out), out == big, len(err), err == big[:70000])

p = subprocess.Popen(
    [PY, "-c", "import time; print('a', flush=True); time.sleep(0.6); print('b', flush=True)"],
    stdout=subprocess.PIPE,
    text=True,
)
try:
    p.communicate(timeout=0.1)
    print("popen-communicate-timeout", "NO-ERROR")
except subprocess.TimeoutExpired as e:
    print("popen-communicate-timeout", e.timeout)
print("popen-communicate-resume", p.communicate(), p.returncode)

p = subprocess.Popen([PY, "-c", "import time; time.sleep(10)"])
print("popen-poll-running", p.poll())
try:
    p.wait(timeout=0.1)
except subprocess.TimeoutExpired as e:
    print("popen-wait-timeout", e.timeout, str(e).startswith("Command '["))
show_error("popen-wait-bad-timeout", lambda: p.wait(timeout="soon"))
if WIN:
    show_error("popen-send-sigint", lambda: p.send_signal(signal.SIGINT))
p.terminate()
rc = p.wait(timeout=10)
print("popen-terminate", rc == (1 if WIN else -signal.SIGTERM), p.poll() == rc)
p.terminate()
p.kill()
p.send_signal(signal.SIGTERM)
print("popen-signal-after-exit", p.returncode == rc)

p = subprocess.Popen([PY, "-c", "import time; time.sleep(10)"], stdout=subprocess.PIPE)
p.kill()
print("popen-kill", p.wait(timeout=10) == (1 if WIN else -signal.SIGKILL), p.communicate())

p = subprocess.Popen([PY, "-c", "import time; time.sleep(10)"])
p.send_signal(signal.SIGTERM)
print("popen-send-sigterm", p.wait(timeout=10) == (1 if WIN else -signal.SIGTERM))

p = subprocess.Popen([PY, "-c", "import sys; sys.stdout.write('abcdef')"], stdout=subprocess.PIPE)
print("popen-read-chunks", p.stdout.read(2), p.stdout.read(3), p.stdout.read(), p.wait())
p.stdout.close()
show_error("popen-read-closed", p.stdout.read)

p = subprocess.Popen([PY, "-c", "pass"], stdout=subprocess.PIPE)
p.stdout.close()
show_error("popen-communicate-closed", p.communicate)
p.wait()

p = subprocess.Popen([PY, "-c", "pass"], encoding="utf-8", errors="ignore", stdout=subprocess.PIPE)
print("popen-encoding", p.encoding, p.errors, p.text_mode, p.stdout.encoding, p.stdout.errors, p.communicate())
p = subprocess.Popen([PY, "-c", "pass"], errors="strict")
print("popen-errors-text-mode", repr(p.text_mode), p.universal_newlines, p.wait())
p.universal_newlines = 0
print("popen-set-universal-newlines", repr(p.text_mode))
p = subprocess.Popen([PY, "-c", "pass"], bufsize=None, pipesize=None)
print("popen-none-sizes", p.pipesize, p.wait())
print("popen-translate", repr(p._translate_newlines(b"x\r\ny\rz", "ascii", "strict")))
print("popen-remaining", p._remaining_time(None))
print("popen-check-timeout", p._check_timeout(None, 1, [], []))
try:
    p._check_timeout(0, 1.5, [b"a", b"b"], [], skip_check_and_raise=True)
except subprocess.TimeoutExpired as e:
    print("popen-check-timeout-raise", e.timeout, e.output, e.stderr)
print("popen-del-finished", p.__del__())
show_error("popen-communicate-args", lambda: p.communicate(None, None, None))
show_error("popen-wait-kw", lambda: p.wait(bogus=1))

p = subprocess.Popen([PY, "-c", "import time; time.sleep(10)"])
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    p.__del__()
print(
    "popen-del-warning",
    [(w.category.__name__, str(w.message) == "subprocess %d is still running" % p.pid) for w in caught],
)
print("popen-del-active", p in (subprocess._active or []))
p.kill()
p.wait()
subprocess.Popen([PY, "-c", "pass"]).wait()
print("popen-cleanup-reaped", p in (subprocess._active or []))

long_args = [PY, "-c", "pass"] + ["argument-%d" % i for i in range(10)]
with subprocess.Popen(long_args) as p:
    pass
r = repr(p)
print("popen-repr-long", len(r), r.endswith("...>"), r.startswith("<Popen: returncode: 0 args: ["))


class TracingPopen(subprocess.Popen):
    calls = []

    def wait(self, timeout=None):
        TracingPopen.calls.append(("wait", timeout))
        return super().wait(timeout)

    def _internal_poll(self, _deadstate=None, **kwargs):
        # `__del__` polls with `_deadstate=sys.maxsize` whenever the object
        # is collected; only the explicit calls are recorded.
        if _deadstate is None:
            TracingPopen.calls.append(("poll", _deadstate))
        return super()._internal_poll(_deadstate)


saved_popen = subprocess.Popen
subprocess.Popen = TracingPopen
try:
    r = subprocess.run([PY, "-c", "print('traced')"], capture_output=True, text=True)
finally:
    subprocess.Popen = saved_popen
print("subclass-run", r.stdout.strip(), type(r).__name__, TracingPopen.calls)
with TracingPopen([PY, "-c", "pass"]) as tp:
    pass
print("subclass-with", tp.returncode, TracingPopen.calls[-1], repr(tp).startswith("<TracingPopen: returncode: 0"))

saved_cp = subprocess.CompletedProcess
subprocess.CompletedProcess = MyCompleted
try:
    r = subprocess.run([PY, "-c", "pass"])
finally:
    subprocess.CompletedProcess = saved_cp
print("patched-completed-process", type(r).__name__)

# --- the GIL is released while waiting ----------------------------------------------

ticks = 0
done = False


def ticker():
    global ticks
    while not done:
        ticks += 1
        time.sleep(0.01)


t = threading.Thread(target=ticker)
t.start()
start_ticks = ticks
child("import time; time.sleep(0.5)")
waited = ticks - start_ticks
start_ticks = ticks
child("import sys, time; time.sleep(0.5); print('x' * 100000)", capture_output=True)
communicated = ticks - start_ticks
done = True
t.join()
print("gil-released", waited > 0, communicated > 0)
print("done")
