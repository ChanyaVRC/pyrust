# CPython 3.12.3 parity for the methods and properties of `io.IOBase`,
# `io.RawIOBase`, `io.BufferedIOBase` and `io.TextIOBase` (issue #3790).
import abc
import array
import errno
import io


def show(label, f):
    try:
        result = f()
    except BaseException as exc:
        print(label, "!!", type(exc).__module__, type(exc).__qualname__, exc.args)
    else:
        print(label, "->", repr(result))


# --- ABC metaclass, registration and hierarchy ------------------------------

for cls in (io.IOBase, io.RawIOBase, io.BufferedIOBase, io.TextIOBase):
    print(cls.__name__, type(cls) is abc.ABCMeta, isinstance(cls, abc.ABCMeta),
          cls.__abstractmethods__)
print(issubclass(io.BytesIO, io.BufferedIOBase), issubclass(io.StringIO, io.TextIOBase))
print(isinstance(io.BytesIO(), io.IOBase), isinstance(io.StringIO(), io.IOBase))
print(type(io.BytesIO) is type, type(io.StringIO) is type)


class Registered:
    pass


print(io.RawIOBase.register(Registered) is Registered)
print(issubclass(Registered, io.RawIOBase), issubclass(Registered, io.IOBase),
      isinstance(Registered(), io.IOBase), issubclass(Registered, io.TextIOBase))


class Plain(io.IOBase):
    pass


print(type(Plain) is abc.ABCMeta, Plain.__abstractmethods__)
show("IOBase()", lambda: type(io.IOBase()).__name__)
show("IOBase(1)", lambda: io.IOBase(1))

# --- IOBase defaults on a bare subclass --------------------------------------

m = Plain()
show("closed", lambda: m.closed)


def set_closed():
    m.closed = True


def del_closed():
    del m.closed


show("set closed", set_closed)
show("del closed", del_closed)
for name in ("fileno", "isatty", "readable", "writable", "seekable", "tell",
             "truncate", "flush", "_checkClosed", "_checkReadable",
             "_checkWritable", "_checkSeekable"):
    show(name, getattr(m, name))
show("seek(0)", lambda: m.seek(0))
show("seek(0, 2)", lambda: m.seek(0, 2))
show("truncate(3)", lambda: m.truncate(3))
show("truncate('x')", lambda: m.truncate("x"))
show("readline", m.readline)
show("readlines", m.readlines)
show("writelines([])", lambda: m.writelines([]))
show("writelines([b'x'])", lambda: m.writelines([b"x"]))
show("iter is self", lambda: iter(m) is m)
show("next", lambda: next(m))
show("enter is self", lambda: m.__enter__() is m)
show("exit", lambda: m.__exit__(None, None, None))
show("closed after exit", lambda: m.closed)
show("dict", lambda: sorted(vars(m).items()))
for name in ("flush", "fileno", "isatty", "readable", "writable", "seekable",
             "tell", "truncate", "readlines", "_checkClosed", "_checkReadable",
             "__iter__", "__enter__", "close"):
    show("closed " + name, getattr(m, name))
show("closed writelines", lambda: m.writelines([]))
show("closed seek", lambda: m.seek(0))
show("closed exit", lambda: m.__exit__(None, None, None))
show("closed next", lambda: next(m))

# --- Argument errors ---------------------------------------------------------

