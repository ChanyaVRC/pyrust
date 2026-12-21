# Parity fixture for ChanyaVRC/pyrust#4271 (T12):
# errno constants & errorcode completeness, OSError subclass mapping,
# BlockingIOError.characters_written, os.strerror, Windows winerror mapping,
# filename/filename2 formatting, and pickle protocols 0..=5 round-trip.

import builtins
import errno
import os
import pickle
import sys

IS_WIN = sys.platform == "win32"


def show_exc(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as exc:  # noqa: BLE001
        print(label, "->", type(exc).__name__, str(exc))


def show_exc_type(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as exc:  # noqa: BLE001
        print(label, "->", type(exc).__name__)


# 1. Per-host errno.errorcode completeness & E*/WSA* cross-check ---------------
print("== 1. errno completeness ==")
int_attrs = sorted((k, v) for k, v in vars(errno).items() if isinstance(v, int) and not isinstance(v, bool))
errcode_items = sorted(errno.errorcode.items())
print("errorcode type/len:", type(errno.errorcode).__name__, len(errcode_items))
print("int_attrs len:", len(int_attrs))
print("errorcode items:", errcode_items)
print("int_attrs items:", int_attrs)
print("errorcode roundtrip:", all(isinstance(c, int) and isinstance(n, str) and getattr(errno, n) == c for c, n in errcode_items))
print("all int attrs in errorcode:", all((k.startswith("E") or k.startswith("WSA")) and v in errno.errorcode for k, v in int_attrs))
for alias_code in (errno.EAGAIN, errno.EWOULDBLOCK, errno.EDEADLK, errno.EOPNOTSUPP, errno.ENOTSUP):
    print("canonical", alias_code, "->", errno.errorcode[alias_code])

# 2. OSError subclass hierarchy & aliases --------------------------------------
print("== 2. OSError hierarchy ==")
print("aliases:", IOError is OSError, EnvironmentError is OSError)
print("WindowsError:", builtins.WindowsError is OSError if IS_WIN else not hasattr(builtins, "WindowsError"))
subclasses = [
    BlockingIOError, ChildProcessError, ConnectionError, BrokenPipeError,
    ConnectionAbortedError, ConnectionRefusedError, ConnectionResetError,
    FileExistsError, FileNotFoundError, InterruptedError, IsADirectoryError,
    NotADirectoryError, PermissionError, ProcessLookupError, TimeoutError,
]
print("hierarchy:", [(c.__name__, issubclass(c, OSError), issubclass(c, ConnectionError)) for c in subclasses])

# 3. OSError(errno.X, msg) -> exact subclass mapping ---------------------------
print("== 3. OSError subclass mapping ==")
mapped_pairs, unmapped_count = [], 0
for name, code in int_attrs:
    exc = OSError(code, "msg")
    cls_name = type(exc).__name__
    if cls_name != "OSError":
        mapped_pairs.append((name, cls_name, exc.errno == code, exc.strerror == "msg"))
    else:
        unmapped_count += 1
print("mapped:", mapped_pairs)
print("unmapped count:", unmapped_count)

for group, names in [
    ("PermissionError", ("EACCES", "EPERM")),
    ("BlockingIOError", ("EAGAIN", "EWOULDBLOCK", "EALREADY", "EINPROGRESS")),
    ("BrokenPipeError", ("EPIPE", "ESHUTDOWN")),
]:
    print(group, [(n, type(OSError(getattr(errno, n), "m")).__name__) for n in names])

for code in (0, -1, -999, 999999, errno.EINVAL, errno.ENOMEM):
    e = OSError(code, "plain")
    print("unmapped", code, type(e).__name__, e.errno, e.strerror)


class MyInt(int):
    pass


class Idx:
    def __init__(self, v):
        self.v = v

    def __index__(self):
        return self.v

    def __repr__(self):
        return f"Idx({self.v})"


class CustomOSError(OSError):
    pass


for label, obj in [
    ("0-arg", OSError()),
    ("1-arg-str", OSError("only")),
    ("1-arg-enoent", OSError(errno.ENOENT)),
    ("6-arg", OSError(1, 2, 3, 4, 5, 6)),
    ("bool-true", OSError(True, "perm")),
    ("int-sub", OSError(MyInt(errno.ENOENT), "sub")),
    ("index-only", OSError(Idx(errno.ENOENT), "idx")),
    ("explicit-sub", PermissionError(errno.ENOENT, "keep")),
    ("custom-sub", CustomOSError(errno.ENOENT, "custom")),
]:
    print(label, type(obj).__name__, obj.args, obj.errno, obj.strerror)

# 4. BlockingIOError & characters_written --------------------------------------
print("== 4. BlockingIOError ==")
for label, obj in [
    ("bio-0", BlockingIOError()),
    ("bio-2", BlockingIOError(errno.EAGAIN, "again")),
    ("bio-cw", BlockingIOError(errno.EAGAIN, "again", 42)),
    ("bio-cw0", BlockingIOError(errno.EAGAIN, "again", 0)),
    ("bio-cw-neg1", BlockingIOError(errno.EAGAIN, "again", -1)),
    ("os-remap-cw", OSError(errno.EAGAIN, "again", 19)),
    ("bio-fname", BlockingIOError(errno.EAGAIN, "again", "pipe.sock")),
]:
    cw = getattr(obj, "characters_written", "<UNSET>")
    print(label, type(obj).__name__, obj.args, obj.filename, cw, str(obj), repr(obj))

bio_mut = BlockingIOError(errno.EAGAIN, "again", 5)
bio_mut.characters_written = 12
print("bio-mut set:", bio_mut.characters_written)
del bio_mut.characters_written
print("bio-mut del:", hasattr(bio_mut, "characters_written"))

# 5. os.strerror parity & edge cases -------------------------------------------
print("== 5. os.strerror ==")
for name in (
    "EPERM", "ENOENT", "ESRCH", "EINTR", "EBADF", "ECHILD", "EAGAIN", "ENOMEM",
    "EACCES", "EEXIST", "ENOTDIR", "EISDIR", "EINVAL", "EPIPE", "ERANGE",
    "ENOSYS", "ENAMETOOLONG", "ENOTEMPTY",
):
    print("strerror", name, repr(os.strerror(getattr(errno, name))))

for code in (0, -1, -999, 9999, 2**31 - 1, -(2**31)):
    print("strerror edge", code, repr(os.strerror(code)))

print("strerror coercions:", os.strerror(False), os.strerror(True), os.strerror(MyInt(errno.ENOENT)), os.strerror(Idx(errno.ENOENT)))
show_exc("strerror(2**31)", lambda: os.strerror(2**31))
show_exc("strerror(-2**31-1)", lambda: os.strerror(-(2**31) - 1))
show_exc("strerror(2**100)", lambda: os.strerror(2**100))
show_exc("strerror(Idx(2**31))", lambda: os.strerror(Idx(2**31)))
show_exc("strerror(2.0)", lambda: os.strerror(2.0))
show_exc("strerror('2')", lambda: os.strerror("2"))
show_exc("strerror(None)", lambda: os.strerror(None))
show_exc_type("strerror()", lambda: os.strerror())
show_exc_type("strerror(1, 2)", lambda: os.strerror(1, 2))
show_exc_type("strerror(code=2)", lambda: os.strerror(code=2))

# 6. filename, filename2, str(), repr(), args & mutation -----------------------
print("== 6. filename & formatting ==")
for label, obj in [
    ("fn-str", OSError(errno.ENOENT, "no file", "src.txt")),
    ("fn-bytes", OSError(errno.ENOENT, "no file", b"src.bin")),
    ("fn2-str", OSError(errno.ENOENT, "no file", "src.txt", None, "dst.txt")),
    ("fn2-bytes", OSError(errno.ENOENT, "no file", b"a.bin", None, b"b.bin")),
    ("fn-none-drops-fn2", OSError(errno.ENOENT, "no file", None, None, "ignored.txt")),
]:
    print(label, type(obj).__name__, obj.args, obj.filename, obj.filename2, repr(str(obj)), repr(repr(obj)))

m = OSError(errno.ENOENT, "missing")
m.filename = "f1.txt"
m.filename2 = "f2.txt"
print("mutated fn/fn2:", str(m), m.__reduce__())
del m.errno
print("mutated del errno:", str(m))

# 7. Windows winerror -> errno mapping & 5-arg constructor ---------------------
print("== 7. platform winerror ==")
if IS_WIN:
    win_samples = [
        2, 3, 5, 6, 8, 17, 32, 80, 87, 109, 112, 145, 183, 267, 1113,
        10004, 10009, 10013, 10022, 10035, 10036, 10037,
        10053, 10054, 10058, 10060, 10061, -2147024894, -2147024891, -2147024713,
    ]
    for wc in win_samples:
        e = OSError(0, "win", "f.txt", wc, "g.txt")
        print("winmap", wc, type(e).__name__, e.errno, e.winerror, e.filename, e.filename2, str(e))
    for label, obj in [
        ("win-nofn", OSError(0, "win", None, 2)),
        ("win-none-fn2", OSError(0, "win", None, 2, "drop.txt")),
        ("win-str", OSError(errno.ENOENT, "win", "f.txt", "raw")),
        ("win-bool", OSError(0, "win", None, True)),
    ]:
        print(label, type(obj).__name__, obj.args, obj.errno, obj.winerror, obj.filename, obj.filename2, str(obj))
    show_exc("win-overflow-hresult", lambda: OSError(0, "win", None, 0x80070002))
    show_exc("win-overflow-big", lambda: OSError(0, "win", None, 1 << 40))
else:
    print("unix no winerror attr:", not hasattr(OSError(errno.ENOENT, "msg"), "winerror"))
    print("unix no WSA:", not hasattr(errno, "WSAEWOULDBLOCK"))

# 8. pickle round-trip across protocols 0..=5 & __reduce__ ---------------------
print("== 8. pickle roundtrip ==")
e_extra = OSError(errno.ENOENT, "extra", "one.txt")
e_extra.tag = ("k", 7)
e_wide_fn = OSError(errno.ENOENT, "wide", None, 2 if IS_WIN else None)
e_wide_fn.filename = "attached.txt"

pickle_cases = [
    ("plain0", OSError()),
    ("plain1", OSError("single")),
    ("inval", OSError(errno.EINVAL, "bad arg")),
    ("fn1", OSError(errno.ENOENT, "missing", "a.txt")),
    ("fn2", OSError(errno.ENOENT, "rename", "a.txt", None, "b.txt")),
    ("fn2-bytes", OSError(errno.EACCES, "denied", b"x", None, b"y")),
    ("connref", OSError(errno.ECONNREFUSED, "refused")),
    ("bio-cw", BlockingIOError(errno.EAGAIN, "blocked", 23)),
    ("extra-dict", e_extra),
    ("wide-attached-fn", e_wide_fn),
]
if IS_WIN:
    pickle_cases.extend([
        ("win-nofn", OSError(0, "wmsg", None, 2)),
        ("win-fn2", OSError(0, "wmsg", "a.txt", 2, "b.txt")),
    ])

for label, orig in pickle_cases:
    print("reduce", label, orig.__reduce__())
    for proto in range(6):
        r = pickle.loads(pickle.dumps(orig, protocol=proto))
        snap = (
            type(r).__name__, r.args, r.errno, r.strerror, r.filename, r.filename2,
            getattr(r, "characters_written", "<UNSET>"),
            getattr(r, "winerror", "<UNSET>"), r.__dict__, str(r), repr(r),
        )
        if proto == 0:
            first_snap = snap
        elif snap != first_snap:
            print("MISMATCH", label, proto, snap, "!=", first_snap)
    print("pickled", label, first_snap)
