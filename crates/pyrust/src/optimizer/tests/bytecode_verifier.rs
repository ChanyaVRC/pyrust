use super::*;
use crate::bytecode::validate::validate_bytecode_invariants;
use crate::bytecode::{
    CallMethodExpandedDesc, CallMethodKwDesc, CaptureSource, ColTable, EXC_NO_HANDLER,
    IntRangeExactGuard, LinenoTable, MAX_FRAME_REGS, MakeFunctionDesc, MatchExceptStarDesc,
};
use crate::value::Value;

fn minimal_valid_code(insns: Vec<Insn>) -> FnCode {
    let mut code = compile_fn("pass\n");
    code.insns = insns;
    code.descs.clear();
    code.consts.clear();
    code.names.clear();
    code.fn_protos.clear();
    code.cell_slots.clear();
    code.own_cell_count = 0;
    code.num_locals = 1;
    code.num_regs = 2;
    code.num_iters = 1;
    code.lineno_table = LinenoTable::empty();
    code.col_table = ColTable::empty();
    code.exc_table.clear();
    code.has_exc_handlers = false;
    code
}

fn validate_tree(code: &FnCode) {
    validate_bytecode_invariants(code)
        .unwrap_or_else(|err| panic!("expected valid bytecode for {}: {err}", code.qualname));
    for proto in &code.fn_protos {
        validate_tree(&proto.code);
    }
}

// ── Positive tests ───────────────────────────────────────────────────────────

#[test]
fn valid_compiled_and_optimized_functions_pass_verifier() {
    let sources = [
        // Arithmetic, branches, loops, int-loop versioning, for-loop rotation.
        "def f(n):\n    total = 0\n    for i in range(n):\n        if i % 2 == 0:\n            total += i\n    return total\n",
        // Closures & cell/freevar capture.
        "def outer(x):\n    y = x + 1\n    def inner(z):\n        nonlocal y\n        y += z\n        return x + y\n    return inner\n",
        // Try / except / finally / except*.
        "def handle(x):\n    try:\n        return 1 // x\n    except ZeroDivisionError as e:\n        return str(e)\n    finally:\n        _ = 1\n",
        // Generators & yield from.
        "def sub(n):\n    for i in range(n):\n        yield i\ndef gen(n):\n    yield from sub(n)\n",
        // Class body, f-strings, keyword/splat calls, type-is & builtin fusion.
        "class Box:\n    def __init__(self, v):\n        self.v = v\n    def show(self, a, *args, k=1, **kw):\n        if type(a) is int and isinstance(a, (int, str)):\n            return f'{self.v}:{len(args)}:{k}'\n        return ''\n",
        // Structural pattern matching.
        "def match_it(v):\n    match v:\n        case [a, b]:\n            return a + b\n        case {'x': x}:\n            return x\n        case _:\n            return 0\n",
    ];

    for src in sources {
        let compiled = compile_fn(src);
        validate_tree(&compiled);
        let optimized = optimize(compiled);
        validate_tree(&optimized);
    }
}

#[test]
fn valid_end_of_stream_jump_and_balanced_dynamic_except_pass() {
    let mut code = minimal_valid_code(vec![
        Insn::SetupExcept(2), // handler at pc 3
        Insn::PopExcept,
        Insn::Jump(1), // target pc 4 == insns.len() (normal exit)
        Insn::ReturnNone,
    ]);
    code.has_exc_handlers = true;
    assert_eq!(validate_bytecode_invariants(&code), Ok(()));
}

#[test]
fn valid_isinstance_global_with_sentinel_t1_passes() {
    let mut code = minimal_valid_code(vec![
        Insn::IsInstanceGlobal {
            dst: 0,
            arg: 1,
            fn_name_idx: 0,
            t0_idx: 1,
            t1_idx: u16::MAX,
        },
        Insn::Return(0),
    ]);
    code.names = vec![
        pyrust_core::Symbol::intern("isinstance"),
        pyrust_core::Symbol::intern("int"),
    ];
    assert_eq!(validate_bytecode_invariants(&code), Ok(()));
}

// ── Frame & register bounds ──────────────────────────────────────────────────

#[test]
fn rejects_num_locals_exceeding_num_regs() {
    let mut code = minimal_valid_code(vec![Insn::ReturnNone]);
    code.num_locals = 3;
    code.num_regs = 2;
    let err = validate_bytecode_invariants(&code).unwrap_err();
    assert!(err.contains("num_locals"), "unexpected error: {err}");
}

