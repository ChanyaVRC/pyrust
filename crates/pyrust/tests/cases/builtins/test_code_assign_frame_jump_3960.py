# Differential parity test for issue #3960 (U44b):
# 1. `f.__code__ = g.__code__` assignment (and `FunctionType.__code__.__set__`)
# 2. `frame.f_lineno = n` jump from a `sys.settrace` trace function
# 3. `types.CodeType(...)` constructor (metadata + executable PyRust `co_code` rebuild)
import sys
import types


def show(label, fn):
    try:
        r = fn()
        print("OK ", label, repr(r))
    except BaseException as e:
        print("ERR", label, type(e).__name__, e)


def show_freevar_err(label, fn, expected_prefix, expected_got):
    try:
        fn()
        print("UNEXPECTED OK", label)
    except ValueError as e:
        msg = str(e)
        # CPython 3.12.3 on 64-bit Windows formats the trailing int with `%zd`,
        # leaking garbage in the upper 32 bits; mask to 32 bits for cross-OS parity.
        ok_prefix = msg.startswith(expected_prefix)
        tail = int(msg.rsplit(" ", 1)[1]) & 0xFFFFFFFF
        print("ERR", label, type(e).__name__, ok_prefix, tail == expected_got)


# =============================================================================
# 1. f.__code__ assignment
# =============================================================================
print("=== 1. f.__code__ assignment ===")


def f1():
    return 1


def g1():
    return 2


f1.__code__ = g1.__code__
print("plain rebind:", f1(), f1.__code__ is g1.__code__, f1.__name__, f1.__code__.co_name)

# Descriptor __set__ and __delete__
def f_desc():
    return 10


def g_desc():
    return 20


types.FunctionType.__code__.__set__(f_desc, g_desc.__code__)
print("desc set:", f_desc(), f_desc.__code__ is g_desc.__code__)
show("set bad type int", lambda: setattr(f_desc, "__code__", 123))
show("set bad type None", lambda: setattr(f_desc, "__code__", None))
show("desc set bad type", lambda: types.FunctionType.__code__.__set__(f_desc, "nope"))
show("del f.__code__", lambda: delattr(f_desc, "__code__"))
show("desc del f.__code__", lambda: types.FunctionType.__code__.__delete__(f_desc))


# Defaults & kwdefaults preserved on f, and later mutations observed
def fd(a=10, b=20):
    return a + b


def gd(x, y):
    return x * y


fd.__code__ = gd.__code__
print("defaults preserved:", fd(), fd(3), fd(3, 4), fd.__defaults__)
fd.__defaults__ = (5, 6)
print("defaults mutated after rebind:", fd(), fd(2), fd.__defaults__)


def fkw(*, k=7):
    return k


def gkw(*, k):
    return k * 10


fkw.__code__ = gkw.__code__
print("kwdefaults preserved:", fkw(), fkw(k=3), fkw.__kwdefaults__)
fkw.__kwdefaults__ = {"k": 9}
print("kwdefaults mutated after rebind:", fkw(), fkw.__kwdefaults__)


# Closures with matching freevars (1 and 2 freevars, positional cell binding)
def make_c1(x):
    def h():
        return x + 1

    return h


def make_c1_alt(z):
    def h2():
        return z * 10

    return h2


def make_c2(x, y):
    def k():
        return (x, y)

    return k


def make_c2_alt(p, q):
    def k2():
        return (q, p)

    return k2


c1 = make_c1(5)
c1_alt = make_c1_alt(999)
orig_closure_1 = c1.__closure__
c1.__code__ = c1_alt.__code__
print("closure 1:", c1(), c1.__closure__ is orig_closure_1)

c2 = make_c2(10, 20)
c2_alt = make_c2_alt(100, 200)
c2.__code__ = c2_alt.__code__
print("closure 2:", c2())

# Freevar mismatch ValueError
def plain_zero():
    return 0