p = Plain()
cases = [
    ("flush(1)", lambda: p.flush(1)),
    ("flush(a=1)", lambda: p.flush(a=1)),
    ("close(1)", lambda: p.close(1)),
    ("tell(1)", lambda: p.tell(1)),
    ("isatty(a=1)", lambda: p.isatty(a=1)),
    ("readable(1)", lambda: p.readable(1)),
    ("_checkClosed(1)", lambda: p._checkClosed(1)),
    ("_checkReadable('m')", lambda: p._checkReadable("m")),
    ("__enter__(1)", lambda: p.__enter__(1)),
    ("__exit__(a=1)", lambda: p.__exit__(a=1)),
    ("seek()", lambda: p.seek()),
    ("seek(1, 2, 3)", lambda: p.seek(1, 2, 3)),
    ("seek(offset=1)", lambda: p.seek(offset=1)),
    ("seek(1, whence=0)", lambda: p.seek(1, whence=0)),
    ("seek(1, 2, a=0)", lambda: p.seek(1, 2, a=0)),
    ("seek('x')", lambda: p.seek("x")),
    ("seek(1.5)", lambda: p.seek(1.5)),
    ("seek(2**40)", lambda: p.seek(2 ** 40)),
    ("seek(1, 'x')", lambda: p.seek(1, "x")),
    ("seek(True, False)", lambda: p.seek(True, False)),
    ("truncate(1, 2)", lambda: p.truncate(1, 2)),
    ("truncate(size=1)", lambda: p.truncate(size=1)),
    ("truncate(a=1, b=2)", lambda: p.truncate(a=1, b=2)),
    ("fileno(1)", lambda: p.fileno(1)),
    ("fileno(a=1)", lambda: p.fileno(a=1)),
    ("readline(1, 2)", lambda: p.readline(1, 2)),
    ("readline(size=1)", lambda: p.readline(size=1)),
    ("readline('x')", lambda: p.readline("x")),
    ("readline(1.5)", lambda: p.readline(1.5)),
    ("readlines(hint=1)", lambda: p.readlines(hint=1)),
    ("readlines('x')", lambda: p.readlines("x")),
    ("readlines(1, 2)", lambda: p.readlines(1, 2)),
    ("writelines()", lambda: p.writelines()),
    ("writelines(1, 2)", lambda: p.writelines(1, 2)),
    ("writelines(lines=[])", lambda: p.writelines(lines=[])),
    ("writelines(None)", lambda: p.writelines(None)),
    ("writelines(1)", lambda: p.writelines(1)),
    ("__iter__(1)", lambda: p.__iter__(1)),
    ("__next__(1)", lambda: p.__next__(1)),
    ("__iter__(a=1)", lambda: p.__iter__(a=1)),
    ("__del__(1)", lambda: p.__del__(1)),
]
for label, f in cases:
    show(label, f)
print("p still open", p.closed)

# Unbound and foreign receivers.
show("IOBase.close()", lambda: io.IOBase.close())
show("IOBase.close(1)", lambda: io.IOBase.close(1))
show("IOBase.seek()", lambda: io.IOBase.seek())
show("IOBase.readline(1)", lambda: io.IOBase.readline(1))
show("IOBase.__iter__()", lambda: io.IOBase.__iter__())
show("IOBase.__iter__(1)", lambda: io.IOBase.__iter__(1))
show("IOBase.__next__(1)", lambda: io.IOBase.__next__(1))
show("IOBase.__del__(1)", lambda: io.IOBase.__del__(1))
show("IOBase.closed.__get__(1)", lambda: io.IOBase.closed.__get__(1))
show("RawIOBase.read(1)", lambda: io.RawIOBase.read(1))
show("RawIOBase.read(BytesIO)", lambda: io.RawIOBase.read(io.BytesIO()))
show("BufferedIOBase.read(StringIO)", lambda: io.BufferedIOBase.read(io.StringIO()))
show("TextIOBase.read(BytesIO)", lambda: io.TextIOBase.read(io.BytesIO()))
show("TextIOBase.encoding.__get__(1)", lambda: io.TextIOBase.encoding.__get__(1))
show("IOBase.close(BytesIO)", lambda: io.IOBase.close(io.BytesIO()))

# --- close(), flush() and the __IOBase_closed flag ---------------------------


class FlushRaises(io.IOBase):
    def flush(self):
        print("  flush sees closed =", self.closed)
        raise KeyError("flush")


f = FlushRaises()
show("close with failing flush", f.close)
show("closed afterwards", lambda: f.closed)
show("second close", f.close)


class FlushValue(io.IOBase):
    def flush(self):
        return 42


show("close ignores flush value", lambda: FlushValue().close())


class CloseValue(io.IOBase):
    def close(self):
        return "truthy"


show("__exit__ returns close()", lambda: CloseValue().__exit__(None, None, None))


def suppressed():
    with CloseValue():
        raise KeyError("lost")
    return "suppressed"


show("with + truthy close", suppressed)

flagged = Plain()
flagged.__IOBase_closed = False
show("flag False counts as closed", lambda: flagged.closed)
show("flush on flag False", flagged.flush)
show("close on flag False", flagged.close)
show("flag unchanged", lambda: flagged.__IOBase_closed)


class ClassClosed(io.IOBase):
    closed = True