#[test]
fn rejects_num_regs_exceeding_max_frame_regs() {
    let mut code = minimal_valid_code(vec![Insn::ReturnNone]);
    code.num_regs = MAX_FRAME_REGS + 1;
    let err = validate_bytecode_invariants(&code).unwrap_err();
    assert!(err.contains("MAX_FRAME_REGS"), "unexpected error: {err}");
}

#[test]
fn rejects_own_cell_count_exceeding_cell_slots() {
    let mut code = minimal_valid_code(vec![Insn::ReturnNone]);
    code.own_cell_count = 1;
    let err = validate_bytecode_invariants(&code).unwrap_err();
    assert!(err.contains("own_cell_count"), "unexpected error: {err}");
}

#[test]
fn rejects_read_and_write_registers_out_of_bounds() {
    let mut read_oob = minimal_valid_code(vec![Insn::Return(2)]);
    read_oob.num_regs = 2;
    let err = validate_bytecode_invariants(&read_oob).unwrap_err();
    assert!(err.contains("read register r2"), "unexpected error: {err}");

    let mut write_oob = minimal_valid_code(vec![Insn::LoadNone(2), Insn::ReturnNone]);
    write_oob.num_regs = 2;
    let err = validate_bytecode_invariants(&write_oob).unwrap_err();
    assert!(err.contains("write register r2"), "unexpected error: {err}");
}

// ── Jump target bounds ───────────────────────────────────────────────────────

#[test]
fn rejects_positive_and_negative_oob_jumps() {
    let fwd_oob = minimal_valid_code(vec![Insn::Jump(5), Insn::ReturnNone]);
    let err = validate_bytecode_invariants(&fwd_oob).unwrap_err();
    assert!(
        err.contains("out-of-bounds target"),
        "unexpected error: {err}"
    );

    let back_oob = minimal_valid_code(vec![Insn::Jump(-5), Insn::ReturnNone]);
    let err = validate_bytecode_invariants(&back_oob).unwrap_err();
    assert!(
        err.contains("out-of-bounds target"),
        "unexpected error: {err}"
    );
}

#[test]
fn rejects_invalid_for_iter_back_and_for_iter_back_int_targets() {
    // ForIterBack cannot target pc 0 (needs header at target - 1).
    let back_zero = minimal_valid_code(vec![Insn::ForIterBack(0, 0, -1), Insn::ReturnNone]);
    let err = validate_bytecode_invariants(&back_zero).unwrap_err();
    assert!(
        err.contains("ForIterBack target 0"),
        "unexpected error: {err}"
    );

    // ForIterBackInt must target JumpIfNotInt(dst, _).
    let back_int_bad = minimal_valid_code(vec![
        Insn::ForIter(0, 0, 2),
        Insn::LoadNone(0),
        Insn::ForIterBackInt(0, 0, -2),
        Insn::ReturnNone,
    ]);
    let err = validate_bytecode_invariants(&back_int_bad).unwrap_err();
    assert!(
        err.contains("ForIterBackInt target 1 must be JumpIfNotInt"),
        "unexpected error: {err}"
    );
}

// ── Descriptor & pool bounds ─────────────────────────────────────────────────

#[test]
fn rejects_oob_desc_idx_and_descriptor_variant_mismatch() {
    let oob_desc = minimal_valid_code(vec![Insn::MakeFunction(0), Insn::ReturnNone]);
    let err = validate_bytecode_invariants(&oob_desc).unwrap_err();
    assert!(
        err.contains("descriptor index 0 out of bounds"),
        "unexpected error: {err}"
    );

    let mut wrong_desc = minimal_valid_code(vec![Insn::MakeFunction(0), Insn::ReturnNone]);
    wrong_desc
        .descs
        .push(InsnDesc::MatchExceptStar(MatchExceptStarDesc {
            type_reg: 0,
            src_group: 0,
            matched_dst: 1,
        }));
    let err = validate_bytecode_invariants(&wrong_desc).unwrap_err();
    assert!(err.contains("wrong variant"), "unexpected error: {err}");
}