show_freevar_err(
    "0 <- 1",
    lambda: setattr(plain_zero, "__code__", c1.__code__),
    "plain_zero() requires a code object with 0 free vars, not ",
    1,
)
show_freevar_err(
    "1 <- 0",
    lambda: setattr(c1, "__code__", plain_zero.__code__),
    "h() requires a code object with 1 free vars, not ",
    0,
)
show_freevar_err(
    "1 <- 2",
    lambda: setattr(c1, "__code__", c2.__code__),
    "h() requires a code object with 1 free vars, not ",
    2,
)
show_freevar_err(
    "2 <- 1",
    lambda: setattr(c2, "__code__", c1.__code__),
    "k() requires a code object with 2 free vars, not ",
    1,
)

def renamed_fn():
    return 0


renamed_fn.__name__ = "custom_name"
show_freevar_err(
    "renamed 0 <- 1",
    lambda: setattr(renamed_fn, "__code__", c1.__code__),
    "custom_name() requires a code object with 0 free vars, not ",
    1,
)


# Hot / trampolined / memo-pure / inline-binop functions invalidated on rebind
def hot_add(a, b):
    return a + b


def hot_mul(a, b):
    return a * b


before_hot = [hot_add(i, 3) for i in range(10)]
hot_add.__code__ = hot_mul.__code__
after_hot = [hot_add(i, 3) for i in range(10)]
print("hot rebind:", before_hot[:4], after_hot[:4])

# Rebinding method on class (both fresh lookup and already-bound method)
class Box:
    def compute(self, x):
        return x + 1


def alt_compute(self, x):
    return x * 100


box = Box()
pre_bound = box.compute
print("method before:", [box.compute(i) for i in range(5)])
Box.compute.__code__ = alt_compute.__code__
print("method after:", box.compute(4), pre_bound(4))

# Regular <-> generator rebinding
def reg_to_gen():
    return 1


def gen_body():
    yield 10
    yield 20


reg_to_gen.__code__ = gen_body.__code__
print("reg -> gen:", list(reg_to_gen()))
reg_to_gen.__code__ = (lambda: 42).__code__
print("gen -> reg:", reg_to_gen())

# Rebind with compile(..., "eval") code object
def eval_target():
    return 0


eval_target.__code__ = compile("100 + 23", "<eval_rebind>", "eval")
print("compile eval rebind:", eval_target())

# Rebind with code.replace(co_consts=...)
def const_fn():
    return "original_const"


old_consts = const_fn.__code__.co_consts
new_consts = tuple("patched_const" if v == "original_const" else v for v in old_consts)
const_fn.__code__ = const_fn.__code__.replace(co_consts=new_consts)
print("replace co_consts rebind:", const_fn())

# frame.f_code inside rebound function
def frame_reader():
    return sys._getframe().f_code


caller_holder = lambda: None
caller_holder.__code__ = frame_reader.__code__
print("rebound f_code is target:", caller_holder() is frame_reader.__code__)

# =============================================================================
# 2. frame.f_lineno jump from sys.settrace
# =============================================================================
print("=== 2. frame.f_lineno trace jump ===")

cur_frame = sys._getframe()
show("outside trace int", lambda: setattr(cur_frame, "f_lineno", cur_frame.f_lineno))
show("outside trace str", lambda: setattr(cur_frame, "f_lineno", "x"))
show("outside trace bool", lambda: setattr(cur_frame, "f_lineno", True))
show("outside trace del", lambda: delattr(cur_frame, "f_lineno"))
show("desc outside int", lambda: types.FrameType.f_lineno.__set__(cur_frame, cur_frame.f_lineno))
show("desc outside str", lambda: types.FrameType.f_lineno.__set__(cur_frame, "x"))
show("desc del", lambda: types.FrameType.f_lineno.__delete__(cur_frame))


# Forward jump (skipping statements) & backward jump (repeating once)
def jump_plain():
    log = []         # +1
    log.append(1)    # +2
    log.append(2)    # +3
    log.append(3)    # +4
    return log       # +5