cc = ClassClosed()
show("class closed flush", cc.flush)
for name in ("isatty", "__enter__", "__iter__", "_checkClosed"):
    show("class closed " + name, getattr(cc, name))
show("class closed writelines", lambda: cc.writelines([]))
show("class closed close", cc.close)


class ClosedRaises(io.IOBase):
    @property
    def closed(self):
        raise KeyError("closed")


class ClosedMissing(io.IOBase):
    @property
    def closed(self):
        raise AttributeError("nope")


class ClosedInt(io.IOBase):
    closed = 2


class ClosedEmpty(io.IOBase):
    closed = []


show("closed raises isatty", lambda: ClosedRaises().isatty())
show("closed missing isatty", lambda: ClosedMissing().isatty())
show("closed missing iter", lambda: iter(ClosedMissing()) is not None)
show("closed 2 isatty", lambda: ClosedInt().isatty())
show("closed [] isatty", lambda: ClosedEmpty().isatty())


class Capable(io.IOBase):
    def __init__(self, value):
        self.value = value

    def readable(self):
        return self.value

    writable = seekable = readable


show("_checkReadable True", lambda: Capable(True)._checkReadable())
show("_checkReadable 1", lambda: Capable(1)._checkReadable())
show("_checkWritable 'yes'", lambda: Capable("yes")._checkWritable())
show("_checkSeekable True", lambda: Capable(True)._checkSeekable())


class SeekRecorder(io.IOBase):
    def seek(self, *args):
        print("  seek", args)
        return 17


show("tell via seek", lambda: SeekRecorder().tell())

# --- readline() --------------------------------------------------------------


class Reader(io.IOBase):
    def __init__(self, data):
        self.data = data
        self.pos = 0
        self.calls = []

    def read(self, n=-1):
        self.calls.append(n)
        chunk = self.data[self.pos:self.pos + n]
        self.pos += len(chunk)
        return chunk


r = Reader(b"ab\ncd\nef")
show("readline", r.readline)
show("read calls", lambda: r.calls)
show("readline(1)", lambda: r.readline(1))
show("readline(0)", lambda: r.readline(0))
show("readline(None)", lambda: r.readline(None))
show("readline(-5)", lambda: r.readline(-5))
show("readline at EOF", r.readline)
show("readline(True)", lambda: Reader(b"abc").readline(True))
show("readline(2**70)", lambda: Reader(b"abc").readline(2 ** 70))
show("readline(-2**70)", lambda: Reader(b"abc").readline(-2 ** 70))


class Two:
    def __index__(self):
        return 2


show("readline(Two())", lambda: Reader(b"abcdef").readline(Two()))
show("readline on str data", lambda: Reader("ab\n").readline())


class Peeker(Reader):
    def peek(self, n=0):
        self.calls.append(("peek", n))
        return self.data[self.pos:]


pk = Peeker(b"abc\ndef")
show("peek readline", pk.readline)
show("peek calls", lambda: pk.calls)
pk = Peeker(b"abc\ndef")
show("peek readline(2)", lambda: pk.readline(2))
show("peek calls", lambda: pk.calls)
pk = Peeker(b"abcdefgh\nij")
show("peek overshoot", lambda: (pk.readline(5), pk.calls))


def peeker(result):
    class P(Reader):
        def peek(self, n=0):
            return result
    return P(b"abc\n")


show("peek str", lambda: peeker("str").readline())
show("peek None", lambda: peeker(None).readline())
show("peek empty", lambda: peeker(b"").readline())
show("peek long", lambda: peeker(b"zzzzzzzzzz").readline())


def reader_returning(value):
    class R(io.IOBase):
        def read(self, n):
            return value
    return R()


for value in (bytearray(b"x\n"), memoryview(b"x\n"), None, 5, "x\n", b""):
    show("read() -> " + type(value).__name__, lambda: reader_returning(value).readline())
show("read() overshoot", lambda: reader_returning(b"xyz").readline(4))


class ReadRaises(io.IOBase):
    def read(self, n):
        raise KeyError("k")


show("read raises", lambda: ReadRaises().readline())


class Interrupted(io.IOBase):
    def __init__(self, exc):
        self.exc = exc
        self.n = 0

    def read(self, n):
        self.n += 1
        if self.n == 1:
            raise self.exc
        return b"ok\n" if self.n == 2 else b""


