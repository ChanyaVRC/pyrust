# CPython 3.12 parity for the native `tempfile` port (issue #3529): the module
# surface, name/type inference, the `tempdir` cache, `mkstemp` / `mkdtemp` /
# `mktemp`, `_TemporaryFileWrapper` delegation, `NamedTemporaryFile`
# (`delete` / `delete_on_close`), `TemporaryFile`, `SpooledTemporaryFile`
# rollover and `TemporaryDirectory` cleanup.  Paths, fds and random names are
# never printed: only their relationships, so the output is identical on
# Windows and POSIX.

import errno
import io
import os
import pathlib
import stat
import sys
import tempfile
import warnings


def attempt(fn, *args, **kwargs):
    try:
        return ("OK", fn(*args, **kwargs))
    except Exception as e:  # noqa: BLE001 - the type is what is compared
        return (type(e).__name__, str(e))


def error_type(fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except Exception as e:  # noqa: BLE001
        return type(e).__name__
    return "no error"


print("== module surface ==")
print("all:", tempfile.__all__)
print("doc:", tempfile.__doc__.splitlines()[0])
print("TMP_MAX:", isinstance(tempfile.TMP_MAX, int) and tempfile.TMP_MAX > 0)
print("template:", tempfile.template)
print("prefix:", tempfile.gettempprefix(), tempfile.gettempprefixb())
print("tempdir starts None:", tempfile.tempdir is None)
print("TemporaryFile is Named:", tempfile.TemporaryFile is tempfile.NamedTemporaryFile,
      os.name != "posix")
print("names:", [n for n in ("_infer_return_type", "_sanitize_params", "_RandomNameSequence",
                             "_candidate_tempdir_list", "_get_default_tempdir",
                             "_get_candidate_names", "_mkstemp_inner", "_exists",
                             "_resetperms", "_dont_follow_symlinks", "_gettempdir",
                             "_TemporaryFileCloser", "_TemporaryFileWrapper",
                             "_text_openflags", "_bin_openflags", "_name_sequence")
                  if hasattr(tempfile, n)])
print("openflags:", tempfile._text_openflags & os.O_EXCL != 0,
      tempfile._bin_openflags & tempfile._text_openflags == tempfile._text_openflags)
print("docs:", tempfile.mkstemp.__doc__.splitlines()[0])
print("docs:", tempfile.gettempdir.__doc__, "|", tempfile._TemporaryFileWrapper.close.__doc__.strip())
print("class docs:", tempfile.TemporaryDirectory.__doc__.splitlines()[0],
      "|", tempfile.SpooledTemporaryFile.__doc__.splitlines()[0])
for cls in (tempfile._RandomNameSequence, tempfile._TemporaryFileCloser,
            tempfile._TemporaryFileWrapper, tempfile.SpooledTemporaryFile,
            tempfile.TemporaryDirectory):
    print("class:", cls.__module__, cls.__qualname__)
print("spooled is IOBase:", issubclass(tempfile.SpooledTemporaryFile, io.IOBase))
print("generic:", tempfile.TemporaryDirectory[str], tempfile.SpooledTemporaryFile[bytes])

print("== _infer_return_type / _sanitize_params ==")
print(tempfile._infer_return_type("a", None, "b"), tempfile._infer_return_type(b"a", None))
print(tempfile._infer_return_type(), tempfile._infer_return_type(pathlib.PurePath("x")))
print(attempt(tempfile._infer_return_type, "a", b"b"))
print(attempt(tempfile._infer_return_type, b"a", pathlib.PurePath("x")))
print(tempfile._sanitize_params(None, None, "somedir"))
print(tempfile._sanitize_params(b"p", None, b"somedir"))
print(tempfile._sanitize_params("p", ".s", pathlib.PurePath("d"))[:2])

print("== _RandomNameSequence ==")
seq = tempfile._RandomNameSequence()
print("characters:", tempfile._RandomNameSequence.characters)
print("iter is self:", iter(seq) is seq)
sample = [next(seq) for _ in range(20)]
print("names:", all(len(n) == 8 and set(n) <= set(seq.characters) for n in sample))
print("rng cached:", seq.rng is seq.rng, seq._rng_pid == os.getpid())
print("candidates shared:", tempfile._get_candidate_names() is tempfile._get_candidate_names(),
      tempfile._get_candidate_names() is tempfile._name_sequence,
      type(tempfile._name_sequence).__name__)

with tempfile.TemporaryDirectory(prefix="pyrust_tfn_") as base:
    base_b = os.fsencode(base)
    sub = os.path.join(base, "sub")
    os.mkdir(sub)

    print("== tempdir cache and override ==")
    print("dir types:", type(tempfile.gettempdir()).__name__, type(tempfile.gettempdirb()).__name__)
    print("dir cached:", tempfile.tempdir == tempfile.gettempdir(),
          tempfile.gettempdirb() == os.fsencode(tempfile.gettempdir()))
    saved = tempfile.tempdir
    tempfile.tempdir = base
    print("override:", tempfile.gettempdir() == base, tempfile.gettempdirb() == base_b,
          tempfile._gettempdir() == base)
    fd, path = tempfile.mkstemp()
    os.close(fd)
    print("override used:", os.path.dirname(path) == base)
    os.unlink(path)
    tempfile.tempdir = base_b
    print("bytes tempdir:", tempfile._infer_return_type(), tempfile.gettempdir() == base)
    fd, path = tempfile.mkstemp()
    os.close(fd)
    print("bytes default:", isinstance(path, bytes), os.path.dirname(path) == base_b)
    os.unlink(path)
    tempfile.tempdir = None
    print("reset:", tempfile.gettempdir() == saved, tempfile.tempdir == saved)
    tempfile.tempdir = saved

    old_env = os.environ.get("TMPDIR")
    os.environ["TMPDIR"] = sub
    try:
        cands = tempfile._candidate_tempdir_list()
        print("candidates:", isinstance(cands, list), cands[0] == sub,
              all(isinstance(c, str) for c in cands))
        print("default tempdir:", tempfile._get_default_tempdir() == os.path.abspath(sub))
        print("sub left empty:", os.listdir(sub))
    finally:
        if old_env is None:
            del os.environ["TMPDIR"]
        else:
            os.environ["TMPDIR"] = old_env

    print("== mkstemp ==")
    fd, path = tempfile.mkstemp(suffix=".dat", prefix="mk_", dir=base)
    print("mkstemp:", isinstance(fd, int), os.path.isabs(path), os.path.dirname(path) == base,
          os.path.basename(path).startswith("mk_"), path.endswith(".dat"))
    print("written:", os.write(fd, b"hello"), os.fstat(fd).st_size)
    os.close(fd)
    with open(path, "rb") as f:
        print("content:", f.read())
    if os.name == "posix":
        print("mode:", oct(stat.S_IMODE(os.stat(path).st_mode)))
    else:
        print("mode:", "0o600")
    os.unlink(path)
    fd, path = tempfile.mkstemp(dir=base, text=True)
    os.close(fd)
    print("text:", os.path.basename(path).startswith("tmp"), path.endswith("") and "." not in os.path.basename(path))
    os.unlink(path)
    fd, path = tempfile.mkstemp(prefix=b"b_", dir=base_b)
    os.close(fd)
    print("bytes:", isinstance(path, bytes), os.path.basename(path).startswith(b"b_"))
    os.unlink(path)
    fd, path = tempfile.mkstemp(dir=pathlib.Path(base))
    os.close(fd)
    print("pathlike:", type(path).__name__, os.path.dirname(path) == base)
    os.unlink(path)
    saved_cwd = os.getcwd()
    os.chdir(base)
    try:
        fd, path = tempfile.mkstemp(dir="sub")
        os.close(fd)
        print("relative dir -> abspath:", os.path.isabs(path), os.path.dirname(path) == sub)
        os.unlink(path)
        d = tempfile.mkdtemp(dir="sub")
        print("mkdtemp abspath:", os.path.isabs(d), os.path.dirname(d) == sub)
        os.rmdir(d)
    finally:
        os.chdir(saved_cwd)
    print("mixed:", attempt(tempfile.mkstemp, prefix=b"x", dir=base))
    missing = os.path.join(base, "missing")
    try:
        tempfile.mkstemp(dir=missing)
    except OSError as e:
        print("missing dir:", type(e).__name__, os.path.dirname(e.filename) == missing)
    print("arity:", attempt(tempfile.mkstemp, 1, 2, 3, 4, 5))
    print("keyword:", attempt(tempfile.mkstemp, bogus=1))

    print("== mkdtemp / mktemp ==")
    d = tempfile.mkdtemp(suffix="_s", prefix="d_", dir=base)
    print("mkdtemp:", os.path.isdir(d), os.path.dirname(d) == base,
          os.path.basename(d).startswith("d_"), d.endswith("_s"))
    if os.name == "posix":
        print("dir mode:", oct(stat.S_IMODE(os.stat(d).st_mode)))
    else:
        print("dir mode:", "0o700")
    os.rmdir(d)
    d = tempfile.mkdtemp(dir=base_b, prefix=b"bd_")
    print("mkdtemp bytes:", isinstance(d, bytes), os.path.isdir(d))
    os.rmdir(d)
    d = tempfile.mkdtemp(dir=pathlib.Path(base))
    print("mkdtemp pathlike:", type(d).__name__, os.path.isdir(d))
    os.rmdir(d)
    print("mkdtemp mixed:", attempt(tempfile.mkdtemp, suffix=b"x", dir=base))
    name = tempfile.mktemp(prefix="mt_", suffix=".q", dir=base)
    print("mktemp:", isinstance(name, str), not os.path.exists(name),
          os.path.basename(name).startswith("mt_"), name.endswith(".q"),
          os.path.dirname(name) == base)
    print("mktemp default dir:", os.path.dirname(tempfile.mktemp()) == tempfile.gettempdir())
    print("_exists:", tempfile._exists(base), tempfile._exists(name))

    print("== exhausted names ==")

    class Fixed:
        def __iter__(self):
            return self

        def __next__(self):
            return "same"

    saved_names, saved_max = tempfile._get_candidate_names, tempfile.TMP_MAX
    tempfile._get_candidate_names = lambda: Fixed()
    tempfile.TMP_MAX = 3
    try:
        open(os.path.join(sub, "tmpsame"), "w").close()
        for fn in (tempfile.mkstemp, tempfile.mkdtemp, tempfile.mktemp):
            try:
                fn(dir=sub)
            except FileExistsError as e:
                print(fn.__name__, "exhausted:", e.errno == errno.EEXIST, e.strerror)
        os.unlink(os.path.join(sub, "tmpsame"))
        fd, path = tempfile.mkstemp(dir=sub)
        os.close(fd)
        print("patched names used:", os.path.basename(path))
        os.unlink(path)
    finally:
        tempfile._get_candidate_names, tempfile.TMP_MAX = saved_names, saved_max

    print("== _TemporaryFileWrapper ==")
    raw = io.BytesIO(b"one\ntwo\nthree\n")
    w = tempfile._TemporaryFileWrapper(raw, "<mem>", delete=False)
    print("attrs:", sorted(vars(w)), w.name, w.file is raw)
    print("closer:", type(w._closer).__name__, w._closer.delete, w._closer.delete_on_close,
          w._closer.close_called, w._closer.cleanup_called)
    print("read:", w.read(4), w.readline())
    print("cached:", sorted(k for k in vars(w) if not k.startswith("_")))
    print("wrapped:", w.read.__name__, w.read._closer is w._closer, w.read.__wrapped__.__name__,
          callable(w.read), type(w.read).__name__)
    print("not cached:", w.closed, "closed" in vars(w), w.tell(), "tell" in vars(w))
    w.seek(0)
    lines = iter(w)
    print("iter:", type(lines).__name__, next(lines), list(lines))
    print("missing:", attempt(getattr, w, "no_such_attr")[0])
    with w as entered:
        print("enter returns wrapper:", entered is w)
    print("exit closed:", raw.closed, w._closer.close_called, w._closer.cleanup_called)
    w.close()
    print("double close ok:", raw.closed)


    class Sub(tempfile._TemporaryFileWrapper):
        def __init__(self, fp):
            super().__init__(fp, "<sub>", delete=False)
            self.fp = fp

    s = Sub(io.BytesIO(b"abc"))
    print("subclass:", s.read(), s.fp is s.file, isinstance(s, tempfile._TemporaryFileWrapper))
    s.close()
    print("subclass closed:", s.closed)

    print("== NamedTemporaryFile ==")
    with tempfile.NamedTemporaryFile(prefix="ntf_", suffix=".tmp", dir=base) as f:
        name = f.name
        print("named:", type(f).__name__, os.path.isabs(name), os.path.dirname(name) == base,
              os.path.basename(name).startswith("ntf_"), name.endswith(".tmp"))
        print("exists while open:", os.path.exists(name), f.closed)
        print("write:", f.write(b"named payload"), f.tell())
        f.flush()
        f.seek(0)
        print("read:", f.read())
        print("file name:", f.file.name == name, "write" in vars(f))
        print("closer:", f._closer.delete, f._closer.delete_on_close, f._closer.name == name)
        print("fileno:", os.fstat(f.fileno()).st_size)
    print("deleted after with:", os.path.exists(name), f.closed)

    f = tempfile.NamedTemporaryFile(dir=base)
    name = f.name
    f.close()
    print("deleted on close:", os.path.exists(name), f.closed, f._closer.cleanup_called)
    f.close()

    with tempfile.NamedTemporaryFile(dir=base, delete=False) as f:
        name = f.name
        f.write(b"keep")
    print("delete=False keeps:", os.path.exists(name), f.closed)
    with open(name, "rb") as rf:
        print("kept content:", rf.read())
    os.unlink(name)

    with tempfile.NamedTemporaryFile("w+", encoding="utf-8", dir=base,
                                     delete_on_close=False) as f:
        name = f.name
        f.write("reopen me\nsecond\n")
        f.close()
        print("delete_on_close=False:", f.closed, os.path.exists(name))
        with open(name, encoding="utf-8") as rf:
            print("reopened:", rf.read().splitlines())
    print("deleted on exit:", os.path.exists(name))

    f = tempfile.NamedTemporaryFile(dir=base, delete_on_close=False)
    name = f.name
    f.close()
    print("close keeps file:", os.path.exists(name))
    f._closer.cleanup()
    print("cleanup deletes:", os.path.exists(name))

    with tempfile.NamedTemporaryFile("w+", encoding="utf-8", dir=base) as f:
        print("text:", f.write("alpha\nbeta\ngamma\n"), f.encoding, f.errors, f.mode)
        f.seek(0)
        print("lines:", list(f))
        f.seek(0)
        print("readline:", repr(f.readline()), f.readlines())
        f.seek(0)
        print("for:", [line.rstrip("\n") for line in f])

    with tempfile.NamedTemporaryFile("w+", encoding="utf-8", newline="", dir=base,
                                     delete=False) as f:
        f.write("a\r\nb\n")
        f.seek(0)
        print("newline='':", repr(f.read()))
        name = f.name
    with open(name, "rb") as rf:
        print("raw:", rf.read())
    os.unlink(name)

    with tempfile.NamedTemporaryFile(dir=base_b, prefix=b"nb_") as f:
        print("bytes name:", isinstance(f.name, bytes), os.path.basename(f.name).startswith(b"nb_"),
              f.file.name == f.name)

    with tempfile.NamedTemporaryFile(dir=pathlib.Path(base)) as f:
        print("pathlike dir:", type(f.name).__name__, os.path.dirname(f.name) == base)

    def raise_inside():
        with tempfile.NamedTemporaryFile(dir=base) as f:
            raise_inside.name = f.name
            raise KeyError("boom")

    print("exception:", attempt(raise_inside), os.path.exists(raise_inside.name))

    for kwargs in ({"mode": "z"}, {"mode": "w", "buffering": 0},
                   {"mode": "w+", "encoding": "no-such-codec"},
                   {"mode": "wb", "encoding": "utf-8"}, {"mode": 5}):
        print("bad open", sorted(kwargs), error_type(tempfile.NamedTemporaryFile, dir=sub, **kwargs),
              os.listdir(sub))
    print("bad keyword:", attempt(tempfile.NamedTemporaryFile, bogus=1))

    print("== TemporaryFile ==")
    with tempfile.TemporaryFile(dir=sub) as tf:
        print("tf:", tf.write(b"abc123"), tf.tell())
        tf.seek(0)
        print("tf read:", tf.read(), tf.seek(2), tf.read(2), tf.read())
        print("tf truncate:", tf.truncate(3), tf.seek(0), tf.read())
        print("tf flags:", tf.readable(), tf.writable(), tf.seekable(), tf.isatty(), tf.closed)
        tf.flush()
        print("tf fstat:", os.fstat(tf.fileno()).st_size)
        print("tf name:", isinstance(tf.name, (int, str)))
    print("tf closed:", tf.closed, os.listdir(sub))

    with tempfile.TemporaryFile("w+", encoding="utf-8", dir=sub) as tf:
        tf.write("x\ny\n")
        tf.seek(0)
        print("tf text:", list(tf), tf.encoding)
    print("tf text gone:", os.listdir(sub))
    print("tf mixed:", attempt(tempfile.TemporaryFile, prefix=b"x", dir=sub)[0])

    print("== SpooledTemporaryFile ==")
    sp = tempfile.SpooledTemporaryFile(max_size=10, dir=sub)
    print("args:", list(sp._TemporaryFileArgs))
    print("fresh:", sp._rolled, type(sp._file).__name__, sp.mode, sp.name, sp.closed,
          isinstance(sp, io.IOBase))
    print("encoding:", attempt(getattr, sp, "encoding")[0], attempt(getattr, sp, "newlines")[0])
    print("write:", sp.write(b"12345"), sp.tell(), sp._rolled)
    sp.seek(0)
    print("read:", sp.read(), sp.readable(), sp.writable(), sp.seekable(), sp.isatty())
    sp.seek(2)
    print("read1:", sp.read1(2), sp.read())
    buf = bytearray(3)
    sp.seek(0)
    print("readinto:", sp.readinto(buf), bytes(buf))
    sp.seek(5)
    print("write past max:", sp.write(b"678901"), sp._rolled, sp.tell(),
          hasattr(sp, "_TemporaryFileArgs"), os.listdir(sub) == [] or os.name == "nt")
    sp.seek(0)
    print("rolled read:", sp.read(), isinstance(sp.name, (int, str)))
    print("rolled fileno:", os.fstat(sp.fileno()).st_size)
    sp.rollover()
    print("rollover again:", sp._rolled)
    with sp:
        pass
    print("closed:", sp.closed, attempt(sp.__enter__))
    print("sub empty:", os.listdir(sub))

    with tempfile.SpooledTemporaryFile(max_size=100, dir=sub) as sp:
        sp.write(b"keep in memory")
        print("fileno rolls:", sp._rolled, isinstance(sp.fileno(), int), sp._rolled)
        sp.seek(0)
        print("after fileno:", sp.read())

    with tempfile.SpooledTemporaryFile(dir=sub) as sp:
        sp.write(b"x" * 1000)
        print("max_size=0 never rolls:", sp._rolled)

    with tempfile.SpooledTemporaryFile(max_size=50, mode="w+", encoding="utf-8",
                                       dir=sub) as sp:
        print("text fresh:", type(sp._file).__name__, sp.encoding, sp.errors, sp.mode,
              sp.newlines, sp.name)
        print("text write:", sp.write("hello\nworld\n"), sp.tell(), sp._rolled)
        sp.seek(0)
        print("text read:", repr(sp.read()), repr(sp.newlines))
        sp.seek(0)
        print("text lines:", sp.readline(), sp.readlines())
        sp.seek(0)
        print("text iter:", list(sp))
        sp.seek(0)
        print("text next:", repr(next(sp)))
        sp.seek(0, 2)
        sp.rollover()
        print("text rolled:", sp._rolled, sp.mode, sp.encoding, sp.errors, sp.tell() > 0)
        sp.write("tail")
        sp.seek(0)
        print("text after rollover:", repr(sp.read()))

    with tempfile.SpooledTemporaryFile(max_size=8, mode="w+", encoding="utf-8",
                                       dir=sub) as sp:
        sp.write("abc")
        print("text below:", sp._rolled)
        sp.writelines(["defg", "hijk"])
        print("text writelines rolls:", sp._rolled)
        sp.seek(0)
        print("text content:", sp.read())

    with tempfile.SpooledTemporaryFile(max_size=5, dir=sub) as sp:
        print("truncate none:", sp.truncate(), sp._rolled)
        print("truncate 5:", sp.truncate(5), sp._rolled)
        print("truncate 6:", sp.truncate(6), sp._rolled)
        sp.seek(0)
        print("truncated:", sp.read())

    sp = tempfile.SpooledTemporaryFile(mode="w+", encoding="utf-8", newline="", dir=sub)
    sp.write("a\r\nb")
    sp.seek(0)
    print("text newline='':", repr(sp.read()), sp.tell())
    raw = sp.detach()
    print("detach:", type(raw).__name__, raw.getvalue())
    # The detached wrapper can no longer be closed; give the spooled file a
    # closable stand-in.
    sp._file = io.BytesIO()
    sp.close()
    print("arity:", attempt(sp.tell, 1)[0], attempt(sp.read, size=1)[0])

    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")

        def leak_spooled():
            leaked = tempfile.SpooledTemporaryFile(dir=sub)
            leaked.write(b"leak")

        leak_spooled()
    print("unclosed warning:", [(w.category.__name__, str(w.message)[:len("Unclosed file")])
                                for w in caught])
    print("sub still empty:", os.listdir(sub))

    print("== TemporaryDirectory ==")
    with tempfile.TemporaryDirectory(prefix="td_", suffix="_x", dir=base) as d:
        print("td:", isinstance(d, str), os.path.isdir(d), os.path.dirname(d) == base,
              os.path.basename(d).startswith("td_"), d.endswith("_x"))
        nested = os.path.join(d, "a", "b")
        os.makedirs(nested)
        with open(os.path.join(nested, "f.txt"), "w") as fp:
            fp.write("x")
    print("td cleaned:", os.path.exists(d))

    td = tempfile.TemporaryDirectory(dir=base)
    print("td attrs:", sorted(vars(td)), td._delete, td._ignore_cleanup_errors)
    print("td repr:", repr(td).startswith("<TemporaryDirectory '"), repr(td).endswith("'>"),
          repr(td) == "<TemporaryDirectory {!r}>".format(td.name))
    print("td finalizer:", td._finalizer.alive)
    print("td enter:", td.__enter__() == td.name)
    td.cleanup()
    print("td manual cleanup:", os.path.exists(td.name), td._finalizer.alive)
    td.cleanup()
    print("td double cleanup ok")

    td = tempfile.TemporaryDirectory(dir=base, delete=False)
    with td as kept:
        pass
    print("delete=False keeps:", os.path.isdir(kept))
    td.cleanup()
    print("delete=False cleanup:", os.path.exists(kept))

    td = tempfile.TemporaryDirectory(dir=pathlib.Path(base))
    print("td pathlike:", type(td.name).__name__, os.path.isdir(td.name))
    td.cleanup()
    td = tempfile.TemporaryDirectory(dir=base_b)
    print("td bytes:", isinstance(td.name, bytes), os.path.isdir(td.name))
    td.cleanup()
    print("td bytes cleaned:", os.path.exists(td.name))

    class MyTD(tempfile.TemporaryDirectory):
        pass

    mine = MyTD(dir=base)
    print("subclass repr:", repr(mine).startswith("<MyTD '"))
    mine.cleanup()

    td = tempfile.TemporaryDirectory(dir=base)
    os.rmdir(td.name)
    print("vanished:", attempt(td.cleanup))

    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")

        def leak_directory():
            leaked = tempfile.TemporaryDirectory(dir=base)
            open(os.path.join(leaked.name, "x"), "w").close()
            return leaked.name

        leaked_name = leak_directory()
    print("implicit cleanup:", os.path.exists(leaked_name),
          [(w.category.__name__, str(w.message).startswith("Implicitly cleaning up <TemporaryDirectory"))
           for w in caught])

    class FakeShutil:
        # Like `shutil.rmtree`, report the error from inside its handler.
        def __init__(self, exc):
            self.exc = exc

        def rmtree(self, path, onexc):
            try:
                raise self.exc
            except OSError as err:
                onexc(os.rmdir, path, err)
            except Exception as err:  # noqa: BLE001
                onexc(os.rmdir, path, err)

    saved_shutil = tempfile._shutil
    try:
        for exc in (OSError("boom"), FileNotFoundError("gone"), ValueError("odd")):
            for ignore in (False, True):
                tempfile._shutil = FakeShutil(exc)
                print("onexc", type(exc).__name__, ignore,
                      attempt(tempfile.TemporaryDirectory._rmtree, base, ignore_errors=ignore))
        victim = os.path.join(sub, "victim")
        open(victim, "w").close()
        # A PermissionError on a regular file resets permissions and unlinks.
        calls = []

        class Recorder:
            def rmtree(self, path, onexc):
                calls.append(os.path.basename(path))
                try:
                    raise PermissionError("locked")
                except PermissionError as err:
                    onexc(os.unlink, victim, err)

        tempfile._shutil = Recorder()
        print("onexc unlink:", attempt(tempfile.TemporaryDirectory._rmtree, sub),
              os.path.exists(victim), calls)
        tempfile._shutil = FakeShutil(PermissionError("again"))
        print("onexc repeated:", attempt(tempfile.TemporaryDirectory._rmtree, sub, repeated=True),
              attempt(tempfile.TemporaryDirectory._rmtree, sub, ignore_errors=True, repeated=True))
    finally:
        tempfile._shutil = saved_shutil

    print("td arity:", attempt(tempfile.TemporaryDirectory, 1, 2, 3, 4, 5))
    print("td keyword:", attempt(tempfile.TemporaryDirectory, bogus=1))
    print("_resetperms:", tempfile._resetperms(sub), os.path.isdir(sub))

print("base cleaned:", os.path.exists(base))