base_plain = jump_plain.__code__.co_firstlineno
seen_plain = []
did_fwd = False
did_back = False


def trace_plain(frame, event, arg):
    global did_fwd, did_back
    if frame.f_code is jump_plain.__code__ and event == "line":
        off = frame.f_lineno - base_plain
        seen_plain.append(off)
        if off == 2 and not did_fwd:
            did_fwd = True
            frame.f_lineno = base_plain + 4
            seen_plain.append(("after_fwd", frame.f_lineno - base_plain))
        elif off == 5 and not did_back:
            did_back = True
            frame.f_lineno = base_plain + 3
            seen_plain.append(("after_back", frame.f_lineno - base_plain))
    return trace_plain


sys.settrace(trace_plain)
try:
    res_plain = jump_plain()
finally:
    sys.settrace(None)
print("plain fwd+back:", res_plain, seen_plain)


# Jump via FrameType.f_lineno.__set__ descriptor
def jump_desc_fn():
    x = 1     # +1
    x = 2     # +2
    x = 3     # +3
    return x  # +4


base_desc = jump_desc_fn.__code__.co_firstlineno
done_desc = False


def trace_desc(frame, event, arg):
    global done_desc
    if frame.f_code is jump_desc_fn.__code__ and event == "line" and not done_desc:
        if frame.f_lineno == base_desc + 2:
            done_desc = True
            types.FrameType.f_lineno.__set__(frame, base_desc + 4)
    return trace_desc


sys.settrace(trace_desc)
try:
    print("descriptor jump:", jump_desc_fn())
finally:
    sys.settrace(None)


# Non-line events (call, exception, return) + bad type + out of range
def jump_errors_fn():
    x = 1                  # +1
    try:                   # +2
        raise KeyError(1)  # +3
    except KeyError:       # +4
        x = 2              # +5
    return x               # +6


base_err = jump_errors_fn.__code__.co_firstlineno
err_log = []
did_line_checks = False


def trace_errors(frame, event, arg):
    global did_line_checks
    if frame.f_code is jump_errors_fn.__code__:
        if event in ("call", "return", "exception"):
            try:
                frame.f_lineno = base_err + 1
                err_log.append((event, "OK"))
            except BaseException as e:
                err_log.append((event, type(e).__name__, str(e)))
        elif event == "line" and not did_line_checks:
            did_line_checks = True
            for tag, val in [
                ("str", "bad"),
                ("bool", True),
                ("before", base_err - 1),
                ("after", base_err + 100),
            ]:
                try:
                    frame.f_lineno = val
                    err_log.append((tag, "OK"))
                except BaseException as e:
                    msg = str(e)
                    # Normalize exact line number for stability
                    if tag == "before":
                        msg = msg.replace(str(base_err - 1), "<BEFORE>")
                    elif tag == "after":
                        msg = msg.replace(str(base_err + 100), "<AFTER>")
                    err_log.append((tag, type(e).__name__, msg))
    return trace_errors


sys.settrace(trace_errors)
try:
    jump_errors_fn()
finally:
    sys.settrace(None)
for entry in err_log:
    print("err_log:", entry)


# Setting outer frame's f_lineno from inner trace
def outer_target():
    def inner():
        a = 1
        return a

    x = 1
    inner()
    y = 2
    return x + y


outer_res = []
did_outer = False


def trace_outer(frame, event, arg):
    global did_outer
    if frame.f_code.co_name == "inner" and event == "line" and not did_outer:
        did_outer = True
        try:
            frame.f_back.f_lineno = outer_target.__code__.co_firstlineno + 1
            outer_res.append("OK")
        except BaseException as e:
            outer_res.append((type(e).__name__, str(e)))
    return trace_outer


sys.settrace(trace_outer)
try:
    outer_target()
finally:
    sys.settrace(None)
print("outer jump:", outer_res)


# Block safety: for loop (into rejected, out allowed, onto header allowed)
def for_target():
    log = []               # +1
    for i in range(1, 4):  # +2
        log.append(i)      # +3
    return log             # +4


