# Regression for issue #4082: a class whose `__new__` is `object.__new__` and
# whose `__init__` is a registered native method descriptor (`io.BytesIO`,
# `io.StringIO`, their plain subclasses, ...) constructs through a call-site
# plan that calls that `__init__` directly.  Every construction below is
# driven several times from the same call site so the plan is cached before
# the observed call, and every deviation (a Python `__init__`, `super()`
# chaining, class mutation, a non-descriptor native `__init__`, re-entrant
# constructions, errors, a finalizer, a metaclass `__call__`, profiling,
# monitoring) must keep CPython's behaviour.
import collections
import gc
import io
import sys


def show_error(label, fn):
    try:
        value = fn()
    except Exception as exc:  # noqa: BLE001 - the wording is the point
        print(label, type(exc).__name__, exc)
    else:
        print(label, "ok", repr(value))


def show_error_type(label, fn):
    try:
        value = fn()
    except Exception as exc:  # noqa: BLE001 - only the exception type is compared
        print(label, type(exc).__name__)
    else:
        print(label, "ok", type(value).__name__)


def stable_repr(value):
    # A memoryview repr carries its address.
    if isinstance(value, memoryview):
        return f"memoryview({value.tobytes()!r})"
    return repr(value)


def call_label(name, args, kwargs):
    # Each value is repr'd on its own (not through a container repr).
    parts = [stable_repr(arg) for arg in args]
    parts += [f"{key}={stable_repr(value)}" for key, value in sorted(kwargs.items())]
    return f"{name}({', '.join(parts)})"


def bio_state(obj):
    return (type(obj).__name__, obj.getvalue(), obj.tell(), obj.closed)


def sio_state(obj):
    return (type(obj).__name__, obj.getvalue(), obj.tell(), obj.newlines)


# --- BytesIO / StringIO: positional, keyword, arity and value errors ---------
def make_bios(n):
    return [io.BytesIO() for _ in range(n)]


def make_bios_arg(n):
    return [io.BytesIO(b"x" * size) for size in range(n)]


def make_bios_kw(n):
    return [io.BytesIO(initial_bytes=b"x" * size) for size in range(n)]


def make_sios(n):
    return [io.StringIO() for _ in range(n)]


def make_sios_arg(n):
    return [io.StringIO("a\rb" * size, newline="\r") for size in range(n)]


def make_sios_kw(n):
    return [io.StringIO(initial_value="hi\n" * size, newline="\n") for size in range(n)]


print("bios", [bio_state(b) for b in make_bios(3)])
print("bios arg", [bio_state(b) for b in make_bios_arg(3)])
print("bios kw", [bio_state(b) for b in make_bios_kw(3)])
print("sios", [sio_state(s) for s in make_sios(3)])
print("sios arg", [sio_state(s) for s in make_sios_arg(3)])
print("sios kw", [sio_state(s) for s in make_sios_kw(3)])
print("sios read", [s.read() for s in make_sios_arg(3)])


def bio_call(*args, **kwargs):
    return io.BytesIO(*args, **kwargs)


def sio_call(*args, **kwargs):
    return io.StringIO(*args, **kwargs)


for _ in range(3):
    bio_call(b"warm")
    sio_call("warm")

for args, kwargs in [
    ((), {}),
    ((b"x",), {}),
    ((), {"initial_bytes": b"x"}),
    ((bytearray(b"ba"),), {}),
    ((memoryview(b"mv"),), {}),
]:
    show_error(call_label("BytesIO", args, kwargs), lambda: bio_state(bio_call(*args, **kwargs)))

# pyrust's native `BytesIO.__init__` words these `TypeError`s differently
# from CPython on the generic construction path too (a pre-existing
# divergence of the `io` provider), so only the exception type is compared.
for args, kwargs in [
    ((1,), {}),
    (("str",), {}),
    ((b"a", b"b"), {}),
    ((b"a",), {"initial_bytes": b"b"}),
    ((), {"initial_bytes": 1.5}),
]:
    show_error_type(call_label("BytesIO", args, kwargs), lambda: bio_call(*args, **kwargs))

for args, kwargs in [
    ((), {}),
    (("a",), {"newline": "\r"}),
    ((), {"initial_value": "hi", "newline": "\n"}),
    (("a\r\nb",), {"newline": None}),
    (("a\r\nb",), {"newline": ""}),
    (("a\r\nb",), {"newline": "\r\n"}),
    ((None,), {}),
    ((b"bytes",), {}),
    ((1,), {}),
    (("a",), {"newline": "x"}),
    (("a",), {"newline": 1}),
    (("a", "\n", 3), {}),
    ((), {"initial": "x"}),
]:
    show_error(call_label("StringIO", args, kwargs), lambda: sio_state(sio_call(*args, **kwargs)))


