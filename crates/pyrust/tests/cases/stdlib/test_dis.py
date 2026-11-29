# CPython 3.12.3 parity tests for the native `dis` module (issue #3546).
#
# PyRust compiles Python to its own register bytecode, so the disassembly of
# a *PyRust* function differs from CPython's.  This fixture therefore checks
# the deterministic surface byte for byte: the module namespace, constants,
# the opcode re-exports, `pretty_flags`, the named tuples and
# `Instruction._disassemble` formatting, the full CPython-bytecode decoder
# (raw bytes and a code-like object carrying CPython 3.12 bytecode), the
# `Bytecode` / `get_instructions` / `findlinestarts` / `code_info` APIs, and
# the error handling.  PyRust-specific disassembly is covered by the Rust
# unit tests in `bodies/dis/tests.rs`.

import contextlib
import dis
import io
import opcode
import os
import sys
import tempfile


def expect_exc(fn, *args, **kwargs):
    try:
        res = fn(*args, **kwargs)
        return ("OK", res)
    except Exception as e:
        return (type(e).__name__, str(e))


# -- 1. Module namespace and constants ----------------------------------------

print("__all__:", dis.__all__)
print("namespace:", [
    n for n in vars(dis)
    if not (n.startswith("__") and n.endswith("__")) or n == "__all__"
])
print("__doc__:", repr(dis.__doc__))
print("COMPILER_FLAG_NAMES:", dis.COMPILER_FLAG_NAMES)
print("MAKE_FUNCTION_FLAGS:", dis.MAKE_FUNCTION_FLAGS)
print("FORMAT_VALUE_CONVERTERS:",
      [name for _, name in dis.FORMAT_VALUE_CONVERTERS],
      dis.FORMAT_VALUE_CONVERTERS[0][0] is None,
      dis.FORMAT_VALUE_CONVERTERS[1][0] is str,
      dis.FORMAT_VALUE_CONVERTERS[2][0] is repr,
      dis.FORMAT_VALUE_CONVERTERS[3][0] is ascii)
for name in ("FORMAT_VALUE", "MAKE_FUNCTION", "LOAD_CONST", "RETURN_CONST",
             "LOAD_GLOBAL", "BINARY_OP", "JUMP_BACKWARD", "FOR_ITER", "SEND",
             "LOAD_ATTR", "LOAD_SUPER_ATTR", "CALL_INTRINSIC_1",
             "CALL_INTRINSIC_2", "CACHE", "_OPNAME_WIDTH", "_OPARG_WIDTH",
             "_INT_BITS", "_INT_OVERFLOW", "spec_op", "specialized"):
    print(name, repr(getattr(dis, name)))
print("_all_opname:", len(dis._all_opname), dis._all_opname)
print("_all_opmap:", len(dis._all_opmap), sorted(dis._all_opmap.items())[:5],
      list(dis._all_opmap.items())[-3:])
print("_empty_slot:", dis._empty_slot)
print("deoptmap:", dis.deoptmap)
print("_have_code len:", len(dis._have_code), dis._have_code[-1] is type,
      dis._have_code[3] is classmethod, dis._have_code[4] is staticmethod)
print("UNKNOWN:", repr(dis.UNKNOWN), str(dis.UNKNOWN), type(dis.UNKNOWN).__name__)
print("disco is disassemble:", dis.disco is dis.disassemble)

# `from opcode import *` re-exports the very same objects.
print("opcode re-exports:", [
    getattr(dis, n) is getattr(opcode, n) for n in opcode.__all__
])
print("opcode privates:", [
    getattr(dis, n) is getattr(opcode, n) for n in (
        "_cache_format", "_inline_cache_entries", "_nb_ops",
        "_intrinsic_1_descs", "_intrinsic_2_descs", "_specializations",
        "_specialized_instructions")
])
print("stack_effect:", dis.stack_effect(dis.opmap["LOAD_CONST"], 0),
      dis.stack_effect(dis.opmap["POP_TOP"]),
      dis.stack_effect(dis.opmap["BUILD_LIST"], 3),
      dis.stack_effect(dis.opmap["POP_JUMP_IF_TRUE"], 1, jump=True))