show("EINTR retried", lambda: Interrupted(InterruptedError(errno.EINTR, "intr")).readline())
show("OSError EINTR retried", lambda: Interrupted(OSError(errno.EINTR, "intr")).readline())
show("bare InterruptedError", lambda: Interrupted(InterruptedError()).readline())

# --- readlines() and iteration -----------------------------------------------


class Lines(io.IOBase):
    def __init__(self, lines):
        self.lines = list(lines)

    def readline(self, size=-1):
        return self.lines.pop(0) if self.lines else b""


for hint in (None, -1, 0, 1, 2, 3, 5, True, Two()):
    show("readlines(%r)" % (hint,) if not isinstance(hint, Two) else "readlines(Two())",
         lambda: Lines([b"a\n", b"bb\n", b"ccc\n"]).readlines(hint))
show("readlines str", lambda: Lines(["a\n", "bb\n"]).readlines(2))
show("list(Lines)", lambda: list(Lines([b"x\n", b"y"])))
show("for loop", lambda: [line for line in Lines(["1\n", "2\n"])])


class CustomIter(io.IOBase):
    def __iter__(self):
        return iter([b"x", b"yy", b"zzz"])


show("readlines custom iter", lambda: CustomIter().readlines())
show("readlines custom iter hint", lambda: CustomIter().readlines(2))


class IntIter(io.IOBase):
    def __iter__(self):
        return iter([1, 2])


show("readlines ints", lambda: IntIter().readlines())
show("readlines ints hint", lambda: IntIter().readlines(1))


class StopNext(io.IOBase):
    def __next__(self):
        raise StopIteration


show("readlines own __next__", lambda: StopNext().readlines())


def line_source(value):
    class L(io.IOBase):
        def readline(self, *args):
            return value
    return L()


for value in (0, [1], [], None, 5, "abc", "", object()):
    label = "next() on readline -> " + type(value).__name__ + ("" if value else " (empty)")
    show(label, lambda: next(line_source(value)))

# --- writelines() ------------------------------------------------------------


class Writer(io.IOBase):
    def __init__(self):
        self.out = []

    def write(self, data):
        print("  write", repr(data))
        self.out.append(data)
        return len(data)


def gen():
    for item in ("a", "b"):
        print("  yield", item)
        yield item


w = Writer()
show("writelines generator", lambda: w.writelines(gen()))
show("writelines list", lambda: w.writelines([b"x", "y", b"z"]))


class WriteRaises(io.IOBase):
    def write(self, data):
        raise InterruptedError


show("write raises InterruptedError", lambda: WriteRaises().writelines([b"a"]))

# --- __del__ / finalization --------------------------------------------------


class Noisy(io.IOBase):
    def close(self):
        print("  Noisy.close", sorted(vars(self).items()))
        super().close()


n = Noisy()
del n
print("after del Noisy")
n = Noisy()
n.__del__()
print("explicit __del__ ->", sorted(vars(n).items()))
del n
print("after second del")
n = Noisy()
n.close()
del n
print("after del of closed Noisy")


class CloseFails(io.IOBase):
    def close(self):
        print("  CloseFails.close raising")
        raise ValueError("boom")


c = CloseFails()
del c
print("after del CloseFails")


class NoisyRaw(io.RawIOBase):
    def close(self):
        print("  NoisyRaw.close")
        super().close()


class NoisyBytes(io.BytesIO):
    def close(self):
        print("  NoisyBytes.close")
        super().close()


class NoisyString(io.StringIO):
    def close(self):
        print("  NoisyString.close")
        super().close()


for cls in (NoisyRaw, NoisyBytes, NoisyString):
    obj = cls()
    del obj
    print("after del", cls.__name__)


class OwnDel(io.IOBase):
    def __del__(self):
        print("  OwnDel.__del__")

    def close(self):
        print("  OwnDel.close (not expected)")


o = OwnDel()
del o


class ProbedClosed(io.IOBase):
    @property
    def closed(self):
        print("  closed probed")
        return False

    def close(self):
        print("  ProbedClosed.close")


pc = ProbedClosed()
del pc
print("after del ProbedClosed")

# --- RawIOBase ---------------------------------------------------------------


class BareRaw(io.RawIOBase):
    pass