def bio_positional(value):
    return io.BytesIO(value)


def sio_positional(value):
    return io.StringIO(value)


for _ in range(3):
    bio_positional(b"ok")
    sio_positional("ok")
show_error_type("bio int", lambda: bio_positional(1))
show_error("bio ok after error", lambda: bio_state(bio_positional(b"after")))
show_error("sio int", lambda: sio_positional(1))
show_error("sio ok after error", lambda: sio_state(sio_positional("after")))


# --- subclasses ----------------------------------------------------------------
class MyBytesIO(io.BytesIO):
    pass


class MyStringIO(io.StringIO):
    pass


def make_subs():
    return [(MyBytesIO(b"sub"), MyStringIO("sub")) for _ in range(3)]


subs = make_subs()
print("subs", [(bio_state(b), sio_state(s)) for b, s in subs][-1])
subs[0][0].note = "has dict"
print("sub dict", subs[0][0].note, isinstance(subs[0][0], io.BytesIO))
print("sub kw", [bio_state(MyBytesIO(initial_bytes=b"k")) for _ in range(3)][-1])
show_error_type("sub bad", lambda: MyBytesIO(1))
show_error("sub str bad newline", lambda: MyStringIO("a", newline="?"))

init_log = []


class PyInit(io.BytesIO):
    def __init__(self, *args, **kwargs):
        init_log.append((type(self).__name__, args, sorted(kwargs.items())))
        io.BytesIO.__init__(self, b"py")


def make_pyinit():
    return [PyInit(b"ignored", n) for n in range(3)]


print("PyInit", [bio_state(b) for b in make_pyinit()], init_log)
init_log.clear()


class SuperInit(io.BytesIO):
    def __init__(self, data, suffix=b"!"):
        init_log.append(("SuperInit", data))
        super().__init__(data + suffix)


class SuperInitStr(io.StringIO):
    def __init__(self, value, **kwargs):
        super().__init__(value.upper(), **kwargs)
        self.extra = len(value)


def make_super():
    return [(SuperInit(b"d%d" % n), SuperInitStr("s%d" % n, newline="\n")) for n in range(3)]


print(
    "super",
    [(bio_state(b), sio_state(s), s.extra) for b, s in make_super()],
    init_log,
)
init_log.clear()
show_error("super bad", lambda: SuperInit(1))
print("super bad log", init_log)
init_log.clear()


class InitReturns(io.BytesIO):
    def __init__(self, *args):
        super().__init__(*args)
        return 5


for _ in range(2):
    show_error("InitReturns", lambda: InitReturns(b"x"))


# Native method descriptors that return a value (or raise), placed in
# `__init__`: the result check and the error come from the generic rules.
class NativeTell(io.BytesIO):
    __init__ = io.BytesIO.tell


class NativeSeekable(io.BytesIO):
    __init__ = io.BytesIO.seekable


class NativeCount(collections.deque):
    __init__ = collections.deque.count


class NativeIndex(collections.deque):
    __init__ = collections.deque.index


class NativeTotal(collections.Counter):
    __init__ = collections.Counter.total


def make_native_returns():
    return (
        NativeTell,
        NativeSeekable,
        lambda: NativeCount(1),
        lambda: NativeIndex(1),
        NativeTotal,
    )


for _ in range(3):
    for index, make in enumerate(make_native_returns()):
        show_error(f"native returns {index}", make)
# The providers word these arity errors differently from CPython on the
# generic path too, so only the exception type is compared.
show_error_type("NativeTell kw", lambda: NativeTell(whence=1))
show_error_type("NativeCount arity", lambda: NativeCount())


# --- native `__init__` slots that are not method descriptors stay generic -----
class StaticPrint:
    __init__ = staticmethod(print)


class BuiltinLen:
    __init__ = len


def make_static(n):
    return [type(StaticPrint("static", idx)).__name__ for idx in range(n)]


print("StaticPrint", make_static(3))
for _ in range(2):
    show_error("BuiltinLen empty", lambda: BuiltinLen())
    show_error("BuiltinLen list", lambda: BuiltinLen([1, 2]))


# --- class mutation after the call site is warm --------------------------------
class M(io.BytesIO):
    pass


def make_m(data):
    return M(data)


def logging_init(self, *args):
    init_log.append(("M init", args))
    io.BytesIO.__init__(self, b"logged")


print("M warm", [bio_state(make_m(b"%d" % n)) for n in range(3)])
M.__init__ = logging_init
print("M patched init", bio_state(make_m(b"p")), init_log)
init_log.clear()
del M.__init__
print("M restored init", bio_state(make_m(b"r")), init_log)
M.__init__ = io.BytesIO.__init__
print("M explicit native init", bio_state(make_m(b"e")))
del M.__init__
print("M after explicit", bio_state(make_m(b"g")))