print("stack_effect errors:", expect_exc(dis.stack_effect, dis.opmap["LOAD_CONST"]),
      expect_exc(dis.stack_effect, -1))

# Docstrings.
for name in ("dis", "distb", "pretty_flags", "code_info", "show_code",
             "get_instructions", "disassemble", "findlabels", "findlinestarts",
             "_try_compile", "_get_code_object", "_get_const_value",
             "_get_const_info", "_get_name_info", "_get_instructions_bytes",
             "_disassemble_str", "_find_imports", "_find_store_names",
             "_deoptop", "_unpack_opargs", "main"):
    print("doc", name, repr(getattr(dis, name).__doc__))
for name in ("info", "dis"):
    print("doc Bytecode." + name, repr(getattr(dis.Bytecode, name).__doc__))
print("doc Instruction._disassemble", repr(dis.Instruction._disassemble.__doc__))
print("doc Instruction:", repr(dis.Instruction.__doc__))
print("doc Bytecode:", repr(dis.Bytecode.__doc__))
print("doc _Instruction:", repr(dis._Instruction.__doc__))
print("doc Positions:", repr(dis.Positions.__doc__))
print("field docs:", [getattr(dis._Instruction, f).__doc__ for f in dis._Instruction._fields])

# Class layout.
for cls in (dis.Instruction, dis.Bytecode, dis._Unknown):
    print("class", cls.__name__, cls.__module__,
          [c.__name__ for c in cls.__mro__],
          [k for k in vars(cls) if k not in ("__dict__", "__weakref__")])


# -- 2. pretty_flags ------------------------------------------------------------

for fl in (0, 1, 3, 15, 32, 67, 128, 256, 512, 1023, 0x10000, 3 | 0x10000,
           2 ** 31, 2 ** 40, 3 | 2 ** 40, -1, -8, True):
    print(f"pretty_flags({fl!r}):", dis.pretty_flags(fl))
print("pretty_flags errors:", expect_exc(dis.pretty_flags, "x"),
      expect_exc(dis.pretty_flags, 1.5), expect_exc(dis.pretty_flags))


# -- 3. Positions & Instruction -----------------------------------------------

p_def = dis.Positions()
p_full = dis.Positions(10, 11, 4, 12)
print("Positions:", p_def, p_full, tuple(p_full), dis.Positions._fields,
      dis.Positions._field_defaults, p_full._replace(lineno=1),
      p_full._asdict(), dis.Positions._make([1, 2, 3, 4]))
print("_Instruction:", dis._Instruction._fields, dis._Instruction._field_defaults)
print("_ExceptionTableEntry:", dis._ExceptionTableEntry._fields,
      dis._ExceptionTableEntry(0, 4, 8, 1, True))

ins1 = dis.Instruction("LOAD_CONST", 100, 1, 42, "42", 0, 5, False)
ins2 = dis.Instruction("RETURN_VALUE", 83, None, None, "", 2, None, True, p_full)
ins3 = dis.Instruction("JUMP_BACKWARD", 140, 7, 2, "to 2", 123456, 1234, True)
ins4 = dis.Instruction("NOP", 9, 0, 0, "", 4, 7, False)
print("Instruction:", ins1, isinstance(ins1, tuple), ins1.positions, ins1 == tuple(ins1))
print("Instruction fields:", ins2.opname, ins2.opcode, ins2.arg, ins2.argval,
      repr(ins2.argrepr), ins2.offset, ins2.starts_line, ins2.is_jump_target,
      ins2.positions)