br = BareRaw()
for label, f in [
    ("read()", lambda: br.read()),
    ("read(5)", lambda: br.read(5)),
    ("read(0)", lambda: br.read(0)),
    ("read(-1)", lambda: br.read(-1)),
    ("read(None)", lambda: br.read(None)),
    ("read('x')", lambda: br.read("x")),
    ("read(1.5)", lambda: br.read(1.5)),
    ("read(size=3)", lambda: br.read(size=3)),
    ("read(1, 2)", lambda: br.read(1, 2)),
    ("read(2**70)", lambda: br.read(2 ** 70)),
    ("read(-2**70)", lambda: br.read(-2 ** 70)),
    ("readall()", lambda: br.readall()),
    ("readall(1)", lambda: br.readall(1)),
    ("readall(a=1)", lambda: br.readall(a=1)),
    ("readinto(bytearray(3))", lambda: br.readinto(bytearray(3))),
    ("readinto()", lambda: br.readinto()),
    ("readinto(1, 2)", lambda: br.readinto(1, 2)),
    ("readinto(b=1)", lambda: br.readinto(b=1)),
    ("write(b'x')", lambda: br.write(b"x")),
    ("write()", lambda: br.write()),
    ("write(b=1)", lambda: br.write(b=1)),
    ("closed", lambda: br.closed),
    ("readable", lambda: br.readable()),
]:
    show("raw " + label, f)


class MyRaw(io.RawIOBase):
    def __init__(self, data, chunk=None):
        self.data = data
        self.pos = 0
        self.chunk = chunk
        self.log = []

    def readable(self):
        return True

    def readinto(self, b):
        self.log.append((type(b).__name__, len(b)))
        n = min(len(b), len(self.data) - self.pos)
        if self.chunk:
            n = min(n, self.chunk)
        b[:n] = self.data[self.pos:self.pos + n]
        self.pos += n
        return n


raw = MyRaw(b"hello\nworld\nxyz", chunk=4)
show("MyRaw read(3)", lambda: raw.read(3))
show("MyRaw read()", lambda: raw.read())
show("MyRaw log", lambda: raw.log)
raw = MyRaw(b"hello\nworld\nxyz")
show("MyRaw readline", raw.readline)
show("MyRaw readline log", lambda: raw.log)
show("MyRaw readlines", raw.readlines)
show("MyRaw list", lambda: list(MyRaw(b"a\nb\n")))
raw = MyRaw(b"x" * 20000)
show("MyRaw readall length", lambda: len(raw.readall()))
show("MyRaw readall log", lambda: raw.log)
show("MyRaw read(0)", lambda: MyRaw(b"abc").read(0))
show("MyRaw read(True)", lambda: MyRaw(b"abc").read(True))
show("MyRaw read(Two())", lambda: MyRaw(b"abc").read(Two()))
with MyRaw(b"ctx") as stream:
    print("with MyRaw", stream.read(), stream.closed)
print("after with", stream.closed)
show("closed MyRaw read", lambda: stream.read(1))
show("closed MyRaw readline", lambda: stream.readline())
show("closed MyRaw iter", lambda: iter(stream))


def raw_returning(value, fill=b""):
    class R(io.RawIOBase):
        def readinto(self, b):
            b[:len(fill)] = fill
            return value
    return R()


show("readinto -> None", lambda: raw_returning(None).read(5))
show("readinto -> None (readall)", lambda: raw_returning(None).readall())
show("readinto -> -1", lambda: raw_returning(-1).read(3))
show("readinto -> 'x'", lambda: raw_returning("x").read(3))
show("readinto -> 1.0", lambda: raw_returning(1.0).read(3))
show("readinto -> True", lambda: raw_returning(True, b"Z").read(3))
show("readinto -> Two()", lambda: raw_returning(Two(), b"QQ").read(3))
show("readinto -> 2**70", lambda: raw_returning(2 ** 70).read(3))


def raw_reading(*results):
    class R(io.RawIOBase):
        def __init__(self):
            self.results = list(results)
            self.sizes = []

        def read(self, n=-1):
            self.sizes.append(n)
            return self.results.pop(0)
    return R()


rr = raw_reading(b"z", b"")
show("readall sizes", lambda: (rr.readall(), rr.sizes))
show("readall then None", lambda: raw_reading(b"ab", None).readall())
show("readall str", lambda: raw_reading("str").readall())
show("readall bytearray", lambda: raw_reading(bytearray(b"ab"), b"").readall())