#[test]
fn rejects_oob_const_name_cell_iter_and_proto_indices() {
    // Direct const_idx OOB.
    let const_oob = minimal_valid_code(vec![Insn::LoadConst(0, 0), Insn::Return(0)]);
    let err = validate_bytecode_invariants(&const_oob).unwrap_err();
    assert!(err.contains("const index 0"), "unexpected error: {err}");

    // Descriptor const_idx OOB.
    let mut desc_const_oob = minimal_valid_code(vec![Insn::CallMethodKw(0), Insn::Return(0)]);
    desc_const_oob.names.push(pyrust_core::Symbol::intern("m"));
    desc_const_oob
        .descs
        .push(InsnDesc::CallMethodKw(CallMethodKwDesc {
            dst: 0,
            obj: 0,
            name_idx: 0,
            args_base: 1,
            total: 1,
            nkw: 1,
            kwnames_idx: 0,
        }));
    let err = validate_bytecode_invariants(&desc_const_oob).unwrap_err();
    assert!(
        err.contains("desc[0]: const index 0"),
        "unexpected error: {err}"
    );

    // Direct name_idx OOB (including IsInstanceGlobal non-sentinel t1_idx).
    let name_oob = minimal_valid_code(vec![Insn::LoadGlobal(0, 0), Insn::Return(0)]);
    let err = validate_bytecode_invariants(&name_oob).unwrap_err();
    assert!(err.contains("name index 0"), "unexpected error: {err}");

    let mut isinstance_t1_oob = minimal_valid_code(vec![
        Insn::IsInstanceGlobal {
            dst: 0,
            arg: 1,
            fn_name_idx: 0,
            t0_idx: 1,
            t1_idx: 2,
        },
        Insn::Return(0),
    ]);
    isinstance_t1_oob.names = vec![
        pyrust_core::Symbol::intern("isinstance"),
        pyrust_core::Symbol::intern("int"),
    ];
    let err = validate_bytecode_invariants(&isinstance_t1_oob).unwrap_err();
    assert!(err.contains("name index 2"), "unexpected error: {err}");

    // Descriptor name_idx OOB.
    let mut desc_name_oob = minimal_valid_code(vec![Insn::CallMethodExpanded(0), Insn::Return(0)]);
    desc_name_oob
        .descs
        .push(InsnDesc::CallMethodExpanded(CallMethodExpandedDesc {
            dst: 0,
            obj: 0,
            name_idx: 0,
            pos_list: 1,
            kw_dict: 1,
        }));
    let err = validate_bytecode_invariants(&desc_name_oob).unwrap_err();
    assert!(
        err.contains("desc[0]: name index 0"),
        "unexpected error: {err}"
    );

    // Cell index OOB.
    let cell_oob = minimal_valid_code(vec![Insn::LoadCell(0, 0), Insn::Return(0)]);
    let err = validate_bytecode_invariants(&cell_oob).unwrap_err();
    assert!(err.contains("cell index 0"), "unexpected error: {err}");

    // Direct iter_slot OOB.
    let iter_oob = minimal_valid_code(vec![Insn::ForIter(0, 1, 0), Insn::ReturnNone]);
    let err = validate_bytecode_invariants(&iter_oob).unwrap_err();
    assert!(err.contains("iter slot 1"), "unexpected error: {err}");

    // Descriptor iter_slot OOB.
    let mut desc_iter_oob = minimal_valid_code(vec![
        Insn::JumpIfIterNotIntRangeExact(0, 0),
        Insn::ReturnNone,
    ]);
    desc_iter_oob
        .descs
        .push(InsnDesc::IntRangeExactGuard(IntRangeExactGuard {
            slot: 2,
            start: 0,
            stop: 10,
            step: 1,
        }));
    let err = validate_bytecode_invariants(&desc_iter_oob).unwrap_err();
    assert!(
        err.contains("desc[0]: iter slot 2"),
        "unexpected error: {err}"
    );

    // Descriptor proto_idx OOB.
    let mut proto_oob = minimal_valid_code(vec![Insn::MakeFunction(0), Insn::Return(0)]);
    proto_oob
        .descs
        .push(InsnDesc::MakeFunction(MakeFunctionDesc {
            dst: 0,
            proto_idx: 0,
            defs_base: 0,
            defs_n: 0,
            annots_base: 0,
            annots_n: 0,
        }));
    let err = validate_bytecode_invariants(&proto_oob).unwrap_err();
    assert!(err.contains("proto index 0"), "unexpected error: {err}");

    // Child prototype closure capture OOB.
    let mut capture_oob = compile_fn("def f():\n    return 1\n");
    capture_oob.fn_protos[0]
        .closure_capture_map
        .push(CaptureSource::EnclosingCell(0));
    let err = validate_bytecode_invariants(&capture_oob).unwrap_err();
    assert!(
        err.contains("closure capture cell index 0"),
        "unexpected error: {err}"
    );
}

// ── Metadata table parity ────────────────────────────────────────────────────