for ins in (ins1, ins2, ins3, ins4):
    print("_disassemble", repr(ins._disassemble()))
    print("  no lineno", repr(ins._disassemble(lineno_width=0)))
    print("  current  ", repr(ins._disassemble(mark_as_current=True)))
    print("  widths   ", repr(ins._disassemble(6, True, 8)))
    print("  narrow   ", repr(ins._disassemble(1, False, 1)))
    print("  negative ", repr(ins._disassemble(-4, 0, -2)))
    print("  kw       ", repr(ins._disassemble(offset_width=6, lineno_width=4)))
print("_disassemble errors:",
      expect_exc(dis.Instruction("X", 1, 5, None, 7, 0, None, False)._disassemble),
      expect_exc(ins1._disassemble, 1.5),
      expect_exc(ins1._disassemble, 3, False, "w"),
      expect_exc(ins1._disassemble, 1, 2, 3, 4),
      expect_exc(ins1._disassemble, bogus=1))


# -- 4. CPython 3.12 bytecode strings --------------------------------------------

op = dis._all_opmap


def b(*pairs):
    out = bytearray()
    for item in pairs:
        if isinstance(item, str):
            out += bytes([op[item], 0])
        elif isinstance(item, tuple):
            out += bytes([op[item[0]], item[1]])
        else:
            out += bytes(item)
    return bytes(out)


CACHE2 = [1, 0]          # one inline-cache code unit, counter = 1
raw = b(
    ("RESUME", 0),                                   # 0
    ("LOAD_CONST", 1),                               # 2
    ("LOAD_GLOBAL", 1), CACHE2, [0, 0] * 3,          # 4 (+4 caches)
    ("POP_JUMP_IF_FALSE", 3),                        # 14 -> 22
    ("LOAD_FAST", 0),                                # 16
    ("STORE_FAST", 1),                               # 18
    ("JUMP_BACKWARD", 4),                            # 20 -> 14
    ("COMPARE_OP", 0x28), CACHE2,                    # 22
    ("BINARY_OP", 0), [0, 0],                        # 26
    ("BINARY_OP_ADD_INT", 10), [0, 0],               # 30 (specialized)
    ("EXTENDED_ARG", 1), ("LOAD_FAST", 2),           # 34, 36 (arg 258)
    ("FORMAT_VALUE", 6),                             # 38
    ("MAKE_FUNCTION", 9),                            # 40
    ("CALL_INTRINSIC_1", 1),                         # 42
    ("CALL_INTRINSIC_2", 1),                         # 44
    ("LOAD_ATTR", 3), [0, 0] * 9,                    # 46 (+9 caches)
    ("LOAD_SUPER_ATTR", 5), [0, 0],                  # 66
    ("LOAD_DEREF", 3),                               # 70
    ("FOR_ITER", 1), [0, 0],                         # 72 -> 78
    ("JUMP_FORWARD", 0),                             # 76
    ("STORE_NAME", 0),                               # 78
    ("STORE_GLOBAL", 1),                             # 80
    ("RETURN_CONST", 0),                             # 82
    ("CACHE", 0),                                    # 84
)
print("raw len:", len(raw))
print("findlabels raw:", dis.findlabels(raw))
print("findlabels list:", dis.findlabels(list(raw)))
print("unpack_opargs:", list(dis._unpack_opargs(raw)))
print("unpack_opargs extended:", list(dis._unpack_opargs(bytes(
    [op["EXTENDED_ARG"], 255, op["EXTENDED_ARG"], 255,
     op["EXTENDED_ARG"], 255, op["LOAD_CONST"], 255,
     op["EXTENDED_ARG"], 128, op["LOAD_CONST"], 0]))))
print("findlabels errors:", expect_exc(dis.findlabels, (lambda: 0).__code__),
      expect_exc(dis.findlabels, None), expect_exc(dis.findlabels, "ab"),
      expect_exc(dis.findlabels, bytes([op["LOAD_CONST"]])),
      expect_exc(dis.findlabels, [op["LOAD_CONST"], 0, 300, 0]))
