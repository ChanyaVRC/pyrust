# CPython 3.12.3 differential parity tests for issue #3961 (U45):
# Standard PEP 578 audit events from the runtime and stdlib, plus hook blocking
# semantics and zero-overhead fast path.

import ast
import ctypes
import ftplib
import gc
import io
import marshal
import os
import shutil
import smtplib
import socket
import sqlite3
import subprocess
import sys
import tempfile
import types
import urllib.request

# ---------------------------------------------------------------------------
# Controlled audit hook harness (never interferes with unrelated operations)
# ---------------------------------------------------------------------------

recorded = []
recording = False
block_event = None
block_exc_cls = PermissionError
second_hook_seen = []


def main_hook(event, args):
    if recording:
        recorded.append((event, args))
    if block_event is not None and event == block_event:
        raise block_exc_cls(f"blocked:{event}")


sys.addaudithook(main_hook)


def capture(fn):
    global recording
    recorded.clear()
    recording = True
    try:
        res = fn()
    finally:
        recording = False
    return res, list(recorded)


def expect_blocked(ev, fn, exc_cls=PermissionError):
    global block_event, block_exc_cls, recording
    recorded.clear()
    block_event = ev
    block_exc_cls = exc_cls
    recording = True
    try:
        fn()
        return ("NOT_BLOCKED", None)
    except exc_cls as e:
        return ("BLOCKED", str(e))
    finally:
        block_event = None
        block_exc_cls = PermissionError
        recording = False


# ===========================================================================
# 1. sys.addaudithook event + blocking semantics (Exception suppressed,
#    non-Exception BaseException propagates, rejected hook is NOT registered)
# ===========================================================================

class CustomBaseBlock(BaseException):
    pass


# Blocking via RuntimeError/PermissionError suppresses exception and does NOT add hook
block_event = "sys.addaudithook"
block_exc_cls = RuntimeError
recording = True
recorded.clear()
add_res = sys.addaudithook(lambda e, a: second_hook_seen.append(e))
recording = False
block_event = None
print("addhook_blocked_runtime:", add_res, [e for e, _ in recorded])

# Blocking via non-Exception BaseException propagates and does NOT add hook
status, msg = expect_blocked(
    "sys.addaudithook",
    lambda: sys.addaudithook(lambda e, a: second_hook_seen.append(e)),
    exc_cls=CustomBaseBlock,
)
print("addhook_blocked_base:", status, msg)

# Verify rejected hooks were never registered
sys.audit("test3961.verify_not_added")
print("rejected_hooks_seen:", second_hook_seen)

# Normal addaudithook emits ("sys.addaudithook", ()) to existing hook
_, evs = capture(lambda: sys.addaudithook(lambda e, a: second_hook_seen.append(e) if e == "test3961.ping" else None))
print("addhook_allowed:", [(e, a) for e, a in evs if e == "sys.addaudithook"])
sys.audit("test3961.ping")
print("second_hook_ping:", second_hook_seen)


# ===========================================================================
# 2. compile, exec, eval (str, bytes, AST, code object)
# ===========================================================================

c_str, evs = capture(lambda: compile("1 + 2", "<x>", "eval"))
print("compile_str:", [(e, a) for e, a in evs if e == "compile"])

c_bytes, evs = capture(lambda: compile(b"3 + 4", "<b_x>", "eval"))
print("compile_bytes:", [(e, a) for e, a in evs if e == "compile"])

tree = ast.parse("5 + 6", mode="eval")
c_ast, evs = capture(lambda: compile(tree, "<ast>", "eval"))
print(
    "compile_ast:",
    [(e, a[0] is tree, a[1]) for e, a in evs if e == "compile"],
)

c_only_ast, evs = capture(lambda: compile("7 + 8", "<only_ast>", "eval", ast.PyCF_ONLY_AST))
print("compile_only_ast:", [(e, a) for e, a in evs if e == "compile"])

ns = {}
_, evs = capture(lambda: exec("z = 10", ns))
print(
    "exec_str:",
    [(e, a if e == "compile" else (type(a[0]).__name__, a[0].co_filename)) for e, a in evs if e in ("compile", "exec")],
    ns.get("z"),
)

c_exec = compile("w = 20", "<c_exec>", "exec")
ns2 = {}
_, evs = capture(lambda: exec(c_exec, ns2))
print(
    "exec_code:",
    [(e, a[0] is c_exec) for e, a in evs if e in ("compile", "exec")],
    ns2.get("w"),
)