class MNew(io.BytesIO):
    pass


def make_mnew(data):
    return MNew(data)


def logging_new(cls, *args):
    init_log.append(("MNew new", cls.__name__, args))
    return io.BytesIO.__new__(cls)


print("MNew warm", [bio_state(make_mnew(b"%d" % n)) for n in range(3)])
MNew.__new__ = staticmethod(lambda cls, *args: ("patched new", cls.__name__, args))
print("MNew patched new", make_mnew(b"n"))
MNew.__new__ = staticmethod(logging_new)
print("MNew logging new", bio_state(make_mnew(b"l")), init_log)
init_log.clear()


class Base(io.StringIO):
    pass


class Leaf(Base):
    pass


def make_leaf(value):
    return Leaf(value)


def base_init(self, *args):
    init_log.append(("Base init", type(self).__name__, args))
    io.StringIO.__init__(self, "base")


for _ in range(3):
    make_leaf("w")
Base.__init__ = base_init
print("Leaf after base patch", sio_state(make_leaf("x")), init_log)
init_log.clear()
del Base.__init__
print("Leaf after base restore", sio_state(make_leaf("y")), init_log)
Leaf.extra = 1  # an unrelated class mutation keeps the planned facts
print("Leaf after unrelated", sio_state(make_leaf("u")))


# --- mutation and re-entrant constructions while the native `__init__` runs -----
nested = []


class NestingBuffer:
    """Exports a buffer and builds other planned objects while doing so."""

    def __init__(self, data):
        self.data = data

    def __buffer__(self, flags):
        nested.append(bio_state(io.BytesIO(b"inner")))
        nested.append(sio_state(io.StringIO("inner")))
        nested.append(bio_state(MyBytesIO(b"inner sub")))
        return memoryview(self.data)


class RaisingBuffer:
    def __buffer__(self, flags):
        raise ValueError("boom from __buffer__")


class InnerErrorBuffer:
    def __buffer__(self, flags):
        try:
            io.BytesIO(1)
        except TypeError as exc:
            nested.append(type(exc).__name__)
        return memoryview(b"after inner error")


def build(value):
    return io.BytesIO(value)


def build_sub(value):
    return MyBytesIO(value)


for _ in range(3):
    build(b"w")
    build_sub(b"w")
print("nested", bio_state(build(NestingBuffer(b"outer"))), nested)
nested.clear()
print("nested sub", bio_state(build_sub(NestingBuffer(b"outer sub"))), nested)
nested.clear()
for _ in range(3):
    show_error("raising", lambda: build(RaisingBuffer()))
    show_error("raising sub", lambda: build_sub(RaisingBuffer()))
    show_error("after raising", lambda: (bio_state(build(b"a")), bio_state(build_sub(b"b"))))
print("inner error", bio_state(build(InnerErrorBuffer())), nested)
nested.clear()


def build_kw(value):
    return io.BytesIO(initial_bytes=value)


def build_sub_kw(value):
    return MyBytesIO(initial_bytes=value)


def traceback_frames(fn):
    try:
        fn()
    except Exception as exc:  # noqa: BLE001 - the traceback shape is the point
        frames = []
        tb = exc.__traceback__
        while tb is not None:
            frames.append((tb.tb_frame.f_code.co_name, tb.tb_lineno))
            tb = tb.tb_next
        return type(exc).__name__, frames
    return "no error"


for _ in range(3):
    build_kw(b"w")
    build_sub_kw(b"w")
for _ in range(2):
    print("traceback", traceback_frames(lambda: build(RaisingBuffer())))
    print("traceback sub", traceback_frames(lambda: build_sub(RaisingBuffer())))
    print("traceback kw", traceback_frames(lambda: build_kw(RaisingBuffer())))
    print("traceback sub kw", traceback_frames(lambda: build_sub_kw(RaisingBuffer())))
    print("kw state", bio_state(build_kw(b"kw")), bio_state(build_sub_kw(b"sub kw")))


class DeepBuffer:
    def __init__(self, depth):
        self.depth = depth

    def __buffer__(self, flags):
        if self.depth:
            nested.append(build(DeepBuffer(self.depth - 1)).getvalue())
        return memoryview(b"d%d" % self.depth)


print("deep", bio_state(build(DeepBuffer(6))), nested)
nested.clear()


def mid_init(self, *args):
    init_log.append(("M mid init", len(args)))
    io.BytesIO.__init__(self, b"mid")


def patch_during_init():
    M.__init__ = mid_init


class PatchingBuffer:
    def __buffer__(self, flags):
        patch_during_init()
        return memoryview(b"patched mid-init")


