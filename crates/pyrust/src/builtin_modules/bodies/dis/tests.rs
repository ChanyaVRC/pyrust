//! Unit tests for the PyRust-specific side of the native `dis` port: the
//! disassembly of PyRust's own register bytecode (which the CPython parity
//! fixture cannot pin, since CPython compiles to different instructions),
//! plus the opcode tables and the exception-table parser.

use crate::interpreter::Interpreter;

use super::bytecode::{ExcEntry, parse_exception_bytes};
use super::tables;

fn run(src: &str) {
    let mut interp = Interpreter::default();
    if let Err(err) = interp.exec_source(src, None, None) {
        panic!("dis unit test failed: {err:?}");
    }
}

#[test]
fn get_instructions_reports_pyrust_register_instructions() {
    run(r#"
import dis

def f(a):
    b = a + 1
    return b

ins = list(dis.get_instructions(f))
assert all(type(i) is dis.Instruction for i in ins)
first, last = ins[0], ins[-1]
# `a + 1`: PyRust's register form with the constant folded into the op.
assert (first.opname, first.opcode, first.arg, first.argval) == (
    "BINARY_OP_CONST", 13, 0, "+"), first
assert first.argrepr.startswith("+ (r0, 1 -> r"), first
assert (first.offset, first.starts_line) == (0, 5), first
assert last.opname == "RETURN_VALUE" and last.starts_line == 6, last
assert last.argrepr == "r%d" % last.arg, last
# Byte offsets (two per instruction) agree with co_lines() / findlinestarts().
assert [i.offset for i in ins] == list(range(0, 2 * len(ins), 2)), ins
starts = dict(dis.findlinestarts(f.__code__))
assert starts == {0: 5, last.offset: 6}, starts
assert all(i.starts_line == starts.get(i.offset) for i in ins)
# Positions come from co_positions().
assert [tuple(i.positions) for i in ins] == list(f.__code__.co_positions())
shifted = [i.starts_line for i in dis.get_instructions(f, first_line=100)]
assert shifted == [None if s is None else s + 96 for s in (i.starts_line for i in ins)]
assert shifted[0] == 101 and shifted[-1] == 102, shifted
"#);
}

#[test]
fn jump_operands_are_raw_deltas_resolved_to_byte_offsets() {
    run(r#"
import dis

def loop(n):
    t = 0
    while t < n:
        t += 1
    return t

ins = list(dis.get_instructions(loop))
offsets = {i.offset for i in ins}
jumps = [i for i in ins if "JUMP" in i.opname]
assert jumps, ins
for i in jumps:
    # arg is the relative instruction delta, argval the target byte offset.
    assert i.argval == i.offset + 2 + i.arg * 2, i
    assert ("to %d" % i.argval) in i.argrepr, i
    if i.argval in offsets:
        target = next(j for j in ins if j.offset == i.argval)
        assert target.is_jump_target, (i, target)
targets = {i.argval for i in jumps}
assert all(i.is_jump_target == (i.offset in targets) for i in ins), ins
"#);
}

#[test]
fn exception_table_lists_handler_ranges_with_zero_depth() {
    run(r#"
import dis, io

def guarded(a):
    try:
        x = 1 / a
    except ZeroDivisionError:
        x = None
    return x

buf = io.StringIO()
dis.dis(guarded, file=buf)
text = buf.getvalue()
head, table = text.split("ExceptionTable:\n")
rows = table.splitlines()
assert len(rows) == 1, rows
start, _, end, _, target, depth = rows[0].split()
assert depth == "[0]", rows
ins = {i.offset: i for i in dis.get_instructions(guarded)}
assert int(start) in ins and int(end) in ins, (rows, sorted(ins))
assert ins[int(target)].is_jump_target, ins[int(target)]
assert ins[int(target)].opname == "LOAD_GLOBAL", ins[int(target)]
assert any(i.opname == "MATCH_EXCEPT" for i in ins.values())
# The table is PyRust's own: co_exceptiontable stays empty.
assert dis.Bytecode(guarded).exception_entries == []
"#);
}

#[test]
fn dis_recurses_into_functions_pyrust_keeps_out_of_co_consts() {
    run(r#"
import dis, io

def outer(x):
    def inner(y):
        return x + y
    class Local:
        pass
    return inner, Local

assert not [c for c in outer.__code__.co_consts if hasattr(c, "co_code")]
buf = io.StringIO()
dis.dis(outer, file=buf)
text = buf.getvalue()
assert "MAKE_FUNCTION" in text and "outer.<locals>.inner -> r" in text, text
assert "Disassembly of <code object inner at " in text, text
assert "LOAD_CELL                0 (x -> r" in text, text
shallow = io.StringIO()
dis.dis(outer, file=shallow, depth=0)
assert "Disassembly of" not in shallow.getvalue()

module = compile("def g():\n    return 1\nclass K:\n    def m(self):\n        return 2\n", "<m>", "exec")
buf = io.StringIO()
dis.dis(module, file=buf)
text = buf.getvalue()
for name in ("g", "K", "m"):
    assert "Disassembly of <code object %s at " % name in text, (name, text)
"#);
}

#[test]
fn current_offset_marks_exactly_one_instruction() {
    run(r#"
import dis

def loop(n):
    t = 0
    while t < n:
        t += 1
    return t

lines = dis.Bytecode(loop, current_offset=4).dis().splitlines()
marked = [line for line in lines if "-->" in line]
assert len(marked) == 1 and marked[0].split()[1] == "4", marked
assert "-->" not in dis.Bytecode(loop).dis()
"#);
}

#[test]
fn tracebacks_disassemble_the_failing_function() {
    run(r#"
import dis, io

def boom():
    return 1 / 0

try:
    boom()
except ZeroDivisionError as e:
    tb = e.__traceback__

bc = dis.Bytecode.from_traceback(tb)
assert bc.codeobj.co_name == "boom", bc.codeobj
names = [i.opname for i in bc]
assert "BINARY_OP_CONST" in names and names[-1] == "RETURN_VALUE", names
buf = io.StringIO()
dis.distb(tb.tb_next, file=buf)
assert "BINARY_OP_CONST" in buf.getvalue(), buf.getvalue()
"#);
}

#[test]
fn constants_use_python_reprs() {
    run(r#"
import dis

def consts():
    a = 'x\ty'
    b = 1e20
    return a, b

reprs = [i.argrepr.rsplit(" -> r", 1)[0]
         for i in dis.get_instructions(consts) if i.opname == "LOAD_CONST"]
assert reprs[:2] == ["'x\\ty'", "1e+20"], reprs
values = [i.argval for i in dis.get_instructions(consts) if i.opname == "LOAD_CONST"]
assert values[:2] == ['x\ty', 1e20], values
"#);
}

#[test]
fn opcode_tables_fill_the_specialized_slots_like_cpython() {
    let tables = &*tables::TABLES;
    assert_eq!(tables.all_opname.len(), 267);
    assert_eq!(tables.all_opname[6], "BINARY_OP_ADD_FLOAT");
    assert_eq!(tables.all_opname[168], "SEND_GEN");
    assert_eq!(tables.filled.last(), Some(&(168, "SEND_GEN")));
    assert_eq!(tables.all_opname[177], "<177>");
    assert_eq!(tables.opname[6], "<6>");
    // `_deoptop`: specialized instructions map to their family.
    assert_eq!(super::bytecode::deoptop(6).ok(), Some(tables::BINARY_OP));
    assert_eq!(super::bytecode::deoptop(168).ok(), Some(tables::SEND));
    assert_eq!(super::bytecode::deoptop(-1).ok(), Some(-1));
    assert!(super::bytecode::deoptop(267).is_err());
    assert_eq!(tables::inline_cache_entries(tables::LOAD_GLOBAL), 4);
    assert_eq!(tables::inline_cache_entries(tables::LOAD_ATTR), 9);
    assert_eq!(tables::inline_cache_entries(tables::LOAD_CONST), 0);
    assert!(tables::in_hasarg(tables::EXTENDED_ARG_OP));
    assert!(!tables::in_hasarg(177));
    assert!(tables::is_backward_jump(tables::JUMP_BACKWARD));
    assert!(!tables::is_backward_jump(tables::FOR_ITER));
}

#[test]
fn exception_table_bytes_drop_a_truncated_entry() {
    let bytes = [0x81, 2, 5, 3, 0x80 | 0x41, 0x24, 1, 11, 0, 0x81, 2];
    let entries = parse_exception_bytes(bytes.iter().map(|&b| i64::from(b)));
    assert_eq!(
        entries,
        vec![
            ExcEntry {
                start: 2,
                end: 6,
                target: 10,
                depth: 1,
                lasti: true,
            },
            ExcEntry {
                start: 200,
                end: 202,
                target: 22,
                depth: 0,
                lasti: false,
            },
        ]
    );
}

#[test]
fn raw_bytecode_offsets_follow_inline_caches() {
    let mut interp = Interpreter::default();
    // LOAD_GLOBAL (4 caches), POP_JUMP_IF_FALSE 0, RETURN_VALUE
    let mut code = vec![116u8, 1];
    code.extend([0u8; 8]);
    code.extend([114, 0, 83, 0]);
    let value = crate::value::Value::bytes(code);
    let labels = super::bytecode::findlabels(&mut interp, &value).expect("findlabels");
    assert_eq!(labels, vec![12]);
    let opargs = super::bytecode::all_opargs(&mut interp, &value).expect("unpack");
    assert_eq!(opargs, vec![(116, Some(1)), (114, Some(0)), (83, None)]);
}

#[test]
fn dis_renders_jump_if_not_seq_entry_guard() {
    run(r#"
import dis

src = (
    "d = {0: 1, 1: 2}\n"
    "total = 0\n"
    "for i in range(2):\n"
    "    total += d[i]\n"
)
code = compile(src, "<seq_guard>", "exec")
ins = list(dis.get_instructions(code))
by_off = {i.offset: i for i in ins}
seq_guards = [i for i in ins if i.opname == "JUMP_IF_NOT_SEQ"]
assert len(seq_guards) == 1, [i.opname for i in ins]
g = seq_guards[0]
assert g.argval in by_off, (g, sorted(by_off))
assert by_off[g.argval].is_jump_target, by_off[g.argval]
assert by_off[g.argval].opname == "FOR_ITER", by_off[g.argval]
assert "-> to " in g.argrepr, g.argrepr
range_guards = [i for i in ins if i.opname == "JUMP_IF_ITER_NOT_INT_RANGE"]
assert len(range_guards) == 1 and g.offset < range_guards[0].offset, (g, range_guards)
"#);
}

#[test]
fn dis_shows_unversioned_fallback_backedge_bypasses_guard_chain() {
    run(r#"
import dis

src = (
    "xs = [1.0, 2.0, 3.0]\n"
    "total = 0.0\n"
    "for x in xs:\n"
    "    total += x\n"
)
code = compile(src, "<no_rerun_guards>", "exec")
ins = list(dis.get_instructions(code))
by_off = {i.offset: i for i in ins}
range_guard = next(i for i in ins if i.opname == "JUMP_IF_ITER_NOT_INT_RANGE")
# First FOR_ITER after the guard chain is the unversioned fallback loop header.
slow_for = next(i for i in ins if i.offset > range_guard.offset and i.opname == "FOR_ITER")
slow_exit_off = slow_for.argval
# The fallback loop closes with FOR_ITER_BACK targeting slow_for.offset + 2,
# never jumping back to range_guard.offset.
slow_back = by_off[slow_exit_off - 2]
assert slow_back.opname == "FOR_ITER_BACK", (slow_for, slow_back, ins)
assert slow_back.argval == slow_for.offset + 2, (slow_for, slow_back)
assert slow_back.argval > range_guard.offset, (range_guard, slow_back)
assert not range_guard.is_jump_target, (range_guard, ins)
"#);
}

#[test]
fn dis_renders_fused_for_iter_back_int_on_the_indexed_seq_copy() {
    run(r#"
import dis

src = (
    "xs = [1, 2, 3]\n"
    "total = 0\n"
    "for x in xs:\n"
    "    total += x\n"
)
code = compile(src, "<fused_back_edge>", "exec")
ins = list(dis.get_instructions(code))
by_off = {i.offset: i for i in ins}
fused = [i for i in ins if i.opname == "FOR_ITER_BACK_INT"]
assert len(fused) == 1, [i.opname for i in ins]
back = fused[0]
# It loops onto the body-start int guard right after the copy's FOR_ITER ...
guard = by_off[back.argval]
assert guard.opname == "JUMP_IF_NOT_INT", (back, guard)
assert guard.is_jump_target, guard
header = by_off[back.argval - 2]
assert header.opname == "FOR_ITER" and header.argval == back.offset + 2, (header, back)
# ... and an int element resumes one past the guard, also a jump target.
skip = by_off[back.argval + 2]
assert skip.is_jump_target, skip
assert back.argrepr.endswith("int to %d" % skip.offset), back.argrepr
# The back-edge takes over its header's line, like FOR_ITER_BACK.
assert back.positions.lineno == header.positions.lineno, (back.positions, header.positions)
# The unversioned loop and the int-range copy keep the plain back-edge.
assert sum(i.opname == "FOR_ITER_BACK" for i in ins) == 2, [i.opname for i in ins]
"#);
}