base_for = for_target.__code__.co_firstlineno
for label, frm, to in [("into_for", 1, 3), ("out_of_for", 3, 4), ("to_header", 3, 2)]:
    err = None
    done = False

    def tr_for(frame, event, arg):
        global err, done
        if (
            frame.f_code is for_target.__code__
            and event == "line"
            and not done
            and frame.f_lineno == base_for + frm
        ):
            done = True
            try:
                frame.f_lineno = base_for + to
            except BaseException as e:
                err = (type(e).__name__, str(e))
        return tr_for

    sys.settrace(tr_for)
    try:
        r = for_target()
    finally:
        sys.settrace(None)
    print("for", label, err, r)


# Block safety: except block (into rejected, out allowed)
def exc_target():
    x = 1                  # +1
    try:                   # +2
        raise ValueError() # +3
    except ValueError:     # +4
        x = 2              # +5
    return x               # +6


base_exc = exc_target.__code__.co_firstlineno
for label, frm, to in [("into_except", 1, 5), ("out_of_except", 5, 6)]:
    err = None
    done = False

    def tr_exc(frame, event, arg):
        global err, done
        if (
            frame.f_code is exc_target.__code__
            and event == "line"
            and not done
            and frame.f_lineno == base_exc + frm
        ):
            done = True
            try:
                frame.f_lineno = base_exc + to
            except BaseException as e:
                err = (type(e).__name__, str(e))
        return tr_exc

    sys.settrace(tr_exc)
    try:
        r = exc_target()
    finally:
        sys.settrace(None)
    print("exc", label, err, r, sys.exc_info()[0])


# Block safety: with block (into rejected, out allowed)
class DummyCM:
    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False


def with_target():
    x = 1             # +1
    with DummyCM():   # +2
        x = 2         # +3
    return x          # +4


base_with = with_target.__code__.co_firstlineno
for label, frm, to in [("into_with", 1, 3), ("out_of_with", 3, 4)]:
    err = None
    done = False

    def tr_with(frame, event, arg):
        global err, done
        if (
            frame.f_code is with_target.__code__
            and event == "line"
            and not done
            and frame.f_lineno == base_with + frm
        ):
            done = True
            try:
                frame.f_lineno = base_with + to
            except BaseException as e:
                err = (type(e).__name__, str(e))
        return tr_with

    sys.settrace(tr_with)
    try:
        r = with_target()
    finally:
        sys.settrace(None)
    print("with", label, err, r)


# =============================================================================
# 3. types.CodeType(...) constructor
# =============================================================================
print("=== 3. types.CodeType(...) ===")

show("0 args", lambda: types.CodeType())
show("15 args", lambda: types.CodeType(*([0] * 15)))
show("19 args", lambda: types.CodeType(*([0] * 19)))
show("kwarg", lambda: types.CodeType(argcount=0))

valid_args = [0, 0, 0, 0, 0, 0, b"", (), (), (), "<f>", "n", "qn", 1, b"", b"", (), ()]
for idx in range(18):
    bad = list(valid_args)
    bad[idx] = 3.14
    show("bad_arg_%d" % idx, lambda b=bad: types.CodeType(*b))

for idx in (0, 1, 2, 3):
    bad = list(valid_args)
    bad[idx] = -1
    show("neg_arg_%d" % idx, lambda b=bad: types.CodeType(*b))

for idx in (8, 9, 16, 17):
    bad = list(valid_args)
    bad[idx] = (123,)
    show("non_str_%d" % idx, lambda b=bad: types.CodeType(*b))