class RawEintr(io.RawIOBase):
    def __init__(self):
        self.n = 0

    def read(self, n=-1):
        self.n += 1
        if self.n == 1:
            raise InterruptedError(errno.EINTR, "intr")
        return b"ok" if self.n == 2 else b""


show("readall retries EINTR", lambda: RawEintr().readall())

# --- BufferedIOBase ----------------------------------------------------------


class BareBuf(io.BufferedIOBase):
    pass


bb = BareBuf()
for label, f in [
    ("detach()", lambda: bb.detach()),
    ("detach(1)", lambda: bb.detach(1)),
    ("detach(a=1)", lambda: bb.detach(a=1)),
    ("read()", lambda: bb.read()),
    ("read(1)", lambda: bb.read(1)),
    ("read(True)", lambda: bb.read(True)),
    ("read(None)", lambda: bb.read(None)),
    ("read('x')", lambda: bb.read("x")),
    ("read(1, 2)", lambda: bb.read(1, 2)),
    ("read(size=1)", lambda: bb.read(size=1)),
    ("read(2**40)", lambda: bb.read(2 ** 40)),
    ("read1()", lambda: bb.read1()),
    ("read1('x')", lambda: bb.read1("x")),
    ("read1(size=1)", lambda: bb.read1(size=1)),
    ("write()", lambda: bb.write()),
    ("write(b'x')", lambda: bb.write(b"x")),
    ("write(1)", lambda: bb.write(1)),
    ("write(b'x', 2)", lambda: bb.write(b"x", 2)),
    ("write(b=b'x')", lambda: bb.write(b=b"x")),
    ("readinto(bytearray(2))", lambda: bb.readinto(bytearray(2))),
    ("readinto1(bytearray(2))", lambda: bb.readinto1(bytearray(2))),
    ("readinto()", lambda: bb.readinto()),
    ("readinto1()", lambda: bb.readinto1()),
    ("readinto(b'ab')", lambda: bb.readinto(b"ab")),
    ("readinto1(b'ab')", lambda: bb.readinto1(b"ab")),
    ("readinto(5)", lambda: bb.readinto(5)),
    ("readinto(None)", lambda: bb.readinto(None)),
    ("readinto(buffer=...)", lambda: bb.readinto(buffer=bytearray(2))),
    ("readinto(memoryview(b'abc'))", lambda: bb.readinto(memoryview(b"abc"))),
    ("readinto(bytearray(1), 2)", lambda: bb.readinto(bytearray(1), 2)),
]:
    show("buf " + label, f)


class MyBuf(io.BufferedIOBase):
    def __init__(self, data):
        self.data = data
        self.pos = 0
        self.log = []

    def readable(self):
        return True

    def read(self, n=-1):
        self.log.append(("read", n))
        if n is None or n < 0:
            n = len(self.data) - self.pos
        chunk = self.data[self.pos:self.pos + n]
        self.pos += len(chunk)
        return chunk

    def read1(self, n=-1):
        self.log.append(("read1", n))
        n = min(n if n >= 0 else 2, 2)
        chunk = self.data[self.pos:self.pos + n]
        self.pos += len(chunk)
        return chunk


mb = MyBuf(b"hello world")
target = bytearray(4)
show("MyBuf readinto", lambda: mb.readinto(target))
print("  target", target)
target = bytearray(4)
show("MyBuf readinto1", lambda: mb.readinto1(target))
print("  target", target)
arr = array.array("b", [0] * 4)
show("MyBuf readinto array", lambda: mb.readinto(arr))
print("  array", arr.tolist())
view = memoryview(bytearray(3))
show("MyBuf readinto memoryview", lambda: mb.readinto(view))
print("  view", bytes(view))
show("MyBuf readinto empty", lambda: mb.readinto(bytearray()))
show("MyBuf log", lambda: mb.log)
show("MyBuf readline", lambda: MyBuf(b"ab\ncd").readline())
show("MyBuf readlines", lambda: MyBuf(b"ab\ncd").readlines())
show("MyBuf list", lambda: list(MyBuf(b"ab\ncd")))
with MyBuf(b"q") as stream:
    print("with MyBuf", stream.read(), stream.closed)
print("after with", stream.closed)


def buf_returning(value):
    class B(io.BufferedIOBase):
        def read(self, n=-1):
            return value

        read1 = read
    return B()