for _ in range(3):
    make_m(b"warm")
print("M patched mid-init", bio_state(make_m(PatchingBuffer())), init_log)
print("M after mid-init patch", bio_state(make_m(b"x")), init_log)
init_log.clear()
del M.__init__
print("M final", bio_state(make_m(b"final")))


# --- a finalizer and a metaclass `__call__` keep CPython's behaviour -----------
del_log = []


class BDel(io.BytesIO):
    def __del__(self):
        del_log.append(self.getvalue())


def make_bdel():
    for n in range(3):
        BDel(b"del%d" % n)


make_bdel()
gc.collect()
print("BDel", sorted(del_log))

meta_log = []


class Meta(type(io.BytesIO)):
    def __call__(cls, *args, **kwargs):
        meta_log.append(("call", cls.__name__, args))
        return super().__call__(*args, **kwargs)


class BMeta(io.BytesIO, metaclass=Meta):
    pass


def make_bmeta():
    return [bio_state(BMeta(b"m%d" % n)) for n in range(3)]


print("BMeta", make_bmeta(), meta_log)


class BSlots(io.BytesIO):
    __slots__ = ("tag",)


def make_bslots():
    out = []
    for n in range(3):
        obj = BSlots(b"s")
        obj.tag = n
        out.append((obj.tag, obj.getvalue()))
    return out


print("BSlots", make_bslots())


# --- profiling and monitoring observe the same events --------------------------
# The profiled region only constructs objects (pyrust's profiler reports
# native *method* calls and io finalizers differently from CPython, a
# pre-existing gap unrelated to construction), and every object it builds
# stays alive until profiling is off again.
class ProbeBuffer:
    def __init__(self, data):
        self.data = data

    def __buffer__(self, flags):
        self.inner = (io.BytesIO(b"inner"), io.StringIO("inner"), MyBytesIO(b"inner sub"))
        return memoryview(self.data)


def profile_probe():
    a = io.BytesIO(b"p")
    b = io.StringIO("p", newline="\n")
    c = MyBytesIO(initial_bytes=b"q")
    buf = ProbeBuffer(b"r")
    d = io.BytesIO(buf)
    return a, b, c, d, buf


def probe_state(objs):
    a, b, c, d, buf = objs
    inner = [obj.getvalue() for obj in buf.inner]
    return a.getvalue(), b.getvalue(), c.getvalue(), d.getvalue(), inner


for _ in range(3):
    profile_probe()

events = []


def profiler(frame, event, arg):
    if event.startswith("c_"):
        name = getattr(arg, "__name__", type(arg).__name__)
    else:
        name = frame.f_code.co_name
    if name != "setprofile":
        events.append((event, name))


sys.setprofile(profiler)
kept = profile_probe()
sys.setprofile(None)
print("profile", events)
print("profiled state", probe_state(kept))
del kept
print("after profile", probe_state(profile_probe()))

monitor_events = []
E = sys.monitoring.events
TOOL = 3


def on_call(code, offset, callable_, arg0):
    if code.co_name == "profile_probe":
        # Only bytes / str arguments are repr'd: object reprs carry addresses.
        shown = repr(arg0) if isinstance(arg0, (bytes, str)) else type(arg0).__name__
        monitor_events.append(("call", getattr(callable_, "__name__", "?"), shown))


def on_c_return(code, offset, callable_, arg0):
    if code.co_name == "profile_probe":
        monitor_events.append(("c_return", getattr(callable_, "__name__", "?")))


sys.monitoring.use_tool_id(TOOL, "native-init-4082")
sys.monitoring.register_callback(TOOL, E.CALL, on_call)
sys.monitoring.register_callback(TOOL, E.C_RETURN, on_c_return)
# `C_RETURN` follows the `CALL` event; it cannot be enabled on its own.
sys.monitoring.set_events(TOOL, E.CALL)
kept = profile_probe()
sys.monitoring.set_events(TOOL, 0)
sys.monitoring.register_callback(TOOL, E.CALL, None)
sys.monitoring.register_callback(TOOL, E.C_RETURN, None)
sys.monitoring.free_tool_id(TOOL)
print("monitoring", monitor_events)
print("monitored state", probe_state(kept))
del kept
print("after monitoring", probe_state(profile_probe()))


# --- the constructed objects behave like generic ones ---------------------------
def use_objects():
    b = io.BytesIO(b"hello world")
    b.seek(6)
    s = io.StringIO("line1\nline2\n")
    with io.BytesIO() as w:
        w.write(b"abc")
        written = w.getvalue()
    return b.read(), s.readlines(), written, w.closed


for _ in range(3):
    result = use_objects()
print("use", result)