print("unpack lazy:", type(dis._unpack_opargs(5)).__name__,
      expect_exc(list, dis._unpack_opargs(5)))

for kwargs in ({}, {"show_caches": True}):
    buf = io.StringIO()
    dis.dis(raw, file=buf, **kwargs)
    print(f"dis(raw, {kwargs}):")
    print(buf.getvalue(), end="")
buf = io.StringIO()
dis.dis(bytearray(raw[:12]), file=buf)
print("dis(bytearray):")
print(buf.getvalue(), end="")

names = ("print", "len", "x", "attr", "sup", "g")
consts = (None, 42, "s")
varnames = ("a", "b") + tuple("v%d" % i for i in range(300))
for show_caches in (False, True):
    print(f"_get_instructions_bytes(show_caches={show_caches}):")
    for ins in dis._get_instructions_bytes(
            raw, varnames.__getitem__, names, consts,
            {0: 1, 4: 2, 22: 5, 78: 1500}, 10,
            exception_entries=[dis._ExceptionTableEntry(2, 6, 72, 0, False)],
            co_positions=iter([(1, 1, 0, 4)] * 3 + [(2, 3, None, 7)] * 100),
            show_caches=show_caches):
        print("  ", ins)
print("unknown names/consts:", [
    (i.opname, i.argval is dis.UNKNOWN, i.argrepr)
    for i in dis._get_instructions_bytes(raw[:20])
])
print("_get_instructions_bytes lazy:",
      type(dis._get_instructions_bytes(5)).__name__,
      expect_exc(list, dis._get_instructions_bytes(5)),
      expect_exc(list, dis._get_instructions_bytes(raw[:4], names=5)))

for lasti in (-1, 0, 6, 12, 13, 22):
    buf = io.StringIO()
    dis._disassemble_bytes(raw[:30], lasti, varnames.__getitem__, names,
                           consts, {0: 1, 14: 3, 22: 1200}, file=buf,
                           line_offset=2,
                           exception_entries=[dis._ExceptionTableEntry(2, 6, 22, 1, True)])
    print(f"_disassemble_bytes(lasti={lasti}):")
    print(buf.getvalue(), end="")
buf = io.StringIO()
dis._disassemble_bytes(raw[:30], 26, show_caches=True, file=buf)
print("_disassemble_bytes(show_caches, lasti=26):")
print(buf.getvalue(), end="")

print("helpers:",
      dis._deoptop(op["BINARY_OP_ADD_INT"]), dis._deoptop(op["SEND_GEN"]),
      dis._deoptop(5), expect_exc(dis._deoptop, 300), dis._deoptop(-1),
      expect_exc(dis._deoptop, "a"),
      dis._is_backward_jump(op["JUMP_BACKWARD"]),
      dis._is_backward_jump(op["JUMP_BACKWARD_NO_INTERRUPT"]),
      dis._is_backward_jump(op["JUMP_FORWARD"]),
      expect_exc(dis._is_backward_jump, 300))
print("const/name info:",
      dis._get_const_value(op["LOAD_CONST"], 1, consts),
      dis._get_const_value(op["LOAD_CONST"], 1, None) is dis.UNKNOWN,
      expect_exc(dis._get_const_value, op["POP_TOP"], 0, consts),
      expect_exc(dis._get_const_value, op["LOAD_CONST"], 9, consts),
      dis._get_const_info(op["LOAD_CONST"], 2, consts),
      dis._get_const_info(op["LOAD_CONST"], 2, None)[1],
      dis._get_name_info(1, names.__getitem__),
      dis._get_name_info(1, None)[1],
      dis._get_name_info(3, lambda i, **kw: (i, sorted(kw)), a=1, b=2))