val, evs = capture(lambda: eval("  2 + 3", {}))
print(
    "eval_str:",
    [(e, a if e == "compile" else (type(a[0]).__name__, a[0].co_filename)) for e, a in evs if e in ("compile", "exec")],
    val,
)

val2, evs = capture(lambda: eval(c_str, {}))
print(
    "eval_code:",
    [(e, a[0] is c_str) for e, a in evs if e in ("compile", "exec")],
    val2,
)

# Blocking compile & exec aborts execution
ns_block = {}
print("block_compile:", expect_blocked("compile", lambda: compile("1+1", "<x>", "eval")))
print("block_exec_str:", expect_blocked("exec", lambda: exec("ran = True", ns_block)), "ran" in ns_block)
print("block_exec_code:", expect_blocked("exec", lambda: exec(c_exec, ns_block)), "w" in ns_block)


# ===========================================================================
# 3. code.__new__ (types.CodeType and code.replace)
# ===========================================================================

_, evs = capture(
    lambda: types.CodeType(
        c_exec.co_argcount,
        c_exec.co_posonlyargcount,
        c_exec.co_kwonlyargcount,
        c_exec.co_nlocals,
        c_exec.co_stacksize,
        c_exec.co_flags,
        c_exec.co_code,
        c_exec.co_consts,
        c_exec.co_names,
        c_exec.co_varnames,
        "<rebuilt>",
        "rebuilt_fn",
        "rebuilt_fn",
        c_exec.co_firstlineno,
        c_exec.co_linetable,
        c_exec.co_exceptiontable,
        c_exec.co_freevars,
        c_exec.co_cellvars,
    )
)
code_new_evs = [a for e, a in evs if e == "code.__new__"]
print(
    "code_new:",
    len(code_new_evs),
    type(code_new_evs[0][0]).__name__,
    code_new_evs[0][1:4],
    len(code_new_evs[0]),
)

_, evs = capture(lambda: c_exec.replace(co_name="replaced_name"))
code_rep_evs = [a for e, a in evs if e == "code.__new__"]
print("code_replace:", len(code_rep_evs), code_rep_evs[0][1], code_rep_evs[0][2], len(code_rep_evs[0]))


# ===========================================================================
# 4. builtins.id, builtins.input, object.__getattr__, object.__setattr__
# ===========================================================================

obj = object()
oid, evs = capture(lambda: id(obj))
print("builtins_id:", [(e, a == (oid,)) for e, a in evs if e == "builtins.id"])

old_in, old_out = sys.stdin, sys.stdout
try:
    sys.stdin = io.StringIO("typed_line\n")
    sys.stdout = io.StringIO()
    got, evs = capture(lambda: input("prompt> "))
finally:
    sys.stdin, sys.stdout = old_in, old_out
print("builtins_input:", got, [(e, a) for e, a in evs if e == "builtins.input"])


def sample_fn():
    return 1


_, evs = capture(lambda: sample_fn.__code__)
print("obj_getattr_code:", [(e, a[0] is sample_fn, a[1]) for e, a in evs if e == "object.__getattr__"])

code_ref = sample_fn.__code__
_, evs = capture(lambda: setattr(sample_fn, "__code__", code_ref))
print("obj_setattr_code:", [(e, a[0] is sample_fn, a[1], a[2] is code_ref) for e, a in evs if e == "object.__setattr__"])


def gen_fn():
    yield 1


g = gen_fn()
_, evs = capture(lambda: (g.gi_frame, g.gi_code))
print("obj_getattr_gen:", [(e, a[0] is g, a[1]) for e, a in evs if e == "object.__getattr__"])


async def coro_fn():
    return 1


co = coro_fn()
_, evs = capture(lambda: (co.cr_frame, co.cr_code))
co.close()
print("obj_getattr_coro:", [(e, a[0] is co, a[1]) for e, a in evs if e == "object.__getattr__"])


async def agen_fn():
    yield 1


ag = agen_fn()
_, evs = capture(lambda: (ag.ag_frame, ag.ag_code))
print("obj_getattr_agen:", [(e, a[0] is ag, a[1]) for e, a in evs if e == "object.__getattr__"])


class ClsA:
    pass


class ClsB:
    pass


inst = ClsA()
_, evs = capture(lambda: setattr(inst, "__class__", ClsB))
print("obj_setattr_class:", [(e, a[0] is inst, a[1], a[2] is ClsB) for e, a in evs if e == "object.__setattr__"])