for value in (b"abcdef", "ab", None, bytearray(b"xy"), memoryview(b"xy"), [1, 2], 3):
    target = bytearray(3)
    show("readinto <- " + type(value).__name__, lambda: buf_returning(value).readinto(target))
    show("readinto1 <- " + type(value).__name__, lambda: buf_returning(value).readinto1(target))
    print("  target", target)

# --- TextIOBase --------------------------------------------------------------


class BareText(io.TextIOBase):
    pass


bt = BareText()
for label, f in [
    ("detach()", lambda: bt.detach()),
    ("read()", lambda: bt.read()),
    ("read(1)", lambda: bt.read(1)),
    ("read(None)", lambda: bt.read(None)),
    ("read('x')", lambda: bt.read("x")),
    ("read(1.0)", lambda: bt.read(1.0)),
    ("read(Two())", lambda: bt.read(Two())),
    ("read(2**31)", lambda: bt.read(2 ** 31)),
    ("read(1, 2)", lambda: bt.read(1, 2)),
    ("read(size=1)", lambda: bt.read(size=1)),
    ("readline()", lambda: bt.readline()),
    ("readline('x')", lambda: bt.readline("x")),
    ("readline(size=1)", lambda: bt.readline(size=1)),
    ("write()", lambda: bt.write()),
    ("write('s')", lambda: bt.write("s")),
    ("write(1)", lambda: bt.write(1)),
    ("write(None)", lambda: bt.write(None)),
    ("write(b'x')", lambda: bt.write(b"x")),
    ("write(s='x')", lambda: bt.write(s="x")),
    ("write('x', 1)", lambda: bt.write("x", 1)),
    ("encoding", lambda: bt.encoding),
    ("errors", lambda: bt.errors),
    ("newlines", lambda: bt.newlines),
    ("readlines()", lambda: bt.readlines()),
    ("next()", lambda: next(bt)),
]:
    show("text " + label, f)


class StrSub(str):
    pass


show("text write(StrSub)", lambda: bt.write(StrSub("x")))


def set_text_attr(name):
    setattr(bt, name, "x")


def del_text_attr(name):
    delattr(bt, name)


for name in ("encoding", "errors", "newlines"):
    show("set " + name, lambda: set_text_attr(name))
    show("del " + name, lambda: del_text_attr(name))
print(io.TextIOBase.encoding.__doc__)
print(io.TextIOBase.newlines.__doc__)


class MyText(io.TextIOBase):
    def __init__(self, lines):
        self.lines = list(lines)

    def readline(self, size=-1):
        return self.lines.pop(0) if self.lines else ""


show("MyText list", lambda: list(MyText(["a\n", "b\n"])))
show("MyText readlines(2)", lambda: MyText(["a\n", "bb\n", "c"]).readlines(2))
show("MyText encoding", lambda: MyText([]).encoding)


class EncodedText(io.TextIOBase):
    encoding = "utf-8"


class SetsEncoding(io.TextIOBase):
    def __init__(self):
        self.encoding = "latin-1"


show("class attr encoding", lambda: EncodedText().encoding)
show("instance attr encoding", lambda: SetsEncoding().encoding)
bt.close()
show("closed text read", lambda: bt.read())
show("closed text closed", lambda: bt.closed)

# --- Inherited by BytesIO / StringIO -----------------------------------------

for stream in (io.BytesIO(), io.StringIO()):
    name = type(stream).__name__
    show(name + " _checkReadable", stream._checkReadable)
    show(name + " _checkWritable", stream._checkWritable)
    show(name + " _checkSeekable", stream._checkSeekable)
    show(name + " _checkClosed", stream._checkClosed)
    show(name + " detach", stream.detach)
    stream.close()
    show(name + " closed _checkClosed", stream._checkClosed)
    show(name + " closed _checkReadable", stream._checkReadable)
    show(name + " closed __del__", stream.__del__)

# --- Docstrings ----------------------------------------------------------------

for func in (io.IOBase.close, io.IOBase.readline, io.IOBase.seek, io.IOBase._checkClosed,
             io.RawIOBase.readall, io.RawIOBase.read, io.BufferedIOBase.read1,
             io.BufferedIOBase.readinto, io.TextIOBase.detach, io.TextIOBase.write):
    print(repr(func.__doc__))
print("done")