print("varints:", dis._parse_varint(iter([5])), dis._parse_varint(iter([0x41, 0x24])),
      dis._parse_varint(iter([0x7f, 0x7f, 0x01])),
      expect_exc(dis._parse_varint, iter([0x41])),
      expect_exc(dis._parse_varint, iter([])))


class FakeCode:
    """A code-like object carrying CPython 3.12 bytecode."""

    __slots__ = (
        "co_code", "co_names", "co_consts", "co_varnames", "co_cellvars",
        "co_freevars", "co_exceptiontable", "co_firstlineno", "co_name",
        "co_filename", "co_argcount", "co_posonlyargcount",
        "co_kwonlyargcount", "co_nlocals", "co_stacksize", "co_flags",
        "_lines", "_positions",
    )

    def __init__(self, code, lines, exceptiontable=b"", consts=consts):
        self.co_code = code
        self.co_names = names
        self.co_consts = consts
        self.co_varnames = ("a", "b", "c")
        self.co_cellvars = ("cell",)
        self.co_freevars = ("free",)
        self.co_exceptiontable = exceptiontable
        self.co_firstlineno = 10
        self.co_name = "fake"
        self.co_filename = "<fake>"
        self.co_argcount = 2
        self.co_posonlyargcount = 1
        self.co_kwonlyargcount = 0
        self.co_nlocals = 3
        self.co_stacksize = 4
        self.co_flags = 3 | 32
        self._lines = lines
        self._positions = [(10 + i // 8, 10 + i // 8, i % 5, i % 5 + 3)
                           for i in range(len(code) // 2)]

    def co_lines(self):
        return iter(self._lines)

    def co_positions(self):
        return iter(self._positions)

    def _varname_from_oparg(self, i):
        return (self.co_varnames + self.co_cellvars + self.co_freevars)[i]

    def __repr__(self):
        return "<fake code>"


fake_raw = raw[:34] + b(("LOAD_FAST", 2)) + raw[38:]
exc_table = bytes([0x80 | 1, 2, 5, 3, 0x80 | 0x41, 0x24, 1, 11, 0])
fake = FakeCode(fake_raw, [(0, 4, 10), (4, 14, 11), (14, 22, None),
                           (22, 40, 12), (40, 46, 12), (46, 86, 13)],
                exc_table)
print("_parse_exception_table:", dis._parse_exception_table(fake))
print("_parse_exception_table partial:",
      dis._parse_exception_table(FakeCode(b"", [], bytes([0x81, 2, 5]))))
print("findlinestarts(fake):", list(dis.findlinestarts(fake)))
print("findlinestarts lazy:", type(dis.findlinestarts(123)).__name__,
      expect_exc(list, dis.findlinestarts(123)))
for x in (fake, dis.Bytecode(fake, current_offset=46)):
    buf = io.StringIO()
    if isinstance(x, dis.Bytecode):
        print("Bytecode(fake).dis():")
        print(x.dis(), end="")
    else:
        dis.disassemble(fake, 22, file=buf)
        print("disassemble(fake, 22):")
        print(buf.getvalue(), end="")
buf = io.StringIO()
dis.dis(fake, file=buf, show_caches=True)
print("dis(fake, show_caches=True):")
print(buf.getvalue(), end="")
fake_instrs = list(dis.get_instructions(fake, first_line=100))
print("get_instructions(fake, first_line=100):", len(fake_instrs))
for ins in fake_instrs[:6]:
    print("  ", ins)
bc_fake = dis.Bytecode(fake, first_line=1)
print("Bytecode(fake):", repr(bc_fake), bc_fake.first_line, bc_fake._line_offset,
      bc_fake.current_offset, bc_fake.exception_entries,
      bc_fake._linestarts, bc_fake.show_caches, bc_fake.adaptive)
print("Bytecode(fake) vars:", list(vars(bc_fake)))
print("Bytecode(fake) iter:", list(bc_fake)[:3])
print("Bytecode(fake).info():")
print(bc_fake.info())
print("code_info(fake) == info:", dis.code_info(fake) == bc_fake.info())
buf = io.StringIO()
dis.show_code(fake, file=buf)
print("show_code(fake):", buf.getvalue() == bc_fake.info() + "\n")

store_code = FakeCode(b(("LOAD_CONST", 0), ("STORE_NAME", 2), ("LOAD_CONST", 1),
                        ("STORE_GLOBAL", 0), ("EXTENDED_ARG", 0), ("STORE_NAME", 3)),
                      [])
print("_find_store_names:", list(dis._find_store_names(store_code)))
import_code = FakeCode(
    b(("LOAD_CONST", 0), ("LOAD_CONST", 1), ("IMPORT_NAME", 2), ("STORE_NAME", 2),
      ("LOAD_CONST", 2), ("LOAD_CONST", 0), ("IMPORT_NAME", 0), "POP_TOP",
      ("LOAD_FAST", 0), ("LOAD_CONST", 0), ("IMPORT_NAME", 1)),
    [], consts=(0, ("a", "b"), 1))
print("_find_imports:", list(dis._find_imports(import_code)))
print("_find lazy:", type(dis._find_imports(5)).__name__,
      expect_exc(list, dis._find_imports(5)),
      expect_exc(list, dis._find_store_names(5)))


# -- 5. Functions, classes, source strings (PyRust code objects) -----------------

def sample_fn(a, /, b, *, c=1, **kw):
    total = a + b + c
    for i in range(3):
        if i % 2 == 0:
            total += i
    return total


def lines_fn(a):
    b = a + 1
    c = b * 2
    return c


def outer_fn(x):
    def inner_fn(y):
        return x + y
    return inner_fn


def gen_fn(n):
    yield n


async def coro_fn(x):
    return x


class SampleClass:
    attr = 5

    def method(self, v):
        return v + 1

    @staticmethod
    def smethod(v):
        return v + 2

    @classmethod
    def cmethod(cls, v):
        return v + 3


def header(text, count=8):
    return [line.split(":", 1)[0] for line in text.splitlines()[:count]]


info = dis.code_info(sample_fn)
print("code_info header:", header(info))
print("code_info values:", [line for line in info.splitlines()
                            if line.startswith(("Name:", "Argument count:",
                                                "Positional-only", "Kw-only",
                                                "Flags:"))])
print("code_info sections:", [line for line in info.splitlines()
                              if not line.startswith(" ") and line.endswith(":")])
print("code_info lines_fn varnames:", dis.code_info(lines_fn).split("Variable names:\n")[1].splitlines())
print("code_info closures:",
      "Cell variables:\n   0: x" in dis.code_info(outer_fn),
      "Free variables:\n   0: x" in dis.code_info(outer_fn(1)))
gen = gen_fn(1)
coro = coro_fn(1)
print("code_info names:", [dis.code_info(obj).splitlines()[0] for obj in (
    sample_fn, SampleClass().method, SampleClass.smethod, SampleClass.cmethod,
    gen, coro, "x = 1", sample_fn.__code__)])
print("code_info generator flags:",
      "GENERATOR" in dis.code_info(gen), "COROUTINE" in dis.code_info(coro))
coro.close()
buf = io.StringIO()
dis.show_code(sample_fn, file=buf)
print("show_code:", buf.getvalue() == info + "\n")
print("code_info errors:", expect_exc(dis.code_info, 123), expect_exc(dis.code_info, None),
      expect_exc(dis.code_info, [1]))

insns = list(dis.get_instructions(sample_fn))
print("get_instructions:", len(insns) > 0,
      all(type(i) is dis.Instruction for i in insns),
      all(isinstance(i.opname, str) and i.opname for i in insns),
      all(isinstance(i.opcode, int) for i in insns),
      all(i.arg is None or isinstance(i.arg, int) for i in insns),
      all(isinstance(i.argrepr, str) for i in insns),
      all(isinstance(i.offset, int) and i.offset % 2 == 0 for i in insns),
      all(insns[k].offset < insns[k + 1].offset for k in range(len(insns) - 1)),
      insns[0].offset == 0,
      all(type(i.is_jump_target) is bool for i in insns),
      any(i.is_jump_target for i in insns),
      all(type(i.positions) is dis.Positions for i in insns),
      all(i.starts_line is None or isinstance(i.starts_line, int) for i in insns))
starts = dict(dis.findlinestarts(sample_fn.__code__))
print("starts_line == findlinestarts:", all(
    i.starts_line == starts.get(i.offset) for i in insns))
shifted = list(dis.get_instructions(sample_fn, first_line=100))
delta = 100 - sample_fn.__code__.co_firstlineno
print("first_line:", all(
    (a.starts_line is None and b.starts_line is None) or a.starts_line + delta == b.starts_line
    for a, b in zip(insns, shifted)), len(shifted) == len(insns))
print("get_instructions lazy:", type(dis.get_instructions(sample_fn)).__name__)
print("get_instructions errors:", expect_exc(dis.get_instructions, 123),
      expect_exc(dis.get_instructions, sample_fn, 1),
      expect_exc(dis.get_instructions, sample_fn, bogus=1))

code = lines_fn.__code__
ls = list(dis.findlinestarts(code))
print("findlinestarts:", all(type(o) is int and type(n) is int for o, n in ls),
      all(ls[k][0] < ls[k + 1][0] for k in range(len(ls) - 1)),
      all(o % 2 == 0 for o, _ in ls),
      sorted({n - code.co_firstlineno for _, n in ls} - {0}))
print("findlabels(co_code):", type(dis.findlabels(sample_fn.__code__.co_code)).__name__)

bc = dis.Bytecode(sample_fn)
print("Bytecode:", repr(bc).startswith("Bytecode(<function sample_fn at "),
      bc.codeobj is sample_fn.__code__,
      bc.first_line == sample_fn.__code__.co_firstlineno,
      bc._line_offset, bc.current_offset, bc.show_caches, bc.adaptive,
      type(bc.exception_entries).__name__,
      bc._linestarts == starts,
      bc.info() == info,
      list(bc) == insns,
      list(vars(bc)))
bc_text = bc.dis()
print("Bytecode.dis:", type(bc_text).__name__,
      len(bc_text.strip().splitlines()) >= len(insns),
      bc_text.endswith("\n"))
first = insns[0]
marked = dis.Bytecode(sample_fn, current_offset=first.offset).dis()
print("Bytecode current_offset:", marked.count("-->"), "-->" not in bc_text)
print("Bytecode first_line:", dis.Bytecode(sample_fn, first_line=50).first_line,
      dis.Bytecode(sample_fn, first_line=50)._line_offset
      == 50 - sample_fn.__code__.co_firstlineno)
bc_str = dis.Bytecode("a = 1 + 2")
print("Bytecode(str):", repr(bc_str), len(list(bc_str)) > 0,
      bc_str.codeobj.co_name, bc_str.codeobj.co_filename,
      len(bc_str.dis().strip()) > 0)
print("Bytecode errors:", expect_exc(dis.Bytecode, 123),
      expect_exc(dis.Bytecode, sample_fn, 5),
      expect_exc(dis.Bytecode))

for label, obj in [
    ("function", sample_fn),
    ("method", SampleClass().method),
    ("staticmethod", SampleClass.smethod),
    ("classmethod", SampleClass.cmethod),
    ("code", sample_fn.__code__),
    ("generator", gen),
    ("expr_str", "1 + 2"),
    ("stmt_str", "x = 1\ny = x + 2"),
    ("compiled", compile("z = 3 * 4", "<test>", "exec")),
]:
    buf = io.StringIO()
    dis.dis(obj, file=buf)
    print("dis", label, len(buf.getvalue().strip()) > 0)

buf = io.StringIO()
dis.dis(SampleClass, file=buf)
print("dis(class):", [line for line in buf.getvalue().splitlines()
                      if line.startswith("Disassembly of")])
mod = type(sys)("fake_module")
mod.f = lines_fn
mod.g = sample_fn
mod.x = 3
buf = io.StringIO()
dis.dis(mod, file=buf)
print("dis(module):", [line for line in buf.getvalue().splitlines()
                       if line.startswith("Disassembly of")])

rec_all = io.StringIO()
dis.dis(outer_fn, file=rec_all)
rec_0 = io.StringIO()
dis.dis(outer_fn, file=rec_0, depth=0)
print("dis(depth):",
      "Disassembly of <code object inner_fn" in rec_all.getvalue(),
      "Disassembly of <code object inner_fn" in rec_0.getvalue())
buf = io.StringIO()
dis.disassemble(sample_fn.__code__, file=buf)
print("disassemble:", len(buf.getvalue().strip()) > 0)

print("dis errors:", expect_exc(dis.dis, 123), expect_exc(dis.dis, 1.5),
      expect_exc(dis.dis, 1, 2), expect_exc(dis.dis, foo=1),
      expect_exc(dis.disassemble, 5), expect_exc(dis.disassemble))

stdout_buf = io.StringIO()
with contextlib.redirect_stdout(stdout_buf):
    dis.dis(lines_fn)
    dis.show_code(lines_fn)
print("dis to stdout:", len(stdout_buf.getvalue()) > 0,
      stdout_buf.getvalue().endswith(dis.code_info(lines_fn) + "\n"))


# -- 6. Tracebacks ----------------------------------------------------------------

def boom():
    return 1 / 0


def caller():
    try:
        return boom()
    except ZeroDivisionError as exc:
        return exc.__traceback__


tb = caller()
bc_tb = dis.Bytecode.from_traceback(tb)
print("from_traceback:", bc_tb.codeobj.co_name, type(bc_tb.current_offset).__name__,
      len(list(bc_tb)) > 0)
tb_buf = io.StringIO()
dis.distb(tb, file=tb_buf)
print("distb(tb):", len(tb_buf.getvalue().strip()) > 0)

saved_last_tb = getattr(sys, "last_traceback", None)
saved_last_exc = getattr(sys, "last_exc", None)
for name in ("last_traceback", "last_exc"):
    if hasattr(sys, name):
        delattr(sys, name)
try:
    print("distb no last:", expect_exc(dis.distb))
    print("dis() no last:", expect_exc(dis.dis))
    try:
        dis.distb()
    except RuntimeError as e:
        print("distb from None:", e.__cause__, e.__suppress_context__,
              type(e.__context__).__name__)
    sys.last_traceback = tb
    last_buf = io.StringIO()
    dis.dis(file=last_buf)
    print("dis() with sys.last_traceback:", len(last_buf.getvalue().strip()) > 0)
finally:
    for name in ("last_traceback", "last_exc"):
        if hasattr(sys, name):
            delattr(sys, name)
    if saved_last_tb is not None:
        sys.last_traceback = saved_last_tb
    if saved_last_exc is not None:
        sys.last_exc = saved_last_exc


# -- 7. main() --------------------------------------------------------------------

with tempfile.TemporaryDirectory() as tmp:
    path = os.path.join(tmp, "prog.py")
    with open(path, "w") as f:
        f.write("x = 1\nprint(x)\n")
    saved_argv = sys.argv
    sys.argv = ["dis", path]
    out = io.StringIO()
    try:
        with contextlib.redirect_stdout(out):
            dis.main()
    finally:
        sys.argv = saved_argv
    print("main:", len(out.getvalue().strip()) > 0, "print" in out.getvalue())
print("main args:", expect_exc(dis.main, 1))
