"""Differential CPython 3.12.3 parity tests for issue #3907 (U32):
- `os` / `nt` Windows process-spawning & exec functions (`exec*`, `spawn*`, `P_*`)
- Windows open flags & constants (`O_NOINHERIT`, `O_RANDOM`, `O_SEQUENTIAL`,
  `O_SHORT_LIVED`, `O_TEMPORARY`, `TMP_MAX`)
- Handle / FD helpers (`get_handle_inheritable`, `set_handle_inheritable`,
  `get_blocking`, `set_blocking`)
- `os.path` identity & `__name__` parity (`'ntpath'` on Windows, `'posixpath'` on POSIX)
"""

import importlib
import importlib.util
import ntpath
import os
import os.path
import posixpath
import shutil
import subprocess
import sys
import tempfile

IS_WIN = os.name == "nt"
PLAT_MOD_NAME = "ntpath" if IS_WIN else "posixpath"
PLAT_PATH_MOD = ntpath if IS_WIN else posixpath
LOW_MOD = importlib.import_module("nt" if IS_WIN else "posix")

# ── 1. `os.path` identity & `__name__` / `__spec__` parity ───────────────────
print("os.path name:", os.path.__name__)
print("os.path is plat:", os.path is PLAT_PATH_MOD)
print("sys.modules['os.path'] is plat:", sys.modules["os.path"] is PLAT_PATH_MOD)
print("os.path spec name:", os.path.__spec__.name)
print("os.path package:", repr(os.path.__package__))
print("os.path.join.__module__:", os.path.join.__module__)
print("import_module('os.path') is plat:", importlib.import_module("os.path") is PLAT_PATH_MOD)
print("find_spec('os.path') is spec:", importlib.util.find_spec("os.path") is os.path.__spec__)
print("reload(os.path) is plat:", importlib.reload(os.path) is PLAT_PATH_MOD)

# ── 2. `P_*` constants ───────────────────────────────────────────────────────
print("P_WAIT/NOWAIT/NOWAITO:", os.P_WAIT, os.P_NOWAIT, os.P_NOWAITO)
for name in ("P_WAIT", "P_NOWAIT", "P_NOWAITO"):
    assert name in os.__all__, name

if IS_WIN:
    print("WIN P_OVERLAY/P_DETACH:", os.P_OVERLAY, os.P_DETACH)
    for name in ("P_WAIT", "P_NOWAIT", "P_NOWAITO", "P_OVERLAY", "P_DETACH"):
        assert getattr(LOW_MOD, name) == getattr(os, name), name
        assert name in os.__all__, name
else:
    print("POSIX P_OVERLAY/P_DETACH:", hasattr(os, "P_OVERLAY"), hasattr(os, "P_DETACH"))

# ── 3. Windows open flags & `TMP_MAX` ────────────────────────────────────────
if IS_WIN:
    win_consts = (
        "O_NOINHERIT",
        "O_RANDOM",
        "O_SEQUENTIAL",
        "O_SHORT_LIVED",
        "O_TEMPORARY",
        "TMP_MAX",
    )
    print("WIN O_*/TMP_MAX:", [(n, getattr(os, n)) for n in win_consts])
    for n in win_consts:
        assert getattr(LOW_MOD, n) == getattr(os, n), n
        assert n in os.__all__, n

# ── 4. Handle inheritable helpers (Windows) ──────────────────────────────────
if IS_WIN:
    import msvcrt

    assert os.get_handle_inheritable is LOW_MOD.get_handle_inheritable
    assert os.set_handle_inheritable is LOW_MOD.set_handle_inheritable
    assert "get_handle_inheritable" in os.__all__
    assert "set_handle_inheritable" in os.__all__

    r_fd, w_fd = os.pipe()
    try:
        h = msvcrt.get_osfhandle(r_fd)
        init_inh = os.get_handle_inheritable(h)
        os.set_handle_inheritable(h, True)
        after_true = (os.get_handle_inheritable(h), os.get_inheritable(r_fd))
        os.set_handle_inheritable(h, False)
        after_false = (os.get_handle_inheritable(h), os.get_inheritable(r_fd))
        print("handle_inheritable:", init_inh, after_true, after_false)
    finally:
        os.close(r_fd)
        os.close(w_fd)

    for label, fn in [
        ("zero", lambda: os.get_handle_inheritable(0)),
        ("huge", lambda: os.get_handle_inheritable(1 << 100)),
        ("str", lambda: os.get_handle_inheritable("bad")),
        ("set_zero", lambda: os.set_handle_inheritable(0, True)),
    ]:
        try:
            fn()
            print("handle_err", label, "NO_ERROR")
        except Exception as exc:
            print("handle_err", label, type(exc).__name__)
else:
    print(
        "POSIX handle_inheritable:",
        hasattr(os, "get_handle_inheritable"),
        hasattr(os, "set_handle_inheritable"),
    )