# ===========================================================================
# 5. sys.settrace, sys.setprofile, sys.set_asyncgen_hooks, sys._getframe,
#    sys._current_frames, sys.excepthook
# ===========================================================================

_, evs = capture(lambda: (sys.settrace(None), sys.setprofile(None)))
print("sys_trace_profile:", [(e, a) for e, a in evs if e in ("sys.settrace", "sys.setprofile")])

orig_ag = sys.get_asyncgen_hooks()
_, evs = capture(lambda: sys.set_asyncgen_hooks(firstiter=None, finalizer=None))
sys.set_asyncgen_hooks(*orig_ag)
print(
    "sys_asyncgen_hooks:",
    [(e, a) for e, a in evs if e.startswith("sys.set_asyncgen_hook_")],
)

fr, evs = capture(lambda: sys._getframe())
print("sys_getframe:", [(e, a[0] is fr) for e, a in evs if e == "sys._getframe"])

_, evs = capture(lambda: sys._current_frames())
print("sys_current_frames:", [(e, a) for e, a in evs if e == "sys._current_frames"])

# sys.excepthook audit event on uncaught exception (in child process)
excepthook_probe = (
    "import sys\n"
    "def h(ev, args):\n"
    "    if ev == 'sys.excepthook':\n"
    "        print('EXCEPTHOOK_AUDIT', len(args), args[0] is sys.excepthook, args[1].__name__, str(args[2]))\n"
    "sys.addaudithook(h)\n"
    "raise ValueError('audit_boom')\n"
)
proc = subprocess.run([sys.executable, "-c", excepthook_probe], capture_output=True, text=True)
print("sys_excepthook_child:", proc.returncode != 0, proc.stdout.strip())


# ===========================================================================
# 6. gc.get_objects, gc.get_referents, gc.get_referrers & marshal
# ===========================================================================

_, evs = capture(lambda: gc.get_objects())
print("gc_get_objects_default:", [(e, a) for e, a in evs if e == "gc.get_objects"])

_, evs = capture(lambda: gc.get_objects(0))
print("gc_get_objects_0:", [(e, a) for e, a in evs if e == "gc.get_objects"])

sentinel = [1, 2, 3]
_, evs = capture(lambda: gc.get_referents(sentinel))
print("gc_get_referents:", [(e, len(a), len(a[0]), a[0][0] is sentinel) for e, a in evs if e == "gc.get_referents"])

_, evs = capture(lambda: gc.get_referrers(sentinel))
print("gc_get_referrers:", [(e, len(a), len(a[0]), a[0][0] is sentinel) for e, a in evs if e == "gc.get_referrers"])

blob, evs = capture(lambda: marshal.dumps([10, 20]))
print("marshal_dumps:", [(e, a) for e, a in evs if e == "marshal.dumps"])
loaded, evs = capture(lambda: marshal.loads(blob))
print("marshal_loads:", loaded, [(e, a == (blob,)) for e, a in evs if e == "marshal.loads"])


# ===========================================================================
# 7. import event + blocking import
# ===========================================================================

sys.modules.pop("colorsys", None)
_, evs = capture(lambda: __import__("colorsys"))
imp_evs = [
    (e, a[0], a[1], a[2] is sys.path, a[3] is sys.meta_path, a[4] is sys.path_hooks)
    for e, a in evs
    if e == "import" and a[0] == "colorsys"
]
print("import_fresh:", imp_evs)

# Cached import does NOT emit "import"
_, evs = capture(lambda: __import__("colorsys"))
print("import_cached:", [e for e, _ in evs if e == "import"])

# Blocking a fresh import aborts it
sys.modules.pop("colorsys", None)
print("block_import:", expect_blocked("import", lambda: __import__("colorsys")), "colorsys" in sys.modules)


# ===========================================================================
# 8. open / io.FileIO / os.* / shutil.copyfile + blocking side-effect checks
# ===========================================================================