#[test]
fn rejects_exc_table_and_source_table_mismatches() {
    // exc_table length != insns.len().
    let mut exc_len = minimal_valid_code(vec![Insn::LoadNone(0), Insn::Return(0)]);
    exc_len.exc_table = vec![EXC_NO_HANDLER];
    let err = validate_bytecode_invariants(&exc_len).unwrap_err();
    assert!(
        err.contains("exc_table length mismatch"),
        "unexpected error: {err}"
    );

    // exc_table out-of-bounds handler target.
    let mut exc_target = minimal_valid_code(vec![Insn::LoadNone(0), Insn::Return(0)]);
    exc_target.exc_table = vec![5, EXC_NO_HANDLER];
    exc_target.has_exc_handlers = true;
    let err = validate_bytecode_invariants(&exc_target).unwrap_err();
    assert!(
        err.contains("exc_table[0] handler target 5 out of bounds"),
        "unexpected error: {err}"
    );

    // Non-empty exc_table coexisting with SetupExcept.
    let mut exc_mixed = minimal_valid_code(vec![Insn::SetupExcept(0), Insn::ReturnNone]);
    exc_mixed.exc_table = vec![EXC_NO_HANDLER, EXC_NO_HANDLER];
    exc_mixed.has_exc_handlers = true;
    let err = validate_bytecode_invariants(&exc_mixed).unwrap_err();
    assert!(err.contains("must not coexist"), "unexpected error: {err}");

    // has_exc_handlers == false despite active handler.
    let mut exc_flag = minimal_valid_code(vec![Insn::LoadNone(0), Insn::Return(0)]);
    exc_flag.exc_table = vec![1, EXC_NO_HANDLER];
    exc_flag.has_exc_handlers = false;
    let err = validate_bytecode_invariants(&exc_flag).unwrap_err();
    assert!(
        err.contains("has_exc_handlers is false"),
        "unexpected error: {err}"
    );

    // lineno_table run start_pc >= insns.len().
    let mut bad_lineno = minimal_valid_code(vec![Insn::ReturnNone]);
    bad_lineno.lineno_table = LinenoTable::from_dense(&[1, 2]);
    let err = validate_bytecode_invariants(&bad_lineno).unwrap_err();
    assert!(
        err.contains("lineno_table run start_pc 1 out of bounds"),
        "unexpected error: {err}"
    );

    // col_table entry pc >= insns.len() (Compact).
    let mut bad_col_compact = minimal_valid_code(vec![Insn::ReturnNone]);
    bad_col_compact.col_table = ColTable::from_dense(&[(0, 0, 0, 0), (1, 1, 2, 2)]);
    let err = validate_bytecode_invariants(&bad_col_compact).unwrap_err();
    assert!(
        err.contains("col_table entry pc 1 out of bounds"),
        "unexpected error: {err}"
    );

    // col_table entry pc >= insns.len() (Wide).
    let mut bad_col_wide = minimal_valid_code(vec![Insn::ReturnNone]);
    bad_col_wide.col_table =
        ColTable::from_dense(&[(0, 0, 0, 0), (70_000, 70_001, 70_002, 70_003)]);
    let err = validate_bytecode_invariants(&bad_col_wide).unwrap_err();
    assert!(
        err.contains("col_table entry pc 1 out of bounds"),
        "unexpected error: {err}"
    );
}

// ── Exception-handler stack underflow ────────────────────────────────────────

#[test]
fn rejects_reachable_pop_except_stack_underflow() {
    // Direct PopExcept at PC 0.
    let bare_pop = minimal_valid_code(vec![Insn::PopExcept, Insn::ReturnNone]);
    let err = validate_bytecode_invariants(&bare_pop).unwrap_err();
    assert!(err.contains("underflows"), "unexpected error: {err}");

    // Double PopExcept after a single SetupExcept.
    let mut double_pop = minimal_valid_code(vec![
        Insn::SetupExcept(3), // handler at pc 4
        Insn::PopExcept,      // depth 1 -> 0
        Insn::PopExcept,      // depth 0 -> underflow!
        Insn::ReturnNone,
        Insn::ReturnNone,
    ]);
    double_pop.has_exc_handlers = true;
    let err = validate_bytecode_invariants(&double_pop).unwrap_err();
    assert!(err.contains("pc 2 underflows"), "unexpected error: {err}");

    // Conditional branch skips SetupExcept and lands on PopExcept at depth 0.
    let mut bypass_pop = minimal_valid_code(vec![
        Insn::LoadConst(0, 0),
        Insn::JumpIfFalse(0, 1), // jumps to pc 3 (PopExcept) at depth 0
        Insn::SetupExcept(2),    // handler at pc 5
        Insn::PopExcept,
        Insn::ReturnNone,
        Insn::ReturnNone,
    ]);
    bypass_pop.consts.push(Value::bool_(false));
    bypass_pop.has_exc_handlers = true;
    let err = validate_bytecode_invariants(&bypass_pop).unwrap_err();
    assert!(err.contains("pc 3 underflows"), "unexpected error: {err}");
}