# ── 5. `get_blocking` / `set_blocking` (Windows & POSIX) ─────────────────────
assert os.get_blocking is LOW_MOD.get_blocking
assert os.set_blocking is LOW_MOD.set_blocking
assert "get_blocking" in os.__all__
assert "set_blocking" in os.__all__

r_fd, w_fd = os.pipe()
try:
    b0 = os.get_blocking(r_fd)
    os.set_blocking(r_fd, False)
    b1 = os.get_blocking(r_fd)
    try:
        os.read(r_fd, 8)
        nb_err = "NO_ERROR"
    except BlockingIOError:
        nb_err = "BlockingIOError"
    os.write(w_fd, b"ping")
    data = os.read(r_fd, 8)
    os.set_blocking(r_fd, True)
    b2 = os.get_blocking(r_fd)
    print("blocking_pipe:", b0, b1, nb_err, data, b2)
finally:
    os.close(r_fd)
    os.close(w_fd)

try:
    os.get_blocking(99999)
    print("bad_fd_blocking: NO_ERROR")
except OSError as exc:
    print("bad_fd_blocking:", type(exc).__name__, exc.errno)

# ── 6. `exec*` and `spawn*` surface & functional tests ───────────────────────
EXEC_ALL = ("execv", "execve", "execl", "execle", "execlp", "execlpe", "execvp", "execvpe")
for n in EXEC_ALL:
    assert hasattr(os, n) and callable(getattr(os, n)), n
    assert n in os.__all__, n
assert os.execv is LOW_MOD.execv
assert os.execve is LOW_MOD.execve

SPAWN_COMMON = ("spawnv", "spawnve", "spawnl", "spawnle")
SPAWN_POSIX_ONLY = ("spawnvp", "spawnvpe", "spawnlp", "spawnlpe")
for n in SPAWN_COMMON:
    assert hasattr(os, n) and callable(getattr(os, n)), n
    assert n in os.__all__, n
if IS_WIN:
    assert os.spawnv is LOW_MOD.spawnv
    assert os.spawnve is LOW_MOD.spawnve
    for n in SPAWN_POSIX_ONLY:
        assert not hasattr(os, n), n
        assert n not in os.__all__, n
else:
    for n in SPAWN_POSIX_ONLY:
        assert hasattr(os, n) and callable(getattr(os, n)), n
        assert n in os.__all__, n
print("surface_ok:", True)