td = tempfile.mkdtemp(prefix="pyrust_audit_3961_")
try:
    fp = os.path.join(td, "a.txt")
    _, evs = capture(lambda: open(fp, "w").close())
    print("open_w:", [(e, a[0] == fp, a[1], a[2]) for e, a in evs if e == "open"])

    _, evs = capture(lambda: open(fp, "rb").close())
    print("open_rb:", [(e, a[0] == fp, a[1], a[2]) for e, a in evs if e == "open"])

    _, evs = capture(lambda: io.FileIO(fp, "r").close())
    print("fileio_r:", [(e, a[0] == fp, a[1], a[2]) for e, a in evs if e == "open"])

    # Blocking open prevents file creation
    blocked_file = os.path.join(td, "should_not_exist.txt")
    print(
        "block_open:",
        expect_blocked("open", lambda: open(blocked_file, "w")),
        os.path.exists(blocked_file),
    )

    # os.open
    fd, evs = capture(lambda: os.open(fp, os.O_RDONLY))
    os.close(fd)
    print("os_open:", [(e, a[0] == fp, a[1], a[2]) for e, a in evs if e == "open"])

    # os.listdir & os.scandir
    _, evs = capture(lambda: os.listdir())
    print("os_listdir_none:", [(e, a) for e, a in evs if e == "os.listdir"])
    _, evs = capture(lambda: os.listdir(td))
    print("os_listdir_path:", [(e, a[0] == td) for e, a in evs if e == "os.listdir"])
    _, evs = capture(lambda: os.scandir(td).close())
    print("os_scandir:", [(e, a[0] == td) for e, a in evs if e == "os.scandir"])

    # os.mkdir / os.rmdir + blocking os.mkdir
    sub = os.path.join(td, "sub")
    _, evs = capture(lambda: os.mkdir(sub))
    print("os_mkdir:", [(e, a[0] == sub, a[1], a[2]) for e, a in evs if e == "os.mkdir"])
    _, evs = capture(lambda: os.rmdir(sub))
    print("os_rmdir:", [(e, a[0] == sub, a[1]) for e, a in evs if e == "os.rmdir"])

    blocked_dir = os.path.join(td, "blocked_sub")
    print(
        "block_mkdir:",
        expect_blocked("os.mkdir", lambda: os.mkdir(blocked_dir)),
        os.path.exists(blocked_dir),
    )

    # os.rename / os.replace / os.chmod / os.truncate / os.utime / os.remove / os.unlink
    fp2 = os.path.join(td, "b.txt")
    _, evs = capture(lambda: os.rename(fp, fp2))
    print("os_rename:", [(e, a[0] == fp, a[1] == fp2, a[2], a[3]) for e, a in evs if e == "os.rename"])

    fp3 = os.path.join(td, "c.txt")
    _, evs = capture(lambda: os.replace(fp2, fp3))
    print("os_replace:", [(e, a[0] == fp2, a[1] == fp3, a[2], a[3]) for e, a in evs if e == "os.rename"])

    _, evs = capture(lambda: os.chmod(fp3, 0o666))
    print("os_chmod:", [(e, a[0] == fp3, a[1], a[2]) for e, a in evs if e == "os.chmod"])

    _, evs = capture(lambda: os.truncate(fp3, 0))
    print("os_truncate:", [(e, a[0] == fp3, a[1]) for e, a in evs if e == "os.truncate"])

    _, evs = capture(lambda: os.utime(fp3, None))
    print("os_utime:", [(e, a[0] == fp3, a[1], a[2], a[3]) for e, a in evs if e == "os.utime"])

    # shutil.copyfile
    fp_copy = os.path.join(td, "copy.txt")
    _, evs = capture(lambda: shutil.copyfile(fp3, fp_copy))
    print("shutil_copyfile:", [(e, a[0] == fp3, a[1] == fp_copy) for e, a in evs if e == "shutil.copyfile"])

    _, evs = capture(lambda: os.remove(fp_copy))
    print("os_remove:", [(e, a[0] == fp_copy, a[1]) for e, a in evs if e == "os.remove"])

    _, evs = capture(lambda: os.unlink(fp3))
    print("os_unlink:", [(e, a[0] == fp3, a[1]) for e, a in evs if e == "os.remove"])

    # os.chdir
    cwd = os.getcwd()
    _, evs = capture(lambda: os.chdir(cwd))
    print("os_chdir:", [(e, a[0] == cwd) for e, a in evs if e == "os.chdir"])

    # os.putenv / os.unsetenv / os.environ
    _, evs = capture(lambda: os.putenv("PYRUST_AUDIT_3961", "val1"))
    print("os_putenv:", [(e, a) for e, a in evs if e == "os.putenv"])
    _, evs = capture(lambda: os.unsetenv("PYRUST_AUDIT_3961"))
    print("os_unsetenv:", [(e, a) for e, a in evs if e == "os.unsetenv"])

    # os.system / os.kill / os.execv (+ Windows os.spawnv / os.startfile) (blocked safely!)
    print("block_os_system:", expect_blocked("os.system", lambda: os.system("exit 0")))
    print("block_os_kill:", expect_blocked("os.kill", lambda: os.kill(999999, 0)))
    print("block_os_exec:", expect_blocked("os.exec", lambda: os.execv("nonexistent_cmd", ["nonexistent_cmd"])))
    if sys.platform == "win32":
        print("block_os_spawn:", expect_blocked("os.spawn", lambda: os.spawnv(os.P_WAIT, "nonexistent_cmd", ["nonexistent_cmd"])))
        print("block_os_startfile:", expect_blocked("os.startfile", lambda: os.startfile("nonexistent_file.txt")))

    # =======================================================================
    # 9. socket.* events
    # =======================================================================
    s_box = []

    def mk_sock():
        s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        s_box.append(s)

    _, evs = capture(mk_sock)
    sock = s_box[0]
    try:
        print(
            "socket_new:",
            [(e, a[0] is sock, a[1], a[2], a[3]) for e, a in evs if e == "socket.__new__"],
        )
        _, evs = capture(lambda: sock.bind(("127.0.0.1", 0)))
        print(
            "socket_bind:",
            [(e, a[0] is sock, a[1]) for e, a in evs if e == "socket.bind"],
        )
        sock.listen(1)
        port = sock.getsockname()[1]

        cli = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            _, evs = capture(lambda: cli.connect(("127.0.0.1", port)))
            print(
                "socket_connect:",
                [(e, a[0] is cli, a[1] == ("127.0.0.1", port)) for e, a in evs if e == "socket.connect"],
            )
        finally:
            cli.close()
    finally:
        sock.close()

    _, evs = capture(lambda: socket.gethostname())
    print("socket_gethostname:", [(e, a) for e, a in evs if e == "socket.gethostname"])

    _, evs = capture(lambda: socket.getaddrinfo("127.0.0.1", 80))
    print("socket_getaddrinfo:", [(e, a) for e, a in evs if e == "socket.getaddrinfo"])

    # =======================================================================
    # 10. subprocess.Popen, sqlite3.connect, urllib.Request, ftplib, smtplib
    # =======================================================================
    _, evs = capture(lambda: subprocess.Popen([sys.executable, "-c", "pass"]).wait())
    popen_evs = [a for e, a in evs if e == "subprocess.Popen"]
    print("subprocess_popen:", len(popen_evs), len(popen_evs[0]), popen_evs[0][2], popen_evs[0][3])
    print("block_popen:", expect_blocked("subprocess.Popen", lambda: subprocess.Popen([sys.executable, "-c", "pass"])))

    _, evs = capture(lambda: sqlite3.connect(":memory:").close())
    print(
        "sqlite3_connect:",
        [(e, a if e == "sqlite3.connect" else (type(a[0]).__name__,)) for e, a in evs if e.startswith("sqlite3.")],
    )

    print(
        "block_urllib:",
        expect_blocked("urllib.Request", lambda: urllib.request.urlopen("http://127.0.0.1:1/")),
    )
    print(
        "block_ftplib:",
        expect_blocked("ftplib.connect", lambda: ftplib.FTP().connect("127.0.0.1", 21)),
    )
    print(
        "block_smtplib:",
        expect_blocked("smtplib.connect", lambda: smtplib.SMTP().connect("127.0.0.1", 25)),
    )

    # =======================================================================
    # 11. ctypes.* events
    # =======================================================================
    _, evs = capture(lambda: ctypes.set_errno(0))
    print("ctypes_set_errno:", [(e, a) for e, a in evs if e == "ctypes.set_errno"])

    c_val = ctypes.c_int(42)
    c_addr = ctypes.addressof(c_val)
    _, evs = capture(lambda: ctypes.c_int.from_address(c_addr))
    print("ctypes_cdata:", [(e, a == (c_addr,)) for e, a in evs if e == "ctypes.cdata"])

    buf = ctypes.create_string_buffer(b"hi")
    _, evs = capture(lambda: ctypes.string_at(buf, 2))
    print("ctypes_string_at:", [(e, isinstance(a[0], int), a[1]) for e, a in evs if e == "ctypes.string_at"])

    print(
        "block_ctypes_dlopen:",
        expect_blocked("ctypes.dlopen", lambda: ctypes.CDLL("nonexistent_audit_lib_3961")),
    )
finally:
    shutil.rmtree(td)