# 16, 17, 18 args metadata inspection
c16 = types.CodeType(0, 0, 0, 0, 0, 0, b"", (None, 42), ("g",), (), "<f>", "n16", "q16", 10, b"", b"")
print(
    "c16:",
    c16.co_argcount,
    c16.co_posonlyargcount,
    c16.co_kwonlyargcount,
    c16.co_nlocals,
    c16.co_stacksize,
    c16.co_flags,
    c16.co_code,
    c16.co_consts,
    c16.co_names,
    c16.co_varnames,
    c16.co_filename,
    c16.co_name,
    c16.co_qualname,
    c16.co_firstlineno,
    c16.co_linetable,
    c16.co_exceptiontable,
    c16.co_freevars,
    c16.co_cellvars,
)
c17 = types.CodeType(0, 0, 0, 0, 0, 0, b"", (), (), (), "<f>", "n17", "q17", 1, b"", b"", ("fv",))
print("c17:", c17.co_freevars, c17.co_cellvars)
c18 = types.CodeType(0, 0, 0, 0, 0, 0, b"", (), (), (), "<f>", "n18", "q18", -1, b"", b"", ("fv",), ("cv",))
print("c18:", c18.co_firstlineno, c18.co_freevars, c18.co_cellvars)

# Rebuild real function code object via types.CodeType(...) and execute it
def orig_fn(x):
    return (x, "hello_const")


orig_c = orig_fn.__code__
patched_consts = tuple("rebuilt_const" if v == "hello_const" else v for v in orig_c.co_consts)
rebuilt_c = types.CodeType(
    orig_c.co_argcount,
    orig_c.co_posonlyargcount,
    orig_c.co_kwonlyargcount,
    orig_c.co_nlocals,
    orig_c.co_stacksize,
    orig_c.co_flags,
    orig_c.co_code,
    patched_consts,
    orig_c.co_names,
    orig_c.co_varnames,
    "<rebuilt_file>",
    "rebuilt_name",
    "rebuilt_qualname",
    orig_c.co_firstlineno + 50,
    orig_c.co_linetable,
    orig_c.co_exceptiontable,
    orig_c.co_freevars,
    orig_c.co_cellvars,
)
print(
    "rebuilt meta:",
    rebuilt_c.co_filename,
    rebuilt_c.co_name,
    rebuilt_c.co_qualname,
    rebuilt_c.co_firstlineno - orig_c.co_firstlineno,
)
rebuilt_fn = types.FunctionType(rebuilt_c, globals())
print("rebuilt via FunctionType:", rebuilt_fn(7), rebuilt_fn.__name__, rebuilt_fn.__code__ is rebuilt_c)


def receiver_fn(x):
    return x


receiver_fn.__code__ = rebuilt_c
print("rebuilt via f.__code__:", receiver_fn(9), receiver_fn.__code__ is rebuilt_c)

# CodeType.__new__
rebuilt_via_new = types.CodeType.__new__(
    types.CodeType,
    orig_c.co_argcount,
    orig_c.co_posonlyargcount,
    orig_c.co_kwonlyargcount,
    orig_c.co_nlocals,
    orig_c.co_stacksize,
    orig_c.co_flags,
    orig_c.co_code,
    orig_c.co_consts,
    orig_c.co_names,
    orig_c.co_varnames,
    "<via_new>",
    "via_new",
    "via_new",
    orig_c.co_firstlineno,
    orig_c.co_linetable,
    orig_c.co_exceptiontable,
    orig_c.co_freevars,
    orig_c.co_cellvars,
)
print("via __new__:", types.FunctionType(rebuilt_via_new, globals())(11), rebuilt_via_new.co_filename)

# Rebuild compiled eval code object via types.CodeType(...)
ec = compile("20 + 22", "<orig_eval>", "eval")
ec2 = types.CodeType(
    ec.co_argcount,
    ec.co_posonlyargcount,
    ec.co_kwonlyargcount,
    ec.co_nlocals,
    ec.co_stacksize,
    ec.co_flags,
    ec.co_code,
    ec.co_consts,
    ec.co_names,
    ec.co_varnames,
    "<rebuilt_eval>",
    ec.co_name,
    ec.co_qualname,
    ec.co_firstlineno,
    ec.co_linetable,
    ec.co_exceptiontable,
    ec.co_freevars,
    ec.co_cellvars,
)
print("rebuilt eval:", eval(ec2), ec2.co_filename)