tmpdir = tempfile.mkdtemp(prefix="pyrust_3907_")
try:
    if IS_WIN:
        otemp_path = os.path.join(tmpdir, "otemp.bin")
        fd = os.open(otemp_path, os.O_CREAT | os.O_RDWR | os.O_TEMPORARY | os.O_NOINHERIT)
        exists_open = os.path.exists(otemp_path)
        inh_open = os.get_inheritable(fd)
        os.write(fd, b"xyz")
        os.close(fd)
        exists_closed = os.path.exists(otemp_path)
        print("O_TEMPORARY:", exists_open, inh_open, exists_closed)

        ohints_path = os.path.join(tmpdir, "ohints.bin")
        fd2 = os.open(
            ohints_path,
            os.O_CREAT | os.O_RDWR | os.O_RANDOM | os.O_SEQUENTIAL | os.O_SHORT_LIVED,
        )
        os.write(fd2, b"abc")
        os.lseek(fd2, 0, os.SEEK_SET)
        got = os.read(fd2, 10)
        os.close(fd2)
        print("O_HINTS:", got)

    helper = os.path.join(tmpdir, "child_helper.py")
    with open(helper, "w", encoding="utf-8") as f:
        f.write(
            "import os, sys\n"
            "code = int(sys.argv[1]) if len(sys.argv) > 1 else 0\n"
            "tag = os.environ.get('PYRUST_3907_TAG', 'NONE')\n"
            "if len(sys.argv) > 2 and sys.argv[2] == 'print':\n"
            "    print(f'CHILD:{code}:{tag}', flush=True)\n"
            "sys.exit(code)\n"
        )

    # spawnv P_WAIT
    rc0 = os.spawnv(os.P_WAIT, sys.executable, [sys.executable, helper, "0"])
    rc7 = os.spawnv(os.P_WAIT, sys.executable, [sys.executable, helper, "7"])
    print("spawnv P_WAIT:", rc0, rc7)

    # spawnv P_NOWAIT + waitpid
    proc_id = os.spawnv(os.P_NOWAIT, sys.executable, [sys.executable, helper, "9"])
    wpid, wstatus = os.waitpid(proc_id, 0)
    print("spawnv P_NOWAIT:", wpid == proc_id, os.waitstatus_to_exitcode(wstatus))

    # spawnl P_WAIT
    rc3 = os.spawnl(os.P_WAIT, sys.executable, sys.executable, helper, "3")
    print("spawnl P_WAIT:", rc3)

    # spawnve / spawnle P_WAIT with custom env checking output via marker file
    marker = os.path.join(tmpdir, "env_check.py")
    with open(marker, "w", encoding="utf-8") as f:
        f.write(
            "import os, sys\n"
            "sys.exit(0 if os.environ.get('PYRUST_3907_TAG') == 'custom42' else 5)\n"
        )
    # Ensure hidden per-drive CWD env var (`=C:`) is populated so CPython
    # 3.12.3's UCRT `_wspawnve`/`_wexecve` does not crash under IDE/CI runners.
    if IS_WIN:
        os.chdir(os.getcwd())

    env = {
        k: os.environ[k]
        for k in ("SYSTEMROOT", "COMSPEC", "PATH", "TEMP", "TMP")
        if k in os.environ
    }
    env["PYRUST_3907_TAG"] = "custom42"
    rc_ve = os.spawnve(os.P_WAIT, sys.executable, [sys.executable, marker], env)
    rc_le = os.spawnle(os.P_WAIT, sys.executable, sys.executable, marker, env)
    print("spawnve/spawnle:", rc_ve, rc_le)

    if not IS_WIN:
        exe_dir, exe_name = os.path.split(sys.executable)
        vp_env = dict(env)
        vp_env["PATH"] = exe_dir + os.pathsep + vp_env.get("PATH", "")
        rc_vpe = os.spawnvpe(os.P_WAIT, exe_name, [exe_name, marker], vp_env)
        rc_lpe = os.spawnlpe(os.P_WAIT, exe_name, exe_name, marker, vp_env)
        print("posix spawnvpe/spawnlpe:", rc_vpe, rc_lpe)

    # Error validation for spawnv / spawnve / execve
    for label, fn in [
        ("empty_args", lambda: os.spawnv(os.P_WAIT, sys.executable, [])),
        ("empty_argv0", lambda: os.spawnv(os.P_WAIT, sys.executable, [""])),
        ("nonseq_args", lambda: os.spawnv(os.P_WAIT, sys.executable, "abc")),
        ("bad_env_key_spawnve", lambda: os.spawnve(os.P_WAIT, sys.executable, [sys.executable], {"A=B": "1"})),
        ("bad_env_key_execve", lambda: os.execve(sys.executable, [sys.executable], {"A=B": "1"})),
    ]:
        try:
            res = fn()
            print("spawn_err", label, "RET", res)
        except Exception as exc:
            print("spawn_err", label, type(exc).__name__)

    if IS_WIN:
        try:
            os.spawnv(99, sys.executable, [sys.executable])
            print("win_bad_mode: NO_ERROR")
        except OSError as exc:
            print("win_bad_mode:", type(exc).__name__, exc.errno)

    # exec* in subprocesses (verify stdout + custom env)
    runner = os.path.join(tmpdir, "exec_runner.py")
    with open(runner, "w", encoding="utf-8") as f:
        f.write(
            "import os, sys\n"
            "if os.name == 'nt':\n"
            "    os.chdir(os.getcwd())\n"
            "kind, helper = sys.argv[1], sys.argv[2]\n"
            "env = {k: os.environ[k] for k in ('SYSTEMROOT', 'COMSPEC', 'TEMP', 'TMP') if k in os.environ}\n"
            "env['PYRUST_3907_TAG'] = 'exec_env'\n"
            "exe_dir, exe_name = os.path.split(sys.executable)\n"
            "env['PATH'] = exe_dir + os.pathsep + os.environ.get('PATH', '')\n"
            "if kind == 'execv':\n"
            "    os.execv(sys.executable, [sys.executable, helper, '0', 'print'])\n"
            "elif kind == 'execve':\n"
            "    os.execve(sys.executable, [sys.executable, helper, '0', 'print'], env)\n"
            "elif kind == 'execl':\n"
            "    os.execl(sys.executable, sys.executable, helper, '0', 'print')\n"
            "elif kind == 'execle':\n"
            "    os.execle(sys.executable, sys.executable, helper, '0', 'print', env)\n"
            "elif kind == 'execvp':\n"
            "    os.environ['PATH'] = env['PATH']\n"
            "    os.execvp(exe_name, [exe_name, helper, '0', 'print'])\n"
            "elif kind == 'execvpe':\n"
            "    os.execvpe(exe_name, [exe_name, helper, '0', 'print'], env)\n"
            "elif kind == 'execlp':\n"
            "    os.environ['PATH'] = env['PATH']\n"
            "    os.execlp(exe_name, exe_name, helper, '0', 'print')\n"
            "elif kind == 'execlpe':\n"
            "    os.execlpe(exe_name, exe_name, helper, '0', 'print', env)\n"
        )

    for kind in EXEC_ALL:
        proc = subprocess.run(
            [sys.executable, runner, kind, helper],
            capture_output=True,
            text=True,
            check=False,
        )
        print("exec_subproc", kind, proc.returncode, proc.stdout.strip())
finally:
    shutil.rmtree(tmpdir, ignore_errors=True)
