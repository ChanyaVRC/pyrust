//! Unit tests for the SSA MIR representation, verifier, printer, lowering,
//! and all 8 SSA MIR optimization passes (issue #457).

use crate::ast::{BinaryOp, UnaryOp};
use crate::interpreter::Interpreter;
use crate::value::{PyBigInt, Value, ValueKind};

use super::ir::{
    BlockId, MirBlock, MirFn, MirInst, MirOp, MirType, Terminator, Val, infer_mir_types,
};
use super::lower_ast::{compile_source_to_mir, lower_ast_to_mir};
use super::lower_bytecode::lower_mir_to_fncode;
use super::passes::{
    MirPipelineCtx, mir_algebraic_simplify, mir_const_branch_elim, mir_const_fold, mir_copy_prop,
    mir_cse, mir_dce, mir_reassociate, mir_sccp, run_mir_passes, run_mir_passes_with_ctx,
};
use super::print::format_mir_fn;
use super::ssa::lower_fncode_to_mir;
use super::verify::{DominatorTree, verify_mir};

fn lower_source_fn(src: &str, fn_name: &str) -> MirFn {
    let (stmts, linenos) = Interpreter::parse_source_to_stmts_with_linenos(src).unwrap();
    let module_mir = lower_ast_to_mir(&stmts, &linenos, "<test>").unwrap();
    verify_mir(&module_mir).unwrap();
    for proto in &module_mir.fn_protos {
        if proto.name.as_ref() == fn_name {
            let fn_mir = lower_fncode_to_mir(&proto.code);
            verify_mir(&fn_mir).unwrap();
            return fn_mir;
        }
    }
    panic!("function '{fn_name}' not found in compiled module");
}

fn inst(def: Option<Val>, op: MirOp) -> MirInst {
    MirInst {
        def,
        op,
        lineno: 1,
        col_span: (0, 0, 0, 0),
    }
}

// ── SSA construction & verifier across all Python control-flow shapes ────────

#[test]
fn ssa_construction_and_verify_across_control_flow_constructs() {
    let cases = [
        ("straight", "def f(x):\n    y = x + 1\n    return y * 2\n"),
        (
            "diamond",
            "def f(c):\n    if c:\n        x = 10\n    else:\n        x = 20\n    return x + 1\n",
        ),
        (
            "while_swap_cycle",
            "def f(n):\n    a = 0\n    b = 1\n    i = 0\n    while i < n:\n        a, b = b, a + b\n        i += 1\n    return a\n",
        ),
        (
            "for_loop",
            "def f(xs):\n    s = 0\n    for x in xs:\n        s += x\n    return s\n",
        ),
        (
            "nested_try_except_finally",
            "def f(x):\n    out = 0\n    try:\n        try:\n            out = 10 // x\n        except ZeroDivisionError:\n            out = -1\n        finally:\n            out += 1\n    except Exception:\n        out = -99\n    return out\n",
        ),
        (
            "match_stmt",
            "def f(x):\n    match x:\n        case 0:\n            return 'zero'\n        case [a, b]:\n            return a + b\n        case _:\n            return 'other'\n",
        ),
        (
            "generator",
            "def f(n):\n    i = 0\n    while i < n:\n        yield i * i\n        i += 1\n",
        ),
        (
            "closure",
            "def f(x):\n    def g(y):\n        nonlocal x\n        x += y\n        return x\n    return g(5)\n",
        ),
    ];

    for (label, src) in cases {
        let mut mir = lower_source_fn(src, "f");
        verify_mir(&mir).unwrap_or_else(|e| panic!("{label} failed pre-pass verify: {e}"));
        run_mir_passes(&mut mir);
        verify_mir(&mir).unwrap_or_else(|e| panic!("{label} failed post-pass verify: {e}"));
        let code = lower_mir_to_fncode(&mir);
        assert!(!code.insns.is_empty(), "{label} lowered to empty bytecode");
    }
}

#[test]
fn verify_mir_catches_double_def_and_dominance_violation() {
    // 1. Double definition of v0.
    let mut f = MirFn::empty_for_test("double_def", 0);
    let v0 = f.fresh_val();
    f.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![
            inst(Some(v0), MirOp::Const(Value::int(1))),
            inst(Some(v0), MirOp::Const(Value::int(2))),
        ],
        term: Terminator::Return(v0),
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    assert!(verify_mir(&f).is_err(), "double def must fail verify_mir");

    // 2. Use before definition in same block.
    let mut g = MirFn::empty_for_test("use_before_def", 0);
    let a = g.fresh_val();
    let b = g.fresh_val();
    g.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![
            inst(Some(a), MirOp::Copy(b)),
            inst(Some(b), MirOp::Const(Value::int(5))),
        ],
        term: Terminator::Return(a),
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    assert!(
        verify_mir(&g).is_err(),
        "use before def must fail verify_mir"
    );

    // 3. Mismatched edge argument count.
    let mut h = MirFn::empty_for_test("bad_arity", 0);
    let p = h.fresh_val();
    h.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: Vec::new(),
        term: Terminator::Jump {
            target: BlockId(1),
            args: Vec::new(),
        },
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    h.blocks.push(MirBlock {
        id: BlockId(1),
        params: vec![p],
        instrs: Vec::new(),
        term: Terminator::Return(p),
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0)],
        exc_depth: 0,
    });
    assert!(
        verify_mir(&h).is_err(),
        "edge arg arity mismatch must fail verify_mir"
    );
}

// ── Pass 1: mir_sccp ─────────────────────────────────────────────────────────

#[test]
fn pass_mir_sccp_folds_diamond_and_prunes_dead_arm() {
    let mut f = MirFn::empty_for_test("sccp_diamond", 0);
    let cond = f.fresh_val();
    let v_then = f.fresh_val();
    let v_else = f.fresh_val();
    let v_phi = f.fresh_val();
    let v_five = f.fresh_val();
    let v_sum = f.fresh_val();

    f.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![inst(Some(cond), MirOp::Const(Value::bool_(true)))],
        term: Terminator::Branch {
            cond,
            then_bb: BlockId(1),
            then_args: Vec::new(),
            else_bb: BlockId(2),
            else_args: Vec::new(),
        },
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(1),
        params: Vec::new(),
        instrs: vec![inst(Some(v_then), MirOp::Const(Value::int(10)))],
        term: Terminator::Jump {
            target: BlockId(3),
            args: vec![v_then],
        },
        term_lineno: 2,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0)],
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(2),
        params: Vec::new(),
        instrs: vec![inst(Some(v_else), MirOp::Const(Value::int(999)))],
        term: Terminator::Jump {
            target: BlockId(3),
            args: vec![v_else],
        },
        term_lineno: 3,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0)],
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(3),
        params: vec![v_phi],
        instrs: vec![
            inst(Some(v_five), MirOp::Const(Value::int(5))),
            inst(
                Some(v_sum),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: v_phi,
                    rhs: v_five,
                    is_inplace: false,
                },
            ),
        ],
        term: Terminator::Return(v_sum),
        term_lineno: 4,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(1), BlockId(2)],
        exc_depth: 0,
    });

    verify_mir(&f).unwrap();
    mir_sccp(&mut f);
    verify_mir(&f).unwrap();

    // Unreachable else arm (999) was pruned (3 blocks remain, not 4).
    assert_eq!(f.blocks.len(), 3, "dead else block should be pruned");
    // `v_sum` folded to exact `15`.
    let ret_val = match f.blocks.last().unwrap().term {
        Terminator::Return(v) => v,
        _ => panic!("expected Return"),
    };
    assert_eq!(
        f.val_type(ret_val).as_const(),
        Some(&Value::int(15)),
        "SCCP should fold v_phi + 5 to 15"
    );
}

// ── Pass 2: mir_const_fold (#421 overflow-safe BigInt promotion) ─────────────

#[test]
fn pass_mir_const_fold_promotes_i64_overflow_to_bigint_421() {
    let mut f = MirFn::empty_for_test("overflow_421", 0);
    let a = f.fresh_val();
    let b = f.fresh_val();
    let c = f.fresh_val();
    let half = 1i64 << 62; // 2**62; 2**62 + 2**62 = 2**63 overflows i64!
    f.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![
            inst(Some(a), MirOp::Const(Value::int(half))),
            inst(Some(b), MirOp::Const(Value::int(half))),
            inst(
                Some(c),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: a,
                    rhs: b,
                    is_inplace: false,
                },
            ),
        ],
        term: Terminator::Return(c),
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });

    verify_mir(&f).unwrap();
    mir_const_fold(&mut f);
    verify_mir(&f).unwrap();

    let expected = PyBigInt::from(half) + PyBigInt::from(half);
    match &f.blocks[0].instrs[2].op {
        MirOp::Const(v) => match v.kind() {
            ValueKind::BigInt(bi) => assert_eq!(bi, &expected),
            _ => panic!("expected BigInt promotion for 2**62 + 2**62, got {v:?}"),
        },
        other => panic!("expected folded Const, got {other:?}"),
    }
}

// ── Pass 3: mir_algebraic_simplify (#438 type-proven safety) ─────────────────

#[test]
fn pass_mir_algebraic_simplify_respects_type_provenance_438() {
    // 1. Unknown-type operand `obj + 0` MUST NOT be simplified (#438).
    let mut unknown_fn = MirFn::empty_for_test("unknown_add_zero", 1);
    let obj = unknown_fn.fresh_val();
    let zero = unknown_fn.fresh_val();
    let res = unknown_fn.fresh_val();
    unknown_fn.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![
            inst(Some(obj), MirOp::LoadLocal(0)),
            inst(Some(zero), MirOp::Const(Value::int(0))),
            inst(
                Some(res),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: obj,
                    rhs: zero,
                    is_inplace: false,
                },
            ),
        ],
        term: Terminator::Return(res),
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    verify_mir(&unknown_fn).unwrap();
    mir_algebraic_simplify(&mut unknown_fn);
    verify_mir(&unknown_fn).unwrap();
    assert!(
        matches!(unknown_fn.blocks[0].instrs[2].op, MirOp::BinOp { .. }),
        "unknown-type obj + 0 must NOT be simplified (#438)"
    );

    // 2. Proven-Int operand `(a + 1) + 0` (where `a` is proven Int via a loop
    //    phi initialized to `0`) MUST simplify to `Copy`.
    let mut int_fn = MirFn::empty_for_test("proven_int_add_zero", 1);
    let v_init = int_fn.fresh_val();
    let v_phi = int_fn.fresh_val();
    let v_one = int_fn.fresh_val();
    let v_inc = int_fn.fresh_val();
    let v_zero = int_fn.fresh_val();
    let v_plus_zero = int_fn.fresh_val();
    let v_cond = int_fn.fresh_val();

    int_fn.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![inst(Some(v_init), MirOp::Const(Value::int(0)))],
        term: Terminator::Jump {
            target: BlockId(1),
            args: vec![v_init],
        },
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    int_fn.blocks.push(MirBlock {
        id: BlockId(1),
        params: vec![v_phi],
        instrs: vec![
            inst(Some(v_one), MirOp::Const(Value::int(1))),
            inst(
                Some(v_inc),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: v_phi,
                    rhs: v_one,
                    is_inplace: false,
                },
            ),
            inst(Some(v_zero), MirOp::Const(Value::int(0))),
            inst(
                Some(v_plus_zero),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: v_inc,
                    rhs: v_zero,
                    is_inplace: false,
                },
            ),
            inst(Some(v_cond), MirOp::LoadLocal(0)),
        ],
        term: Terminator::Branch {
            cond: v_cond,
            then_bb: BlockId(1),
            then_args: vec![v_plus_zero],
            else_bb: BlockId(2),
            else_args: Vec::new(),
        },
        term_lineno: 2,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0), BlockId(1)],
        exc_depth: 0,
    });
    int_fn.blocks.push(MirBlock {
        id: BlockId(2),
        params: Vec::new(),
        instrs: Vec::new(),
        term: Terminator::Return(v_plus_zero),
        term_lineno: 3,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(1)],
        exc_depth: 0,
    });
    verify_mir(&int_fn).unwrap();
    mir_algebraic_simplify(&mut int_fn);
    verify_mir(&int_fn).unwrap();
    assert!(
        matches!(int_fn.blocks[1].instrs[3].op, MirOp::Copy(src) if src == v_inc),
        "proven-Int (a + 1) + 0 must simplify to Copy(v_inc), got {:?}",
        int_fn.blocks[1].instrs[3].op
    );
}

// ── Pass 4: mir_copy_prop ────────────────────────────────────────────────────

#[test]
fn pass_mir_copy_prop_eliminates_copies_and_trivial_phi() {
    let mut f = MirFn::empty_for_test("copy_prop", 1);
    let x = f.fresh_val();
    let c = f.fresh_val();
    let phi = f.fresh_val();
    let cond = f.fresh_val();

    f.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![
            inst(Some(x), MirOp::LoadLocal(0)),
            inst(Some(c), MirOp::Copy(x)),
        ],
        term: Terminator::Jump {
            target: BlockId(1),
            args: vec![c],
        },
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(1),
        params: vec![phi],
        instrs: vec![inst(Some(cond), MirOp::LoadLocal(0))],
        term: Terminator::Branch {
            cond,
            then_bb: BlockId(1),
            then_args: vec![phi], // self-referential trivial phi!
            else_bb: BlockId(2),
            else_args: Vec::new(),
        },
        term_lineno: 2,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0), BlockId(1)],
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(2),
        params: Vec::new(),
        instrs: Vec::new(),
        term: Terminator::Return(phi),
        term_lineno: 3,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(1)],
        exc_depth: 0,
    });

    verify_mir(&f).unwrap();
    mir_copy_prop(&mut f);
    verify_mir(&f).unwrap();

    assert!(
        f.blocks[1].params.is_empty(),
        "trivial phi should be removed"
    );
    assert!(matches!(f.blocks[2].term, Terminator::Return(v) if v == x));
    assert!(
        !f.blocks[0]
            .instrs
            .iter()
            .any(|i| matches!(i.op, MirOp::Copy(_))),
        "Copy instruction should be eliminated"
    );
}

// ── Pass 5: mir_cse ──────────────────────────────────────────────────────────

#[test]
fn pass_mir_cse_deduplicates_proven_int_expr_across_dominated_block() {
    let mut f = MirFn::empty_for_test("cse_dom", 1);
    let v0 = f.fresh_val();
    let phi = f.fresh_val();
    let one = f.fresh_val();
    let e1 = f.fresh_val();
    let e2 = f.fresh_val();
    let sum = f.fresh_val();
    let cond = f.fresh_val();

    f.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![inst(Some(v0), MirOp::Const(Value::int(10)))],
        term: Terminator::Jump {
            target: BlockId(1),
            args: vec![v0],
        },
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(1),
        params: vec![phi],
        instrs: vec![
            inst(Some(one), MirOp::Const(Value::int(1))),
            inst(
                Some(e1),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: phi,
                    rhs: one,
                    is_inplace: false,
                },
            ),
            inst(Some(cond), MirOp::LoadLocal(0)),
        ],
        term: Terminator::Branch {
            cond,
            then_bb: BlockId(1),
            then_args: vec![e1],
            else_bb: BlockId(2),
            else_args: Vec::new(),
        },
        term_lineno: 2,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0), BlockId(1)],
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(2),
        params: Vec::new(),
        instrs: vec![
            // Commuted identical expression `1 + phi` in dominated block!
            inst(
                Some(e2),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: one,
                    rhs: phi,
                    is_inplace: false,
                },
            ),
            inst(
                Some(sum),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: e1,
                    rhs: e2,
                    is_inplace: false,
                },
            ),
        ],
        term: Terminator::Return(sum),
        term_lineno: 3,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(1)],
        exc_depth: 0,
    });

    verify_mir(&f).unwrap();
    mir_cse(&mut f);
    verify_mir(&f).unwrap();
    assert!(
        matches!(f.blocks[2].instrs[0].op, MirOp::Copy(v) if v == e1),
        "commuted duplicate `1 + phi` should CSE to Copy(e1)"
    );
}

// ── Pass 6: mir_const_branch_elim ────────────────────────────────────────────

#[test]
fn pass_mir_const_branch_elim_turns_const_branch_into_jump() {
    let mut f = MirFn::empty_for_test("branch_elim", 0);
    let c = f.fresh_val();
    let v1 = f.fresh_val();
    let v2 = f.fresh_val();

    f.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![inst(Some(c), MirOp::Const(Value::int(0)))],
        term: Terminator::Branch {
            cond: c,
            then_bb: BlockId(1),
            then_args: Vec::new(),
            else_bb: BlockId(2),
            else_args: Vec::new(),
        },
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(1),
        params: Vec::new(),
        instrs: vec![inst(Some(v1), MirOp::Const(Value::int(111)))],
        term: Terminator::Return(v1),
        term_lineno: 2,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0)],
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(2),
        params: Vec::new(),
        instrs: vec![inst(Some(v2), MirOp::Const(Value::int(222)))],
        term: Terminator::Return(v2),
        term_lineno: 3,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0)],
        exc_depth: 0,
    });

    verify_mir(&f).unwrap();
    mir_const_branch_elim(&mut f);
    verify_mir(&f).unwrap();
    assert_eq!(f.blocks.len(), 2, "dead then-block must be pruned");
    assert!(matches!(f.blocks[0].term, Terminator::Jump { .. }));
}

// ── Pass 7: mir_dce ──────────────────────────────────────────────────────────

#[test]
fn pass_mir_dce_removes_pure_dead_chain_and_keeps_raising_ops() {
    let mut f = MirFn::empty_for_test("dce", 1);
    let a = f.fresh_val();
    let b = f.fresh_val();
    let dead_sum = f.fresh_val();
    let dead_neg = f.fresh_val();
    let unk = f.fresh_val();
    let div_zero = f.fresh_val();
    let ret = f.fresh_val();

    f.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![
            inst(Some(a), MirOp::Const(Value::int(1))),
            inst(Some(b), MirOp::Const(Value::int(2))),
            inst(
                Some(dead_sum),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: a,
                    rhs: b,
                    is_inplace: false,
                },
            ),
            inst(
                Some(dead_neg),
                MirOp::UnaryOp {
                    op: UnaryOp::Neg,
                    arg: dead_sum,
                },
            ),
            inst(Some(unk), MirOp::LoadLocal(0)),
            // Potentially-raising op must NOT be deleted by DCE!
            inst(
                Some(div_zero),
                MirOp::BinOp {
                    op: BinaryOp::Div,
                    lhs: unk,
                    rhs: a,
                    is_inplace: false,
                },
            ),
            inst(Some(ret), MirOp::Const(Value::int(42))),
        ],
        term: Terminator::Return(ret),
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });

    verify_mir(&f).unwrap();
    mir_dce(&mut f);
    verify_mir(&f).unwrap();

    // `dead_sum`, `dead_neg`, and `b` must be eliminated; `unk`, `div_zero`, `a`, `ret` remain.
    let remaining_defs: Vec<Val> = f.blocks[0].instrs.iter().filter_map(|i| i.def).collect();
    assert!(!remaining_defs.contains(&dead_sum));
    assert!(!remaining_defs.contains(&dead_neg));
    assert!(!remaining_defs.contains(&b));
    assert!(remaining_defs.contains(&div_zero));
    assert!(remaining_defs.contains(&ret));
}

// ── Pass 8: mir_reassociate (parked #357) ────────────────────────────────────

#[test]
fn pass_mir_reassociate_folds_proven_int_chains_and_skips_unknown_357() {
    // 1. Proven-Int `(x + 1) + 2` -> `x + 3`.
    let mut f = MirFn::empty_for_test("reassoc_int", 1);
    let init = f.fresh_val();
    let x = f.fresh_val();
    let c1 = f.fresh_val();
    let t1 = f.fresh_val();
    let c2 = f.fresh_val();
    let t2 = f.fresh_val();
    let cond = f.fresh_val();

    f.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![inst(Some(init), MirOp::Const(Value::int(0)))],
        term: Terminator::Jump {
            target: BlockId(1),
            args: vec![init],
        },
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(1),
        params: vec![x],
        instrs: vec![
            inst(Some(c1), MirOp::Const(Value::int(1))),
            inst(
                Some(t1),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: x,
                    rhs: c1,
                    is_inplace: false,
                },
            ),
            inst(Some(c2), MirOp::Const(Value::int(2))),
            inst(
                Some(t2),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: t1,
                    rhs: c2,
                    is_inplace: false,
                },
            ),
            inst(Some(cond), MirOp::LoadLocal(0)),
        ],
        term: Terminator::Branch {
            cond,
            then_bb: BlockId(1),
            then_args: vec![t2],
            else_bb: BlockId(2),
            else_args: Vec::new(),
        },
        term_lineno: 2,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0), BlockId(1)],
        exc_depth: 0,
    });
    f.blocks.push(MirBlock {
        id: BlockId(2),
        params: Vec::new(),
        instrs: Vec::new(),
        term: Terminator::Return(t2),
        term_lineno: 3,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(1)],
        exc_depth: 0,
    });

    verify_mir(&f).unwrap();
    mir_reassociate(&mut f);
    mir_dce(&mut f);
    verify_mir(&f).unwrap();

    // `t2` must now be `add x, const 3` directly (and `t1` removed by DCE).
    let t2_inst = f.blocks[1]
        .instrs
        .iter()
        .find(|i| i.def == Some(t2))
        .expect("t2 must remain");
    match t2_inst.op {
        MirOp::BinOp {
            op: BinaryOp::Add,
            lhs,
            rhs,
            is_inplace: false,
        } => {
            assert_eq!(lhs, x);
            assert_eq!(f.val_type(rhs).as_const(), Some(&Value::int(3)));
        }
        ref other => panic!("expected reassociated `add x, 3`, got {other:?}"),
    }

    // 2. Unknown-type `(obj + 1) + 2` MUST NOT be reassociated!
    let mut g = MirFn::empty_for_test("reassoc_unknown", 1);
    let obj = g.fresh_val();
    let u1 = g.fresh_val();
    let ut1 = g.fresh_val();
    let u2 = g.fresh_val();
    let ut2 = g.fresh_val();
    g.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![
            inst(Some(obj), MirOp::LoadLocal(0)),
            inst(Some(u1), MirOp::Const(Value::int(1))),
            inst(
                Some(ut1),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: obj,
                    rhs: u1,
                    is_inplace: false,
                },
            ),
            inst(Some(u2), MirOp::Const(Value::int(2))),
            inst(
                Some(ut2),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: ut1,
                    rhs: u2,
                    is_inplace: false,
                },
            ),
        ],
        term: Terminator::Return(ut2),
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    verify_mir(&g).unwrap();
    infer_mir_types(&mut g);
    assert_eq!(g.val_type(obj), &MirType::Unknown);
    mir_reassociate(&mut g);
    verify_mir(&g).unwrap();
    assert!(
        matches!(
            g.blocks[0].instrs[4].op,
            MirOp::BinOp {
                op: BinaryOp::Add,
                lhs,
                rhs,
                ..
            } if lhs == ut1 && rhs == u2
        ),
        "unknown-type (obj + 1) + 2 must NOT be reassociated"
    );
}

// ── Pretty-printer & `--emit mir` helper ─────────────────────────────────────

#[test]
fn emit_mir_prints_readable_ssa_for_module_and_nested_functions() {
    let src = "\
def add_one(x):
    return x + 1

def fib(n):
    a = 0
    b = 1
    i = 0
    while i < n:
        a, b = b, a + b
        i += 1
    return a
";
    let text = compile_source_to_mir(src).unwrap();
    assert!(
        text.contains("fn <module>:"),
        "missing module header:\n{text}"
    );
    assert!(text.contains("fn add_one:"), "missing add_one:\n{text}");
    assert!(text.contains("fn fib:"), "missing fib:\n{text}");
    assert!(text.contains("bb0:"), "missing bb0:\n{text}");
    assert!(
        text.contains("add "),
        "missing add op in MIR output:\n{text}"
    );
    // Verify `fib` has a loop header block with SSA block parameters!
    let fib_section = text.split("fn fib:").nth(1).unwrap();
    assert!(
        fib_section.contains("bb") && fib_section.contains("(v"),
        "fib loop header should have Cranelift-style block parameters:\n{fib_section}"
    );
    let mir_fib = lower_source_fn(src, "fib");
    let formatted = format_mir_fn(&mir_fib);
    assert!(formatted.starts_with("fn fib:"));
}

// ── Register allocation: temporaries die with the call ──────────────────────

/// `(dst, obj, num_locals)` of every `CallMethod` / `CallMethodKw` in the
/// fully optimized `fn_name`.
fn optimized_method_calls(src: &str, fn_name: &str) -> Vec<(u32, u32, u32)> {
    use crate::bytecode::{Insn, InsnDesc};
    let (stmts, linenos) = Interpreter::parse_source_to_stmts_with_linenos(src).unwrap();
    let module_mir = lower_ast_to_mir(&stmts, &linenos, "<test>").unwrap();
    let proto = module_mir
        .fn_protos
        .iter()
        .find(|proto| proto.name.as_ref() == fn_name)
        .expect("function must be compiled");
    let code = crate::optimizer::optimize((*proto.code).clone());
    code.insns
        .iter()
        .filter_map(|insn| match insn {
            Insn::CallMethod { dst, obj, .. } => Some((*dst, *obj, code.num_locals)),
            Insn::CallMethodKw(idx) => match &code.descs[*idx as usize] {
                InsnDesc::CallMethodKw(d) => Some((d.dst, d.obj, code.num_locals)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn method_call_result_reuses_dying_receiver_temp_3318() {
    // A receiver temp that dies at the call is overwritten by the result, so
    // the receiver (e.g. `open(...)` in `open(p, "w", encoding=e).write(s)`)
    // is released when the call returns instead of lingering in a dead
    // register until the frame exits.
    let src = "\
def f(g, a, b):
    g(a, k=b).m(a)
    g(a).m(a, k=b)
    return 0
";
    let calls = optimized_method_calls(src, "f");
    assert_eq!(calls.len(), 2, "expected CallMethod and CallMethodKw");
    for (dst, obj, num_locals) in calls {
        assert!(obj >= num_locals, "receiver must be a temp, got r{obj}");
        assert_eq!(dst, obj, "result must overwrite the dead receiver temp");
    }
}

#[test]
fn method_call_result_never_overwrites_live_receiver_3318() {
    // A receiver that stays live (a local, or a temp read again later) must
    // keep its register.
    let src = "\
def f(g, a):
    x = g(a)
    x.m(a)
    return x
";
    let calls = optimized_method_calls(src, "f");
    assert_eq!(calls.len(), 1);
    let (dst, obj, _) = calls[0];
    assert_ne!(dst, obj, "live receiver r{obj} must not be overwritten");
}

// ── `ForIter` / `Unpack` loop-target coalescing (#3672) ──────────────────────

/// Lower `def f(...)` through the full MIR pipeline and return its bytecode.
fn lowered_insns(src: &str) -> Vec<crate::bytecode::Insn> {
    let mut mir = lower_source_fn(src, "f");
    run_mir_passes(&mut mir);
    verify_mir(&mir).unwrap();
    lower_mir_to_fncode(&mir).insns.to_vec()
}

/// Count `Move`s strictly between the loop's `ForIter` and its back-edge `Jump`.
fn moves_in_loop_body(insns: &[crate::bytecode::Insn]) -> usize {
    use crate::bytecode::Insn;
    let start = insns
        .iter()
        .position(|i| matches!(i, Insn::ForIter { .. }))
        .expect("loop has a ForIter");
    insns[start + 1..]
        .iter()
        .take_while(|i| !matches!(i, Insn::Jump(_)))
        .filter(|i| matches!(i, Insn::Move(..)))
        .count()
}

#[test]
fn for_iter_target_read_in_body_needs_no_move() {
    let insns =
        lowered_insns("def f(xs):\n    s = 0\n    for x in xs:\n        s += x\n    return s\n");
    assert_eq!(moves_in_loop_body(&insns), 0, "{insns:?}");
}

#[test]
fn unpack_loop_targets_are_written_in_place() {
    use crate::bytecode::Insn;
    for src in [
        "def f(ps):\n    s = 0\n    for a, b in ps:\n        s += a + b\n    return s\n",
        "def f(d):\n    s = 0\n    for k, v in d.items():\n        s += v\n    return s\n",
    ] {
        let insns = lowered_insns(src);
        assert_eq!(moves_in_loop_body(&insns), 0, "{insns:?}");
        let Some(Insn::Unpack(base, _, 2)) = insns.iter().find(|i| matches!(i, Insn::Unpack(..)))
        else {
            panic!("missing Unpack: {insns:?}");
        };
        // The window is the pair of canonical locals (`ps`/`d` is local 0).
        assert_eq!(*base, 2, "{insns:?}");
    }
}

#[test]
fn clobbered_loop_target_is_not_coalesced_unsoundly() {
    // `x` is reassigned while the loop value is still read: the result must
    // stay correct whatever register layout is chosen.
    let src = "def f(xs):\n    out = []\n    for x in xs:\n        y = x\n        x = x * 10\n        out.append((y, x))\n    return out\n";
    let mut mir = lower_source_fn(src, "f");
    run_mir_passes(&mut mir);
    verify_mir(&mir).unwrap();
    let _ = lower_mir_to_fncode(&mir);
}

// ── Multi-use loop-carried phi args and chained params (#3677) ───────────────

fn total_moves(insns: &[crate::bytecode::Insn]) -> usize {
    insns
        .iter()
        .filter(|i| matches!(i, crate::bytecode::Insn::Move(..)))
        .count()
}

#[test]
fn multi_use_loop_carried_phi_args_need_no_moves() {
    for src in [
        "def f(n):\n    i = 0\n    while True:\n        i += 1\n        if i >= n:\n            break\n    return i\n",
        "def f(n):\n    i = 0\n    s = 0\n    while i < n:\n        i += 1\n        if i & 1:\n            continue\n        s += i\n    return s\n",
        "def f(g):\n    s = 0\n    for row in g:\n        for v in row:\n            s += v\n    return s\n",
        "def f(st):\n    c = 0\n    for ch in st:\n        if ch == 'a':\n            c += 1\n    return c\n",
    ] {
        let insns = lowered_insns(src);
        assert_eq!(total_moves(&insns), 0, "{src}\n{insns:?}");
    }
}

#[test]
fn overwritten_phi_arg_stays_correct_3677() {
    // The updated value is clobbered / deleted before the back edge, and the
    // old value is read after the store: the layout must stay verifiable.
    for src in [
        "def f(n):\n    i = 0\n    while i < n:\n        old = i\n        i += 1\n        g(old, i)\n    return i\n",
        "def f(n):\n    i = 0\n    while i < n:\n        i += 1\n        g(i)\n        i += 1\n    return i\n",
        "def f(n):\n    i = 0\n    while i < n:\n        i += 1\n        if i == 2:\n            del i\n            i = 5\n    return i\n",
    ] {
        let mut mir = lower_source_fn(src, "f");
        run_mir_passes(&mut mir);
        verify_mir(&mir).unwrap();
        let _ = lower_mir_to_fncode(&mir);
    }
}

// ── Anonymous temporary phi coalescing (#3720) ──────────────────────────────

#[test]
fn temp_phi_short_circuit_and_ternary_loops_need_no_moves_3720() {
    for src in [
        // Insertion-sort inner while loop (`while j >= 0 and arr[j] > key:`)
        "def f(arr, j, key):\n    while j >= 0 and arr[j] > key:\n        arr[j + 1] = arr[j]\n        j -= 1\n    return j\n",
        // Short-circuit `or` while loop
        "def f(arr, j, key):\n    while j >= 0 or arr[j] > key:\n        j -= 1\n    return j\n",
        // `if a and b` and `if a or b` inside loops
        "def f(xs):\n    c = 0\n    for x in xs:\n        if x > 0 and x < 100:\n            c += 1\n    return c\n",
        "def f(xs):\n    c = 0\n    for x in xs:\n        if x < 0 or x > 100:\n            c += 1\n    return c\n",
        // Chained `and` and mixed `(a and b) or (c and d)` inside loops
        "def f(xs):\n    c = 0\n    for x in xs:\n        if x > 0 and x < 100 and (x & 1):\n            c += 1\n    return c\n",
        "def f(xs):\n    c = 0\n    for x in xs:\n        if (x > 0 and x < 10) or (x > 20 and x < 30):\n            c += 1\n    return c\n",
        // Ternary expressions in loops (unassigned, assigned, self-updating, nested)
        "def f(xs):\n    s = 0\n    for x in xs:\n        s += x + 1 if x > 0 else x - 1\n    return s\n",
        "def f(xs):\n    s = 0\n    for x in xs:\n        v = x + 1 if x > 0 else x - 1\n        s += v\n    return s\n",
        "def f(xs):\n    v = 0\n    for x in xs:\n        v = v + 1 if x > 0 else v - 1\n    return v\n",
        "def f(xs):\n    s = 0\n    for x in xs:\n        v = (x + 1 if x > 10 else x - 1) if x > 0 else (x * 2 if x < -10 else 0)\n        s += v\n    return s\n",
    ] {
        let insns = lowered_insns(src);
        assert_eq!(total_moves(&insns), 0, "{src}\n{insns:?}");
    }
}

// ── Multi-use stored values written in place (#3730) ────────────────────────

#[test]
fn stored_multi_use_value_is_written_into_its_local_3730() {
    // A rotated compound `while` re-reads a parameter (no loop phi) updated in
    // the body, so the update has more uses than its `StoreLocal`: it must
    // still be written straight into the parameter's register.
    for src in [
        "def f(n, m):\n    while n > 0 and n != m:\n        n -= 2\n    return n\n",
        "def f(xs, i, n):\n    while i < n and xs[i]:\n        i += 1\n    return i\n",
        "def f(a, b):\n    a = a * b\n    return a + a\n",
    ] {
        let insns = lowered_insns(src);
        assert_eq!(total_moves(&insns), 0, "{src}\n{insns:?}");
    }
}

#[test]
fn temp_phi_live_operand_after_merge_is_not_clobbered_3720() {
    use crate::bytecode::Insn;

    // `t` is both the short-circuit LHS of `t and (b + 2)` and still live
    // after the merge in `return (t, x)`: the RHS computation (`b + 2`) MUST
    // NOT write into `t`'s register!
    let src = "\
def f(a, b):
    t = a + 1
    x = t and (b + 2)
    return (t, x)
";
    let insns = lowered_insns(src);
    let binops: Vec<u32> = insns
        .iter()
        .filter_map(|i| match i {
            Insn::BinOpConst(dst, ..) | Insn::BinOp(dst, ..) => Some(*dst),
            _ => None,
        })
        .collect();
    assert_eq!(binops.len(), 2, "expected two BinOps: {insns:?}");
    assert_ne!(
        binops[0], binops[1],
        "live LHS temp r{} must not be clobbered by RHS r{}: {insns:?}",
        binops[0], binops[1]
    );

    // Local operand reuse, exception-raising RHS, and del/reassignment must
    // also lower cleanly without clobbering.
    for case in [
        "def f(a, b):\n    x = a and b\n    return (a, b, x)\n",
        "def f(a, b):\n    x = a or b\n    return (a, b, x)\n",
        "def f(xs, flag):\n    v = 99\n    try:\n        v = 1 if flag else xs[100]\n    except IndexError:\n        return v\n    return v\n",
        "def f(a, b):\n    x = 99\n    try:\n        x = a() and b()\n    except ValueError:\n        return x\n    return x\n",
        "def f(a, b):\n    x = a + 1 if a > 0 else b + 1\n    del a\n    return x\n",
    ] {
        let mut mir = lower_source_fn(case, "f");
        run_mir_passes(&mut mir);
        verify_mir(&mir).unwrap();
        let _ = lower_mir_to_fncode(&mir);
    }
}

#[test]
fn temp_phi_preserves_call_receiver_reuse_3720() {
    // Coalescing `flag or g(a).m(a)` must still let `.m(a)` overwrite its
    // dying receiver temp so `#3318` immediate drop semantics stay intact.
    let src = "\
def f(flag, g, a):
    return flag or g(a).m(a)
";
    let calls = optimized_method_calls(src, "f");
    assert_eq!(calls.len(), 1);
    let (dst, obj, num_locals) = calls[0];
    assert!(obj >= num_locals, "receiver must be a temp, got r{obj}");
    assert_eq!(dst, obj, "result must overwrite the dead receiver temp");
}

// ── Exception-handler liveness across out-of-line cold raise blocks (#4034) ─

#[test]
fn with_raise_in_loop_preserves_context_register_4034() {
    use crate::bytecode::Insn;

    // Issue #4034: loop-aware layout moves the unconditional `raise` block
    // after the loop (and after the `with` handler). MIR liveness must still
    // treat the context-manager register read by the handler as live across
    // the cold raise block so regalloc cannot overwrite it.
    let src = "\
def f():
    for _ in range(2):
        with A():
            raise KeyError('x')
    return 'ok'
";
    let mut mir = lower_source_fn(src, "f");
    run_mir_passes(&mut mir);
    verify_mir(&mir).unwrap();
    let code = lower_mir_to_fncode(&mir);

    // Find the context-manager register read by the exception-path `__exit__`
    // (`LoadSpecialForWith { proto: 1, obj, .. }`).
    let exit_objs: Vec<u32> = code
        .insns
        .iter()
        .filter_map(|i| match i {
            Insn::LoadSpecialForWith { obj, proto: 1, .. } => Some(*obj),
            _ => None,
        })
        .collect();
    assert_eq!(
        exit_objs.len(),
        1,
        "expected one __exit__ load: {:?}",
        code.insns
    );
    let ctx_reg = exit_objs[0];

    // Find the out-of-line `RaiseValue` block and verify nothing in that block
    // (after the preceding `Return`/`ReturnNone` or `Jump`) writes `ctx_reg`.
    let raise_pc = code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::RaiseValue(_)))
        .expect("expected RaiseValue in lowered bytecode");
    let block_start = (0..raise_pc)
        .rev()
        .find(|&pc| {
            matches!(
                code.insns[pc],
                Insn::Return(_) | Insn::ReturnNone | Insn::Jump(_) | Insn::RaiseReRaise
            )
        })
        .map_or(0, |pc| pc + 1);
    for (pc, insn) in code.insns[block_start..=raise_pc].iter().enumerate() {
        let writes_ctx = match insn {
            Insn::LoadGlobal(d, _)
            | Insn::LoadConst(d, _)
            | Insn::LoadNone(d)
            | Insn::Move(d, _)
            | Insn::Call(d, _) => *d == ctx_reg,
            _ => false,
        };
        assert!(
            !writes_ctx,
            "cold raise block pc={} clobbered context register r{ctx_reg}: {:?}\nfull={:?}",
            block_start + pc,
            insn,
            code.insns
        );
    }
}

#[test]
fn multi_item_with_raise_in_loop_preserves_both_context_registers_4034() {
    use crate::bytecode::Insn;

    let src = "\
def f():
    for _ in range(2):
        with A(), B():
            raise KeyError('x')
    return 'ok'
";
    let mut mir = lower_source_fn(src, "f");
    run_mir_passes(&mut mir);
    verify_mir(&mir).unwrap();
    let code = lower_mir_to_fncode(&mir);

    let mut exit_objs: Vec<u32> = code
        .insns
        .iter()
        .filter_map(|i| match i {
            Insn::LoadSpecialForWith { obj, proto: 1, .. } => Some(*obj),
            _ => None,
        })
        .collect();
    exit_objs.sort_unstable();
    exit_objs.dedup();
    assert_eq!(
        exit_objs.len(),
        2,
        "expected distinct outer and inner context registers across __exit__ loads: {:?}",
        code.insns
    );

    let raise_pc = code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::RaiseValue(_)))
        .expect("expected RaiseValue");
    let block_start = (0..raise_pc)
        .rev()
        .find(|&pc| {
            matches!(
                code.insns[pc],
                Insn::Return(_) | Insn::ReturnNone | Insn::Jump(_) | Insn::RaiseReRaise
            )
        })
        .map_or(0, |pc| pc + 1);
    for (pc, insn) in code.insns[block_start..=raise_pc].iter().enumerate() {
        let written = match insn {
            Insn::LoadGlobal(d, _)
            | Insn::LoadConst(d, _)
            | Insn::LoadNone(d)
            | Insn::Move(d, _)
            | Insn::Call(d, _) => Some(*d),
            _ => None,
        };
        if let Some(d) = written {
            assert!(
                !exit_objs.contains(&d),
                "cold raise block pc={} clobbered context register r{d} (live={exit_objs:?}): {:?}",
                block_start + pc,
                code.insns
            );
        }
    }
}

#[test]
fn mid_block_pop_except_protects_handler_live_values_before_pop_4034() {
    use crate::bytecode::Insn;
    use smallvec::SmallVec;

    // Construct a minimal MirFn where:
    // - bb0 loads canonical local r0 into v0, then SetupExcept -> try=bb2, handler=bb1
    // - bb1 (handler, laid out BEFORE bb2 via loop back-edge or direct RPO): reads v0 and returns it
    // - bb2 (protected try body): clobbers local r0 via StoreLocal(0, v_clobber), defines temp v_tmp
    //   via LoadGlobal (can raise -> bb1!), then PopExcept, then returns v_tmp.
    // Because bb2 has a mid-block PopExcept after the clobber + LoadGlobal:
    // 1. v0 MUST NOT be coalesced into canonical local r0 (clobbered before PopExcept!).
    // 2. v_tmp (defined before PopExcept) MUST NOT share a register with v0!
    let mut f = MirFn::empty_for_test("mid_pop_except", 1);
    f.names.push(crate::ast::Symbol::from("boom"));
    let v0 = f.fresh_val();
    let v_clobber = f.fresh_val();
    let v_tmp = f.fresh_val();

    // bb0: entry -> SetupExcept(try=bb2, handler=bb1)
    f.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![inst(Some(v0), MirOp::LoadLocal(0))],
        term: Terminator::SetupExcept {
            try_bb: BlockId(2),
            try_args: Vec::new(),
            handler_bb: BlockId(1),
            handler_args: Vec::new(),
        },
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    // bb1: handler -> returns v0
    f.blocks.push(MirBlock {
        id: BlockId(1),
        params: Vec::new(),
        instrs: Vec::new(),
        term: Terminator::Return(v0),
        term_lineno: 2,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0)],
        exc_depth: 0,
    });
    // bb2: try body -> clobbers r0, calls LoadGlobal(boom) while protected, PopExcept, Return(v_tmp)
    f.blocks.push(MirBlock {
        id: BlockId(2),
        params: Vec::new(),
        instrs: vec![
            inst(Some(v_clobber), MirOp::Const(Value::int(123))),
            inst(
                None,
                MirOp::StoreLocal {
                    reg: 0,
                    val: v_clobber,
                },
            ),
            inst(Some(v_tmp), MirOp::LoadGlobal { name_idx: 0 }),
            inst(
                None,
                MirOp::SideEffectInsn {
                    insn: Insn::PopExcept,
                    uses: SmallVec::new(),
                    defs: SmallVec::new(),
                },
            ),
        ],
        term: Terminator::Return(v_tmp),
        term_lineno: 3,
        term_col_span: (0, 0, 0, 0),
        preds: vec![BlockId(0)],
        exc_depth: 1,
    });

    verify_mir(&f).unwrap();
    let code = lower_mir_to_fncode(&f);

    // Handler's `Return(r_v0)` must not read clobbered local r0, and must not
    // share its register with `LoadGlobal(r_tmp, 0)` before `PopExcept`.
    let load_global_reg = code
        .insns
        .iter()
        .find_map(|i| match i {
            Insn::LoadGlobal(dst, 0) => Some(*dst),
            _ => None,
        })
        .expect("expected LoadGlobal");
    let setup_pc = code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::SetupExcept(_)))
        .expect("expected SetupExcept");
    let Insn::SetupExcept(off) = code.insns[setup_pc] else {
        unreachable!()
    };
    let handler_pc = (setup_pc as i64 + 1 + off as i64) as usize;
    let Insn::Return(handler_ret_reg) = code.insns[handler_pc] else {
        panic!(
            "expected Return at handler_pc={handler_pc}, got {:?}",
            code.insns
        );
    };
    assert_ne!(
        handler_ret_reg, 0,
        "v0 must not coalesce into clobbered local r0 before PopExcept: {:?}",
        code.insns
    );
    assert_ne!(
        handler_ret_reg, load_global_reg,
        "LoadGlobal before PopExcept must not clobber handler-live register r{handler_ret_reg}: {:?}",
        code.insns
    );
}

// ── Call-window operand retargeting (#4112, v13 Z5) ─────────────────────────

#[test]
fn call_window_retargets_isinstance_and_global_args_4112() {
    use crate::bytecode::Insn;

    // `isinstance(i, int)`: `isinstance` and `int` load directly into `base`
    // and `base + 2`; only the local `i` needs a `Move` into `base + 1`.
    let insns = lowered_insns("def f(i):\n    return isinstance(i, int)\n");
    let call_pc = insns
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 2)))
        .expect("expected Call(_, 2)");
    let Insn::Call(base, 2) = insns[call_pc] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&insns[..call_pc]),
        1,
        "only local `i` should emit a Move before Call: {insns:?}"
    );
    assert!(
        insns[..call_pc]
            .iter()
            .any(|i| matches!(i, Insn::LoadGlobal(d, _) if *d == base)),
        "callee LoadGlobal must retarget directly into base r{base}: {insns:?}"
    );
    assert!(
        insns[..call_pc]
            .iter()
            .any(|i| matches!(i, Insn::LoadGlobal(d, _) if *d == base + 2)),
        "arg LoadGlobal must retarget directly into base+2 r{}: {insns:?}",
        base + 2
    );
    assert!(
        insns[..call_pc]
            .iter()
            .any(|i| matches!(i, Insn::Move(d, 0) if *d == base + 1)),
        "local `i` must Move into base+1 r{}: {insns:?}",
        base + 1
    );
}

#[test]
fn call_window_retargets_none_args_on_call_and_method_4112() {
    use crate::bytecode::Insn;

    // Plain call with local callee and 3 None args: only 1 Move (for `g`).
    let insns = lowered_insns("def f(g):\n    return g(None, None, None)\n");
    let call_pc = insns
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 3)))
        .expect("expected Call(_, 3)");
    let Insn::Call(base, 3) = insns[call_pc] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&insns[..call_pc]),
        1,
        "only local callee should Move before Call: {insns:?}"
    );
    for offset in 1..=3 {
        assert!(
            insns[..call_pc]
                .iter()
                .any(|i| matches!(i, Insn::LoadNone(d) if *d == base + offset)),
            "LoadNone must retarget directly into r{}: {insns:?}",
            base + offset
        );
    }

    // Method call `cm.m(None, None, None)`: ZERO Moves before CallMethod.
    let method_insns = lowered_insns("def f(cm):\n    return cm.m(None, None, None)\n");
    let cm_pc = method_insns
        .iter()
        .position(|i| matches!(i, Insn::CallMethod { nargs: 3, .. }))
        .expect("expected CallMethod nargs=3");
    let Insn::CallMethod { args_base, .. } = method_insns[cm_pc] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&method_insns[..cm_pc]),
        0,
        "cm.m(None, None, None) should emit zero Moves: {method_insns:?}"
    );
    for offset in 0..3 {
        assert!(
            method_insns[..cm_pc]
                .iter()
                .any(|i| matches!(i, Insn::LoadNone(d) if *d == args_base + offset)),
            "CallMethod LoadNone must retarget directly into r{}: {method_insns:?}",
            args_base + offset
        );
    }

    // Keyword call & keyword method call retarget constant/None args too.
    let kw_insns = lowered_insns("def f(g, x):\n    return g(x, a=None, b=1)\n");
    let kw_pc = kw_insns
        .iter()
        .position(|i| matches!(i, Insn::CallKw { total: 3, .. }))
        .expect("expected CallKw");
    assert_eq!(
        total_moves(&kw_insns[..kw_pc]),
        2,
        "only local callee and local `x` should Move before CallKw: {kw_insns:?}"
    );

    let mkw_insns = lowered_insns("def f(cm, x):\n    return cm.m(x, a=None, b=1)\n");
    let mkw_pc = mkw_insns
        .iter()
        .position(|i| matches!(i, Insn::CallMethodKw(_)))
        .expect("expected CallMethodKw");
    assert_eq!(
        total_moves(&mkw_insns[..mkw_pc]),
        1,
        "only local `x` should Move before CallMethodKw: {mkw_insns:?}"
    );
}

#[test]
fn call_window_never_retargets_across_nested_call_4112() {
    use crate::bytecode::Insn;

    // `h(g(x), x, int)`: local `x` forces the outer call onto `scratch_base`
    // (shared with the inner `g(x)` call). `int` (loaded AFTER `g(x)`) retargets
    // directly into `outer_base + 3`, while `h` (loaded BEFORE `g(x)`) MUST NOT
    // retarget into `outer_base` across `g(x)`'s call window.
    let insns = lowered_insns("def f(x):\n    return h(g(x), x, int)\n");
    let call_pcs: Vec<usize> = insns
        .iter()
        .enumerate()
        .filter_map(|(pc, i)| matches!(i, Insn::Call(..)).then_some(pc))
        .collect();
    assert_eq!(
        call_pcs.len(),
        2,
        "expected inner and outer calls: {insns:?}"
    );
    let inner_pc = call_pcs[0];
    let outer_pc = call_pcs[1];
    let Insn::Call(inner_base, 1) = insns[inner_pc] else {
        panic!("expected inner Call(_, 1): {insns:?}");
    };
    let Insn::Call(outer_base, 3) = insns[outer_pc] else {
        panic!("expected outer Call(_, 3): {insns:?}");
    };
    assert_eq!(
        inner_base, outer_base,
        "both calls should share scratch_base to exercise nested-window safety: {insns:?}"
    );
    // `h` was loaded before `inner_pc` and must stay below `outer_base` so
    // `inner_pc` cannot clobber it.
    let h_load_reg = insns[..inner_pc]
        .iter()
        .find_map(|i| match i {
            Insn::LoadGlobal(d, 0) => Some(*d),
            _ => None,
        })
        .expect("expected LoadGlobal for outer callee before inner call");
    assert_ne!(
        h_load_reg, outer_base,
        "outer callee must not retarget across inner call window: {insns:?}"
    );
    // `int` loaded after `inner_pc` SHOULD retarget directly into `outer_base + 3`.
    assert!(
        insns[inner_pc + 1..outer_pc]
            .iter()
            .any(|i| matches!(i, Insn::LoadGlobal(d, _) if *d == outer_base + 3)),
        "trailing `int` after inner call should retarget into outer_base+3: {insns:?}"
    );

    // `h(int, x, g(x))`: `h` and `int` are loaded BEFORE `g(x)` and neither may
    // retarget into `outer_base` or `outer_base + 1` across `g(x)`.
    let insns2 = lowered_insns("def f(x):\n    return h(int, x, g(x))\n");
    let call_pcs2: Vec<usize> = insns2
        .iter()
        .enumerate()
        .filter_map(|(pc, i)| matches!(i, Insn::Call(..)).then_some(pc))
        .collect();
    assert_eq!(call_pcs2.len(), 2, "expected 2 calls: {insns2:?}");
    let inner2 = call_pcs2[0];
    let outer2 = call_pcs2[1];
    let Insn::Call(inner_base2, 1) = insns2[inner2] else {
        panic!("expected inner Call(_, 1): {insns2:?}");
    };
    let Insn::Call(outer_base2, 3) = insns2[outer2] else {
        panic!("expected outer Call(_, 3): {insns2:?}");
    };
    assert_eq!(inner_base2, outer_base2, "{insns2:?}");
    assert!(
        !insns2[..inner2]
            .iter()
            .any(|i| matches!(i, Insn::LoadGlobal(d, _) if *d == outer_base2 + 1)),
        "`int` before nested call must not retarget into outer_base+1: {insns2:?}"
    );
    assert!(
        !insns2[..inner2]
            .iter()
            .any(|i| matches!(i, Insn::LoadGlobal(d, 0) if *d == outer_base2)),
        "`h` before nested call must not retarget into outer_base: {insns2:?}"
    );
}

#[test]
fn call_window_preserves_multi_use_and_handles_duplicate_globals_4112() {
    use crate::bytecode::Insn;

    // Multi-use local `t = int; return g(t, t)`: `t` must NOT be retargeted,
    // and both argument slots must receive Moves from `t`.
    let multi = lowered_insns("def f(g):\n    t = int\n    return g(t, t)\n");
    let call_pc = multi
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 2)))
        .expect("expected Call(_, 2)");
    let Insn::Call(base, 2) = multi[call_pc] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&multi[..call_pc]),
        3,
        "multi-use `t` must not be retargeted (expected 3 Moves): {multi:?}"
    );
    assert!(
        multi[..call_pc]
            .iter()
            .any(|i| matches!(i, Insn::LoadGlobal(d, _) if *d < base)),
        "`t = int` must write into canonical local/temp below scratch base: {multi:?}"
    );

    // Distinct single-use duplicate globals `g(int, int)`: both `LoadGlobal`s
    // retarget directly into `base + 1` and `base + 2` (only `g` moves).
    let dup = lowered_insns("def f(g):\n    return g(int, int)\n");
    let dup_call_pc = dup
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 2)))
        .expect("expected Call(_, 2)");
    let Insn::Call(dup_base, 2) = dup[dup_call_pc] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&dup[..dup_call_pc]),
        1,
        "only local callee `g` should Move for g(int, int): {dup:?}"
    );
    assert!(
        dup[..dup_call_pc]
            .iter()
            .any(|i| matches!(i, Insn::LoadGlobal(d, _) if *d == dup_base + 1))
            && dup[..dup_call_pc]
                .iter()
                .any(|i| matches!(i, Insn::LoadGlobal(d, _) if *d == dup_base + 2)),
        "both duplicate `LoadGlobal int` loads must retarget into distinct window slots: {dup:?}"
    );
}

#[test]
fn call_window_never_hoists_move_before_raising_load_global_4112() {
    use crate::bytecode::Insn;

    // `g(undefined_global)` where `g` is a local: `Move(base, g)` must stay
    // AFTER `LoadGlobal(base + 1, "undefined_global")` so an unwinding NameError
    // never leaves an extra reference to `g` pinned in a scratch slot.
    let insns = lowered_insns("def f(g):\n    return g(undefined_global)\n");
    let lg_pc = insns
        .iter()
        .position(|i| matches!(i, Insn::LoadGlobal(..)))
        .expect("expected LoadGlobal");
    let mv_pc = insns
        .iter()
        .position(|i| matches!(i, Insn::Move(_, 0)))
        .expect("expected Move from local g");
    assert!(
        mv_pc > lg_pc,
        "Move from local callee must not be hoisted before raising LoadGlobal: {insns:?}"
    );
}

// ── MirPipelineCtx equivalence & analysis-count tests (#4171) ────────────────

/// Reference uncached MIR pipeline matching the pre-#4171 unconditional
/// pass + `infer_mir_types` sequence, used to verify bit-for-bit MIR
/// equivalence of [`MirPipelineCtx`].
fn run_mir_passes_uncached_reference(func: &mut MirFn) {
    mir_sccp(func);
    mir_const_fold(func);
    mir_copy_prop(func);
    infer_mir_types(func);
    mir_reassociate(func);
    mir_const_fold(func);
    infer_mir_types(func);
    mir_algebraic_simplify(func);
    mir_copy_prop(func);
    infer_mir_types(func);
    mir_cse(func);
    mir_copy_prop(func);
    mir_const_branch_elim(func);
    mir_dce(func);
    mir_copy_prop(func);
    mir_dce(func);
    infer_mir_types(func);
}

#[test]
fn mir_pipeline_ctx_matches_uncached_mir_bit_for_bit_and_cuts_analysis_runs_4171() {
    let cases = [
        ("trivial", "def f(x):\n    return x + 1\n", 1, 0),
        (
            "const_fold_and_tuple",
            "def f():\n    a = (1 + 2) * (3 + 4)\n    return (a, 10, 20)\n",
            5,
            0,
        ),
        (
            "reassociate_and_algebraic",
            "def f(n):\n    x = 0\n    i = 0\n    while i < n:\n        x = ((x + 1) + 2) + 0\n        x = (x * 1) | 0\n        i += 1\n    return x\n",
            5,
            1,
        ),
        (
            "cse_diamond",
            "def f(c, n):\n    x = 0\n    y = 0\n    i = 0\n    while i < n:\n        a = i + 7\n        if c:\n            x = a + (i + 7)\n        else:\n            y = (i + 7) * 2\n        i += 1\n    return x + y\n",
            5,
            1,
        ),
        (
            "sccp_constant_branch",
            "def f(k):\n    flag = 2 + 2 == 4\n    if flag:\n        v = 10\n    else:\n        v = k * 999\n    return v + 5\n",
            5,
            0,
        ),
        (
            "const_branch_after_algebraic",
            "def f(n):\n    x = 0\n    i = 0\n    while i < n:\n        x = x + 1\n        i += 1\n    z = x - x\n    if z:\n        return 1\n    return 2\n",
            5,
            1,
        ),
        (
            "for_range_loop",
            "def f(n):\n    s = 0\n    for k in range(n):\n        s += k * 2\n    return s\n",
            5,
            1,
        ),
        (
            "try_except_finally",
            "def f(x):\n    out = 0\n    try:\n        out = (10 + 5) // x\n    except ZeroDivisionError:\n        out = -1\n    finally:\n        out += 1\n    return out\n",
            5,
            1,
        ),
        (
            "closure",
            "def f(x):\n    y = 1 + 2\n    def g(z):\n        nonlocal x\n        x = x + y + z\n        return x\n    return g(4)\n",
            5,
            1,
        ),
        (
            "unreachable_dead_code",
            "def f(x):\n    return x + 1\n    y = x + 2\n    return y\n",
            5,
            0,
        ),
        (
            "float_identities",
            "def f(n):\n    x = 1.5\n    i = 0\n    while i < n:\n        x = (x * 1.0) - 0.0\n        x = x / 1.0\n        i += 1\n    return x\n",
            5,
            1,
        ),
    ];

    for (label, src, max_infer_new, max_dom) in cases {
        let base = lower_source_fn(src, "f");

        let mut reference = base.clone();
        run_mir_passes_uncached_reference(&mut reference);
        verify_mir(&reference)
            .unwrap_or_else(|e| panic!("{label}: reference verifier failed: {e}"));
        let ref_printed = format_mir_fn(&reference);

        // 1. `MirPipelineCtx::new()` (conservative start: `types_valid = false`).
        let mut cached_new = base.clone();
        let mut ctx_new = MirPipelineCtx::new();
        run_mir_passes_with_ctx(&mut cached_new, &mut ctx_new);
        verify_mir(&cached_new)
            .unwrap_or_else(|e| panic!("{label}: cached_new verifier failed: {e}"));
        assert_eq!(
            format_mir_fn(&cached_new),
            ref_printed,
            "{label}: MIR text diverged under MirPipelineCtx::new()"
        );
        assert_eq!(
            cached_new.val_types, reference.val_types,
            "{label}: val_types diverged under MirPipelineCtx::new()"
        );
        assert!(
            ctx_new.infer_types_runs <= max_infer_new,
            "{label}: expected <= {max_infer_new} infer_mir_types runs (new), got {}",
            ctx_new.infer_types_runs
        );
        assert!(
            ctx_new.dom_compute_runs <= max_dom,
            "{label}: expected <= {max_dom} DominatorTree::compute runs (new), got {}",
            ctx_new.dom_compute_runs
        );

        // 2. `MirPipelineCtx::with_valid_types()` (matching `optimize_fncode_via_mir`
        //    right after `lower_fncode_to_mir`).
        let mut cached_valid = base;
        let mut ctx_valid = MirPipelineCtx::with_valid_types();
        run_mir_passes_with_ctx(&mut cached_valid, &mut ctx_valid);
        verify_mir(&cached_valid)
            .unwrap_or_else(|e| panic!("{label}: cached_valid verifier failed: {e}"));
        assert_eq!(
            format_mir_fn(&cached_valid),
            ref_printed,
            "{label}: MIR text diverged under MirPipelineCtx::with_valid_types()"
        );
        assert_eq!(
            cached_valid.val_types, reference.val_types,
            "{label}: val_types diverged under MirPipelineCtx::with_valid_types()"
        );
        assert!(
            ctx_valid.infer_types_runs <= ctx_new.infer_types_runs,
            "{label}: with_valid_types should run <= new ({} vs {})",
            ctx_valid.infer_types_runs,
            ctx_new.infer_types_runs
        );
        assert!(
            ctx_valid.dom_compute_runs <= max_dom,
            "{label}: expected <= {max_dom} DominatorTree::compute runs (valid), got {}",
            ctx_valid.dom_compute_runs
        );
        if label == "trivial" {
            assert_eq!(
                ctx_valid.infer_types_runs, 0,
                "trivial function after lower_fncode_to_mir should need 0 extra infer_mir_types runs"
            );
            assert_eq!(
                ctx_valid.dom_compute_runs, 0,
                "trivial single-block function should need 0 DominatorTree::compute runs"
            );
        }
    }
}

#[test]
fn mir_pipeline_ctx_invalidation_and_rpo_semantics_4171() {
    let mut f = lower_source_fn(
        "def f(c, x):\n    if c:\n        y = x + 1\n    else:\n        y = x + 2\n    return y\n",
        "f",
    );
    let mut ctx = MirPipelineCtx::new();

    // RPO matches DominatorTree::compute(f).rpo without building DominatorTree.
    let expected_rpo = DominatorTree::compute(&f).rpo;
    assert_eq!(ctx.rpo(&f), expected_rpo.as_slice());
    assert_eq!(ctx.dom_compute_runs, 0);

    // Repeated ensure_types is a no-op until invalidated.
    ctx.ensure_types(&mut f);
    ctx.ensure_types(&mut f);
    assert_eq!(ctx.infer_types_runs, 1);

    // Repeated dom() caches DominatorTree.
    let _ = ctx.dom(&f);
    let _ = ctx.dom(&f);
    assert_eq!(ctx.dom_compute_runs, 1);

    // invalidate_values drops types_valid but preserves dom.
    ctx.invalidate_values();
    ctx.ensure_types(&mut f);
    let _ = ctx.dom(&f);
    assert_eq!(ctx.infer_types_runs, 2);
    assert_eq!(ctx.dom_compute_runs, 1);

    // invalidate_cfg drops both types_valid and dom.
    ctx.invalidate_cfg();
    ctx.ensure_types(&mut f);
    let _ = ctx.dom(&f);
    assert_eq!(ctx.infer_types_runs, 3);
    assert_eq!(ctx.dom_compute_runs, 2);
}

// ── Generalized windowed emission (#4177, Phase 4A) ──────────────────────────

fn lowered_fn(src: &str) -> crate::bytecode::FnCode {
    let mut mir = lower_source_fn(src, "f");
    run_mir_passes(&mut mir);
    verify_mir(&mir).unwrap();
    lower_mir_to_fncode(&mir)
}

#[test]
fn windowed_make_function_eliminates_default_and_annotation_moves_4177() {
    use crate::bytecode::Insn;

    // Contiguous constant defaults: 0 Moves before MakeFunction.
    let def_code =
        lowered_fn("def f():\n    def inner(y=1, z=2):\n        return y + z\n    return inner\n");
    let mf_pc = def_code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::MakeFunction(..)))
        .expect("expected MakeFunction");
    assert_eq!(
        total_moves(&def_code.insns[..mf_pc]),
        0,
        "def inner(y=1, z=2) should emit 0 Moves before MakeFunction: {:?}",
        def_code.insns
    );

    // Contiguous global annotations: 0 Moves before MakeFunction.
    let annot_code =
        lowered_fn("def f():\n    def g(x: int) -> int:\n        return x\n    return g\n");
    let annot_mf_pc = annot_code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::MakeFunction(..)))
        .expect("expected MakeFunction");
    assert_eq!(
        total_moves(&annot_code.insns[..annot_mf_pc]),
        0,
        "def g(x: int) -> int should emit 0 Moves before MakeFunction: {:?}",
        annot_code.insns
    );

    // Dual window: non-contiguous defaults `[local a, LoadConst 2]` + contiguous
    // annotations `[LoadGlobal int, LoadGlobal str, LoadGlobal bool]`.
    // Only local `a` should Move; `2`, `int`, `str`, `bool` need 0 Moves.
    let mixed_code = lowered_fn(
        "def f(a):\n    def g(x: int = a, y: str = 2) -> bool:\n        return (x, y)\n    return g\n",
    );
    let mixed_mf_pc = mixed_code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::MakeFunction(..)))
        .expect("expected MakeFunction");
    assert_eq!(
        total_moves(&mixed_code.insns[..mixed_mf_pc]),
        1,
        "only local default `a` should Move before MakeFunction: {:?}",
        mixed_code.insns
    );

    // Dual window where BOTH defaults and annotations are non-contiguous
    // (`t` reused across two annotations and `b` out-of-order with const `1`).
    // Both windows pack contiguously without overlapping.
    let dual_code = lowered_fn(
        "def f(a, b, t):\n    def g(x: t = b, y: int = 1) -> t:\n        return (x, y, a)\n    return g\n",
    );
    let dual_mf_pc = dual_code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::MakeFunction(..)))
        .expect("expected MakeFunction");
    let Insn::MakeFunction(desc_idx) = dual_code.insns[dual_mf_pc] else {
        unreachable!()
    };
    let desc = dual_code.descs[desc_idx as usize].as_make_function();
    assert_eq!(desc.defs_n, 2);
    assert_eq!(desc.annots_n, 3);
    assert_eq!(
        desc.annots_base,
        desc.defs_base + desc.defs_n,
        "dual non-contiguous MakeFunction windows must pack disjointly: {desc:?}"
    );
    // `b`, `t`, `t` move (3 Moves); `LoadConst 1` and `LoadGlobal int` retarget directly.
    assert_eq!(
        total_moves(&dual_code.insns[..dual_mf_pc]),
        3,
        "LoadConst 1 and LoadGlobal int must retarget without Moves: {:?}",
        dual_code.insns
    );
}

#[test]
fn windowed_make_class_eliminates_base_and_kwarg_moves_4177() {
    use crate::bytecode::Insn;

    // Single global base: 0 Moves before MakeClass.
    let c1 = lowered_fn("def f():\n    class C(object):\n        pass\n    return C\n");
    let mc1 = c1
        .insns
        .iter()
        .position(|i| matches!(i, Insn::MakeClass(..)))
        .expect("expected MakeClass");
    assert_eq!(
        total_moves(&c1.insns[..mc1]),
        0,
        "class C(object) should emit 0 Moves before MakeClass: {:?}",
        c1.insns
    );

    // Contiguous local bases + metaclass: 0 Moves before MakeClass.
    let c2 = lowered_fn(
        "def f(A, B):\n    class C(A, B, metaclass=type):\n        pass\n    return C\n",
    );
    let mc2 = c2
        .insns
        .iter()
        .position(|i| matches!(i, Insn::MakeClass(..)))
        .expect("expected MakeClass");
    assert_eq!(
        total_moves(&c2.insns[..mc2]),
        0,
        "class C(A, B, metaclass=type) should emit 0 Moves before MakeClass: {:?}",
        c2.insns
    );

    // Non-contiguous bases `[A, object]` + non-contiguous kwargs `[1, x]`:
    // `object` and `1` retarget; only `A` and `x` Move.
    let c3 =
        lowered_fn("def f(A, x):\n    class C(A, object, k=1, m=x):\n        pass\n    return C\n");
    let mc3 = c3
        .insns
        .iter()
        .position(|i| matches!(i, Insn::MakeClass(..)))
        .expect("expected MakeClass");
    let Insn::MakeClass(desc_idx) = c3.insns[mc3] else {
        unreachable!()
    };
    let desc = c3.descs[desc_idx as usize].as_make_class();
    assert_eq!(desc.bases_n, 2);
    assert_eq!(desc.kwarg_n, 2);
    assert_eq!(
        desc.kwarg_base,
        desc.bases_base + desc.bases_n,
        "dual non-contiguous MakeClass windows must pack disjointly: {desc:?}"
    );
    assert_eq!(
        total_moves(&c3.insns[..mc3]),
        2,
        "only locals `A` and `x` should Move before MakeClass: {:?}",
        c3.insns
    );
}

#[test]
fn windowed_build_dict_eliminates_const_moves_4177() {
    use crate::bytecode::Insn;

    // All-constant non-str-key dict `{1: 2, 3: 4}`: 0 Moves before BuildDict.
    let d_int = lowered_insns("def f():\n    return {1: 2, 3: 4}\n");
    let bd1 = d_int
        .iter()
        .position(|i| matches!(i, Insn::BuildDict(..)))
        .expect("expected BuildDict");
    assert_eq!(
        total_moves(&d_int[..bd1]),
        0,
        "{{1: 2, 3: 4}} should emit 0 Moves before BuildDict: {d_int:?}"
    );

    // Variable keys + constant values `{a: 1, b: 2}`: only locals `a` and `b` Move;
    // `1` and `2` retarget directly into window slots `base+1` and `base+3`.
    let d_var = lowered_insns("def f(a, b):\n    return {a: 1, b: 2}\n");
    let bd2 = d_var
        .iter()
        .position(|i| matches!(i, Insn::BuildDict(..)))
        .expect("expected BuildDict");
    let Insn::BuildDict(_, base, 2, _) = d_var[bd2] else {
        panic!("expected BuildDict(_, _, 2, _): {d_var:?}");
    };
    assert_eq!(
        total_moves(&d_var[..bd2]),
        2,
        "{{a: 1, b: 2}} should only Move `a` and `b` (no LoadConst->Move): {d_var:?}"
    );
    assert!(
        d_var[..bd2]
            .iter()
            .any(|i| matches!(i, Insn::LoadConst(d, _) if *d == base + 1))
            && d_var[..bd2]
                .iter()
                .any(|i| matches!(i, Insn::LoadConst(d, _) if *d == base + 3)),
        "constant dict values must retarget directly into base+1 and base+3: {d_var:?}"
    );
}

#[test]
fn windowed_build_string_eliminates_fstring_moves_4177() {
    use crate::bytecode::Insn;

    for src in [
        "def f(a, b):\n    return f\"{a}-{b}\"\n",
        "def f(a, b):\n    return f\"pre-{a}-{b}-post\"\n",
        "def f(a, b):\n    s = f\"{a}-{b}\"\n    return (s, a, b)\n",
    ] {
        let insns = lowered_insns(src);
        let bs = insns
            .iter()
            .position(|i| matches!(i, Insn::BuildString(..)))
            .expect("expected BuildString");
        assert_eq!(
            total_moves(&insns[..bs]),
            0,
            "f-string should emit 0 Moves before BuildString for {src}: {insns:?}"
        );
    }
}

#[test]
fn windowed_slice_ops_eliminate_moves_4177() {
    use crate::bytecode::Insn;

    // `arr[i:j:2]`: `[i, j, 2]` occupy consecutive registers -> 0 Moves!
    let gs1 = lowered_insns("def f(arr, i, j):\n    return arr[i:j:2]\n");
    let gs1_pc = gs1
        .iter()
        .position(|i| matches!(i, Insn::GetSlice(..)))
        .expect("expected GetSlice");
    assert_eq!(
        total_moves(&gs1[..gs1_pc]),
        0,
        "arr[i:j:2] should emit 0 Moves before GetSlice: {gs1:?}"
    );

    // Reversed locals `arr[i:j:2]` with params `(arr, j, i)`: `[i, j, 2]` is
    // non-contiguous, so `LoadConst 2` retargets into `base + 2` and only `i, j` Move.
    let gs2 = lowered_insns("def f(arr, j, i):\n    return arr[i:j:2]\n");
    let gs2_pc = gs2
        .iter()
        .position(|i| matches!(i, Insn::GetSlice(..)))
        .expect("expected GetSlice");
    let Insn::GetSlice(_, _, base) = gs2[gs2_pc] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&gs2[..gs2_pc]),
        2,
        "only `i` and `j` should Move before GetSlice: {gs2:?}"
    );
    assert!(
        gs2[..gs2_pc]
            .iter()
            .any(|i| matches!(i, Insn::LoadConst(d, _) if *d == base + 2)),
        "constant slice step 2 must retarget directly into base+2: {gs2:?}"
    );

    // `BuildSlice` (via `del arr[i:j:2]`): 0 Moves before BuildSlice.
    let bs = lowered_insns("def f(arr, i, j):\n    del arr[i:j:2]\n");
    let bs_pc = bs
        .iter()
        .position(|i| matches!(i, Insn::BuildSlice(..)))
        .expect("expected BuildSlice");
    assert_eq!(
        total_moves(&bs[..bs_pc]),
        0,
        "del arr[i:j:2] should emit 0 Moves before BuildSlice: {bs:?}"
    );
}

// ── Op-to-window direct retargeting (#4181, Phase 4B) ───────────────────────

#[test]
fn op_to_window_retargets_call_expr_args_4181() {
    use crate::bytecode::Insn;

    // `fn_(a + b, c.x)`: BinOp and GetAttr retarget directly into `base+1` and
    // `base+2`; only local callee `fn_` Moves.
    let insns1 = lowered_insns("def f(fn_, a, b, c):\n    return fn_(a + b, c.x)\n");
    let call1 = insns1
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 2)))
        .expect("expected Call(_, 2)");
    let Insn::Call(base1, 2) = insns1[call1] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&insns1[..call1]),
        1,
        "only local callee `fn_` should Move for fn_(a + b, c.x): {insns1:?}"
    );
    assert!(
        insns1[..call1]
            .iter()
            .any(|i| matches!(i, Insn::BinOp(d, _, _, _) if *d == base1 + 1)),
        "BinOp(a + b) must retarget directly into base+1: {insns1:?}"
    );
    assert!(
        insns1[..call1]
            .iter()
            .any(|i| matches!(i, Insn::GetAttr(d, _, _) if *d == base1 + 2)),
        "GetAttr(c.x) must retarget directly into base+2: {insns1:?}"
    );

    // `fn_(arr[i], -x)`: GetItem and UnaryOp retarget directly into `base+1`
    // and `base+2`; only local callee `fn_` Moves.
    let insns2 = lowered_insns("def f(fn_, arr, i, x):\n    return fn_(arr[i], -x)\n");
    let call2 = insns2
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 2)))
        .expect("expected Call(_, 2)");
    let Insn::Call(base2, 2) = insns2[call2] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&insns2[..call2]),
        1,
        "only local callee `fn_` should Move for fn_(arr[i], -x): {insns2:?}"
    );
    assert!(
        insns2[..call2]
            .iter()
            .any(|i| matches!(i, Insn::GetItem(d, _, _) if *d == base2 + 1)),
        "GetItem(arr[i]) must retarget directly into base+1: {insns2:?}"
    );
    assert!(
        insns2[..call2]
            .iter()
            .any(|i| matches!(i, Insn::UnaryOp(d, _, _) if *d == base2 + 2)),
        "UnaryOp(-x) must retarget directly into base+2: {insns2:?}"
    );

    // `fn_(a + 1, b + 2)`: BinOpConst retargets directly into `base+1` and `base+2`.
    let insns3 = lowered_insns("def f(fn_, a, b):\n    return fn_(a + 1, b + 2)\n");
    let call3 = insns3
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 2)))
        .expect("expected Call(_, 2)");
    let Insn::Call(base3, 2) = insns3[call3] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&insns3[..call3]),
        1,
        "only local callee `fn_` should Move for fn_(a + 1, b + 2): {insns3:?}"
    );
    assert!(
        insns3[..call3]
            .iter()
            .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d == base3 + 1))
            && insns3[..call3]
                .iter()
                .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d == base3 + 2)),
        "both BinOpConst args must retarget directly into base+1 and base+2: {insns3:?}"
    );

    // `obj.m(a + b, c.x)`: CallMethod needs ZERO Moves!
    let insns4 = lowered_insns("def f(obj, a, b, c):\n    return obj.m(a + b, c.x)\n");
    let cm = insns4
        .iter()
        .position(|i| matches!(i, Insn::CallMethod { nargs: 2, .. }))
        .expect("expected CallMethod nargs=2");
    assert_eq!(
        total_moves(&insns4[..cm]),
        0,
        "obj.m(a + b, c.x) should emit 0 Moves before CallMethod: {insns4:?}"
    );
}

#[test]
fn op_to_window_retargets_fstring_list_and_dict_4181() {
    use crate::bytecode::Insn;

    // `f"{a + 1}:{c.x}"`: walks backward across intermediate `GetAttr` and
    // `BinOpConst` to retarget both `FormatValue`s and `LoadConst` with 0 Moves.
    let fs = lowered_insns("def f(a, c):\n    return f\"{a + 1}:{c.x}\"\n");
    let bs = fs
        .iter()
        .position(|i| matches!(i, Insn::BuildString(_, _, 3)))
        .expect("expected BuildString(_, _, 3)");
    assert_eq!(
        total_moves(&fs[..bs]),
        0,
        "f\"{{a + 1}}:{{c.x}}\" should emit 0 Moves before BuildString: {fs:?}"
    );

    // `[a + 1, b + 2]`: both `BinOpConst`s retarget directly into BuildList window.
    let lst = lowered_insns("def f(a, b):\n    return [a + 1, b + 2]\n");
    let bl = lst
        .iter()
        .position(|i| matches!(i, Insn::BuildList(_, _, 2)))
        .expect("expected BuildList(_, _, 2)");
    let Insn::BuildList(_, lst_base, 2) = lst[bl] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&lst[..bl]),
        0,
        "[a + 1, b + 2] should emit 0 Moves before BuildList: {lst:?}"
    );
    assert!(
        lst[..bl]
            .iter()
            .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d == lst_base))
            && lst[..bl]
                .iter()
                .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d == lst_base + 1)),
        "BuildList expr elements must retarget into lst_base and lst_base+1: {lst:?}"
    );

    // `{k1: a + 1, k2: c.x}`: only locals `k1`, `k2` Move; `a + 1` and `c.x`
    // retarget directly into `base + 1` and `base + 3`.
    let dct = lowered_insns("def f(k1, k2, a, c):\n    return {k1: a + 1, k2: c.x}\n");
    let bd = dct
        .iter()
        .position(|i| matches!(i, Insn::BuildDict(_, _, 2, _)))
        .expect("expected BuildDict(_, _, 2, _)");
    let Insn::BuildDict(_, dct_base, 2, _) = dct[bd] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&dct[..bd]),
        2,
        "only locals k1 and k2 should Move before BuildDict: {dct:?}"
    );
    assert!(
        dct[..bd]
            .iter()
            .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d == dct_base + 1))
            && dct[..bd]
                .iter()
                .any(|i| matches!(i, Insn::GetAttr(d, _, _) if *d == dct_base + 3)),
        "BuildDict expr values must retarget into dct_base+1 and dct_base+3: {dct:?}"
    );
}

#[test]
fn op_to_window_preserves_multi_use_nested_calls_and_reg_reuse_4181() {
    use crate::bytecode::Insn;

    // Multi-use `x = a + b; return fn_(x, x)`: MUST NOT retarget `BinOp`.
    let dup = lowered_insns("def f(fn_, a, b):\n    x = a + b\n    return fn_(x, x)\n");
    let dup_call = dup
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 2)))
        .expect("expected Call(_, 2)");
    let Insn::Call(dup_base, 2) = dup[dup_call] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&dup[..dup_call]),
        3,
        "multi-use x must not retarget (expected 3 Moves): {dup:?}"
    );
    assert!(
        dup[..dup_call]
            .iter()
            .any(|i| matches!(i, Insn::BinOp(d, _, _, _) if *d < dup_base)),
        "multi-use BinOp must stay below call scratch base: {dup:?}"
    );

    // Live-after-call `x = a + b; fn_(x); return x`: MUST NOT retarget `BinOp`.
    let live = lowered_insns("def f(fn_, a, b):\n    x = a + b\n    fn_(x)\n    return x\n");
    let live_call = live
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 1)))
        .expect("expected Call(_, 1)");
    let Insn::Call(live_base, 1) = live[live_call] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&live[..live_call]),
        2,
        "live-after-call x must not retarget (expected 2 Moves): {live:?}"
    );
    assert!(
        live[..live_call]
            .iter()
            .any(|i| matches!(i, Insn::BinOp(d, _, _, _) if *d < live_base)),
        "live-after-call BinOp must stay below call scratch base: {live:?}"
    );

    // Nested call barrier: `fn_(a + 1, g(b) + 2)` retargets `g(b) + 2` after
    // inner `g(b)`, and MUST NOT retarget `a + 1` across inner `Call`.
    let nested = lowered_insns("def f(fn_, g, a, b):\n    return fn_(a + 1, g(b) + 2)\n");
    let calls: Vec<usize> = nested
        .iter()
        .enumerate()
        .filter_map(|(pc, i)| matches!(i, Insn::Call(..)).then_some(pc))
        .collect();
    assert_eq!(calls.len(), 2, "expected inner + outer calls: {nested:?}");
    let Insn::Call(outer_base, 2) = nested[calls[1]] else {
        panic!("expected outer Call(_, 2): {nested:?}");
    };
    assert!(
        !nested[..calls[0]]
            .iter()
            .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d >= outer_base)),
        "a + 1 before inner Call must not retarget into outer window: {nested:?}"
    );
    assert!(
        nested[calls[0] + 1..calls[1]]
            .iter()
            .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d == outer_base + 2)),
        "trailing g(b) + 2 after inner Call should retarget into outer_base+2: {nested:?}"
    );

    // Chained subexpressions with temp register reuse: `fn_(a + 1 + 2, b + 3)`.
    // Only local `fn_` moves; intermediate `a + 1` must stay below `base` while
    // both final argument producers write directly into `base+1` and `base+2`.
    let reuse = lowered_insns("def f(fn_, a, b):\n    return fn_((a + 1) + 2, b + 3)\n");
    let reuse_call = reuse
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 2)))
        .expect("expected Call(_, 2)");
    let Insn::Call(reuse_base, 2) = reuse[reuse_call] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&reuse[..reuse_call]),
        1,
        "only local callee `fn_` should Move for fn_((a + 1) + 2, b + 3): {reuse:?}"
    );
    assert!(
        reuse[..reuse_call]
            .iter()
            .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d < reuse_base))
            && reuse[..reuse_call]
                .iter()
                .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d == reuse_base + 1))
            && reuse[..reuse_call]
                .iter()
                .any(|i| matches!(i, Insn::BinOpConst(d, _, _, _, _) if *d == reuse_base + 2)),
        "intermediate a+1 stays below base while final args retarget into base+1/base+2: {reuse:?}"
    );

    // Forwarded call result in slot 0: `(g(a) + c)(b)` triggers
    // `can_forward_base` while local `b` forces a scratch window at `fwd_base`,
    // retargeting `BinOp` in place (`dst == lhs == fwd_base`) so only `b` Moves.
    let fwd = lowered_insns("def f(g, a, b, c):\n    return (g(a) + c)(b)\n");
    let fwd_calls: Vec<usize> = fwd
        .iter()
        .enumerate()
        .filter_map(|(pc, i)| matches!(i, Insn::Call(..)).then_some(pc))
        .collect();
    assert_eq!(fwd_calls.len(), 2, "expected 2 calls: {fwd:?}");
    let Insn::Call(fwd_base, 1) = fwd[fwd_calls[1]] else {
        panic!("expected outer Call(_, 1): {fwd:?}");
    };
    assert_eq!(
        total_moves(&fwd[fwd_calls[0] + 1..fwd_calls[1]]),
        1,
        "only local `b` should Move between inner and outer calls for (g(a) + c)(b): {fwd:?}"
    );
    assert!(
        fwd[fwd_calls[0] + 1..fwd_calls[1]]
            .iter()
            .any(|i| matches!(i, Insn::BinOp(d, l, _, _) if *d == fwd_base && *l == fwd_base)),
        "forwarded callee BinOp should retarget in place (dst == lhs == fwd_base): {fwd:?}"
    );
}

// ── Multi-use `elided_const` & `Call` base forwarding (#4186, Phase 4C-MIR) ─

#[test]
fn multi_use_elided_const_emits_zero_load_consts_4186() {
    use crate::bytecode::Insn;
    use crate::bytecode::validate::validate_bytecode_invariants;

    // 1. Straight-line multi-use constant: single `MirOp::Const(100000)` used as
    //    RHS of 3 `BinOp`s (normal + inplace) -> ZERO `LoadConst`s emitted.
    let mut f_straight = MirFn::empty_for_test("multi_straight", 2);
    let vx = f_straight.fresh_val();
    let vy = f_straight.fresh_val();
    let vc = f_straight.fresh_val();
    let vt1 = f_straight.fresh_val();
    let vt2 = f_straight.fresh_val();
    let vt3 = f_straight.fresh_val();
    let vt4 = f_straight.fresh_val();
    f_straight.blocks.push(MirBlock {
        id: BlockId(0),
        params: vec![],
        instrs: vec![
            inst(Some(vx), MirOp::LoadLocal(0)),
            inst(Some(vy), MirOp::LoadLocal(1)),
            inst(Some(vc), MirOp::Const(Value::int(100_000))),
            inst(
                Some(vt1),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: vx,
                    rhs: vc,
                    is_inplace: false,
                },
            ),
            inst(
                Some(vt2),
                MirOp::BinOp {
                    op: BinaryOp::Mul,
                    lhs: vy,
                    rhs: vc,
                    is_inplace: false,
                },
            ),
            inst(
                Some(vt3),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: vt1,
                    rhs: vc,
                    is_inplace: true,
                },
            ),
            inst(
                Some(vt4),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: vt3,
                    rhs: vt2,
                    is_inplace: false,
                },
            ),
        ],
        term: Terminator::Return(vt4),
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: vec![],
        exc_depth: 0,
    });
    verify_mir(&f_straight).unwrap();
    let code_straight = lower_mir_to_fncode(&f_straight);
    assert_eq!(validate_bytecode_invariants(&code_straight), Ok(()));
    assert!(
        !code_straight
            .insns
            .iter()
            .any(|i| matches!(i, Insn::LoadConst(..))),
        "multi-use BinOp-RHS-only const must emit ZERO LoadConsts: {:?}",
        code_straight.insns
    );
    assert_eq!(
        code_straight
            .insns
            .iter()
            .filter(|i| matches!(i, Insn::BinOpConst(..)))
            .count(),
        3,
        "all 3 BinOp RHS uses should lower to BinOpConst: {:?}",
        code_straight.insns
    );

    // 2. Cross-block & loop uses: single dominating `MirOp::Const(100000)` in b0
    //    used as BinOp RHS in branch arms b1/b2 and inside a loop block b3.
    let mut f_cfg = MirFn::empty_for_test("multi_cfg", 2);
    let vc_flag = f_cfg.fresh_val();
    let vx0 = f_cfg.fresh_val();
    let vc_dom = f_cfg.fresh_val();
    let vb1_res = f_cfg.fresh_val();
    let vb2_res = f_cfg.fresh_val();
    let v_acc = f_cfg.fresh_val();
    let v_next = f_cfg.fresh_val();
    let v_cmp = f_cfg.fresh_val();
    let v_limit = f_cfg.fresh_val();
    f_cfg.blocks.push(MirBlock {
        id: BlockId(0),
        params: vec![],
        instrs: vec![
            inst(Some(vc_flag), MirOp::LoadLocal(0)),
            inst(Some(vx0), MirOp::LoadLocal(1)),
            inst(Some(vc_dom), MirOp::Const(Value::int(100_000))),
            inst(Some(v_limit), MirOp::Const(Value::int(1_000_000))),
        ],
        term: Terminator::Branch {
            cond: vc_flag,
            then_bb: BlockId(1),
            then_args: vec![],
            else_bb: BlockId(2),
            else_args: vec![],
        },
        term_lineno: 1,
        term_col_span: (0, 0, 0, 0),
        preds: vec![],
        exc_depth: 0,
    });
    f_cfg.blocks.push(MirBlock {
        id: BlockId(1),
        params: vec![],
        instrs: vec![inst(
            Some(vb1_res),
            MirOp::BinOp {
                op: BinaryOp::Add,
                lhs: vx0,
                rhs: vc_dom,
                is_inplace: false,
            },
        )],
        term: Terminator::Jump {
            target: BlockId(3),
            args: vec![vb1_res],
        },
        term_lineno: 2,
        term_col_span: (0, 0, 0, 0),
        preds: vec![],
        exc_depth: 0,
    });
    f_cfg.blocks.push(MirBlock {
        id: BlockId(2),
        params: vec![],
        instrs: vec![inst(
            Some(vb2_res),
            MirOp::BinOp {
                op: BinaryOp::Sub,
                lhs: vx0,
                rhs: vc_dom,
                is_inplace: false,
            },
        )],
        term: Terminator::Jump {
            target: BlockId(3),
            args: vec![vb2_res],
        },
        term_lineno: 3,
        term_col_span: (0, 0, 0, 0),
        preds: vec![],
        exc_depth: 0,
    });
    f_cfg.blocks.push(MirBlock {
        id: BlockId(3),
        params: vec![v_acc],
        instrs: vec![
            inst(
                Some(v_next),
                MirOp::BinOp {
                    op: BinaryOp::Add,
                    lhs: v_acc,
                    rhs: vc_dom,
                    is_inplace: false,
                },
            ),
            inst(
                Some(v_cmp),
                MirOp::BinOp {
                    op: BinaryOp::Lt,
                    lhs: v_next,
                    rhs: v_limit,
                    is_inplace: false,
                },
            ),
        ],
        term: Terminator::Branch {
            cond: v_cmp,
            then_bb: BlockId(3),
            then_args: vec![v_next],
            else_bb: BlockId(4),
            else_args: vec![],
        },
        term_lineno: 4,
        term_col_span: (0, 0, 0, 0),
        preds: vec![],
        exc_depth: 0,
    });
    f_cfg.blocks.push(MirBlock {
        id: BlockId(4),
        params: vec![],
        instrs: vec![],
        term: Terminator::Return(v_next),
        term_lineno: 5,
        term_col_span: (0, 0, 0, 0),
        preds: vec![],
        exc_depth: 0,
    });
    f_cfg.rebuild_preds();
    verify_mir(&f_cfg).unwrap();
    let code_cfg = lower_mir_to_fncode(&f_cfg);
    assert_eq!(validate_bytecode_invariants(&code_cfg), Ok(()));
    assert!(
        !code_cfg
            .insns
            .iter()
            .any(|i| matches!(i, Insn::LoadConst(..))),
        "cross-block/loop multi-use BinOp-RHS-only consts must emit ZERO LoadConsts: {:?}",
        code_cfg.insns
    );
}

#[test]
fn multi_use_const_not_elided_when_non_rhs_use_exists_4186() {
    use crate::bytecode::Insn;
    use crate::bytecode::validate::validate_bytecode_invariants;

    // Helper: build a MirFn where `vc = Const(100_000)` has 1 BinOp RHS use plus
    // one disqualifying non-RHS use, and assert `LoadConst` IS emitted.
    let assert_emits_load_const = |label: &str, f: MirFn| {
        verify_mir(&f).unwrap_or_else(|e| panic!("{label}: verify_mir failed: {e}"));
        let code = lower_mir_to_fncode(&f);
        assert_eq!(
            validate_bytecode_invariants(&code),
            Ok(()),
            "{label}: bytecode invariants failed"
        );
        assert!(
            code.insns.iter().any(|i| matches!(i, Insn::LoadConst(..))),
            "{label}: const with non-RHS use MUST NOT be elided: {:?}",
            code.insns
        );
    };

    // Case A: used once as BinOp RHS (`x + c`) and once as BinOp LHS (`c - x`).
    {
        let mut f = MirFn::empty_for_test("const_lhs", 1);
        let vx = f.fresh_val();
        let vc = f.fresh_val();
        let v1 = f.fresh_val();
        let v2 = f.fresh_val();
        let v3 = f.fresh_val();
        f.blocks.push(MirBlock {
            id: BlockId(0),
            params: vec![],
            instrs: vec![
                inst(Some(vx), MirOp::LoadLocal(0)),
                inst(Some(vc), MirOp::Const(Value::int(100_000))),
                inst(
                    Some(v1),
                    MirOp::BinOp {
                        op: BinaryOp::Add,
                        lhs: vx,
                        rhs: vc,
                        is_inplace: false,
                    },
                ),
                inst(
                    Some(v2),
                    MirOp::BinOp {
                        op: BinaryOp::Sub,
                        lhs: vc,
                        rhs: vx,
                        is_inplace: false,
                    },
                ),
                inst(
                    Some(v3),
                    MirOp::BinOp {
                        op: BinaryOp::Add,
                        lhs: v1,
                        rhs: v2,
                        is_inplace: false,
                    },
                ),
            ],
            term: Terminator::Return(v3),
            term_lineno: 1,
            term_col_span: (0, 0, 0, 0),
            preds: vec![],
            exc_depth: 0,
        });
        assert_emits_load_const("binop_lhs", f);
    }

    // Case B: used once as BinOp RHS (`x + c`) and once as self-operand (`c + c`).
    {
        let mut f = MirFn::empty_for_test("const_self", 1);
        let vx = f.fresh_val();
        let vc = f.fresh_val();
        let v1 = f.fresh_val();
        let v2 = f.fresh_val();
        let v3 = f.fresh_val();
        f.blocks.push(MirBlock {
            id: BlockId(0),
            params: vec![],
            instrs: vec![
                inst(Some(vx), MirOp::LoadLocal(0)),
                inst(Some(vc), MirOp::Const(Value::int(100_000))),
                inst(
                    Some(v1),
                    MirOp::BinOp {
                        op: BinaryOp::Add,
                        lhs: vx,
                        rhs: vc,
                        is_inplace: false,
                    },
                ),
                inst(
                    Some(v2),
                    MirOp::BinOp {
                        op: BinaryOp::Add,
                        lhs: vc,
                        rhs: vc,
                        is_inplace: false,
                    },
                ),
                inst(
                    Some(v3),
                    MirOp::BinOp {
                        op: BinaryOp::Add,
                        lhs: v1,
                        rhs: v2,
                        is_inplace: false,
                    },
                ),
            ],
            term: Terminator::Return(v3),
            term_lineno: 1,
            term_col_span: (0, 0, 0, 0),
            preds: vec![],
            exc_depth: 0,
        });
        assert_emits_load_const("binop_self", f);
    }

    // Case C: used once as BinOp RHS (`x + c`) and once as Call arg (`fn_(c)`).
    {
        let mut f = MirFn::empty_for_test("const_call_arg", 2);
        let vfn = f.fresh_val();
        let vx = f.fresh_val();
        let vc = f.fresh_val();
        let v1 = f.fresh_val();
        let v2 = f.fresh_val();
        let v3 = f.fresh_val();
        f.blocks.push(MirBlock {
            id: BlockId(0),
            params: vec![],
            instrs: vec![
                inst(Some(vfn), MirOp::LoadLocal(0)),
                inst(Some(vx), MirOp::LoadLocal(1)),
                inst(Some(vc), MirOp::Const(Value::int(100_000))),
                inst(
                    Some(v1),
                    MirOp::BinOp {
                        op: BinaryOp::Add,
                        lhs: vx,
                        rhs: vc,
                        is_inplace: false,
                    },
                ),
                inst(
                    Some(v2),
                    MirOp::Call {
                        callee: vfn,
                        args: vec![vc],
                        is_memo: false,
                        special_method: None,
                    },
                ),
                inst(
                    Some(v3),
                    MirOp::BinOp {
                        op: BinaryOp::Add,
                        lhs: v1,
                        rhs: v2,
                        is_inplace: false,
                    },
                ),
            ],
            term: Terminator::Return(v3),
            term_lineno: 1,
            term_col_span: (0, 0, 0, 0),
            preds: vec![],
            exc_depth: 0,
        });
        assert_emits_load_const("call_arg", f);
    }

    // Case D: used once as BinOp RHS (`x + c`) and once as `Terminator::Return(c)`.
    {
        let mut f = MirFn::empty_for_test("const_return", 1);
        let vx = f.fresh_val();
        let vc = f.fresh_val();
        let v1 = f.fresh_val();
        f.blocks.push(MirBlock {
            id: BlockId(0),
            params: vec![],
            instrs: vec![
                inst(Some(vx), MirOp::LoadLocal(0)),
                inst(Some(vc), MirOp::Const(Value::int(100_000))),
                inst(
                    Some(v1),
                    MirOp::BinOp {
                        op: BinaryOp::Add,
                        lhs: vx,
                        rhs: vc,
                        is_inplace: false,
                    },
                ),
                inst(None, MirOp::StoreLocal { reg: 0, val: v1 }),
            ],
            term: Terminator::Return(vc),
            term_lineno: 1,
            term_col_span: (0, 0, 0, 0),
            preds: vec![],
            exc_depth: 0,
        });
        assert_emits_load_const("return_val", f);
    }

    // Case E: used once as BinOp RHS (`x + c`) and once as a block-param edge arg.
    {
        let mut f = MirFn::empty_for_test("const_phi_arg", 2);
        let vflag = f.fresh_val();
        let vx = f.fresh_val();
        let vc = f.fresh_val();
        let v1 = f.fresh_val();
        let vp = f.fresh_val();
        f.blocks.push(MirBlock {
            id: BlockId(0),
            params: vec![],
            instrs: vec![
                inst(Some(vflag), MirOp::LoadLocal(0)),
                inst(Some(vx), MirOp::LoadLocal(1)),
                inst(Some(vc), MirOp::Const(Value::int(100_000))),
                inst(
                    Some(v1),
                    MirOp::BinOp {
                        op: BinaryOp::Add,
                        lhs: vx,
                        rhs: vc,
                        is_inplace: false,
                    },
                ),
            ],
            term: Terminator::Branch {
                cond: vflag,
                then_bb: BlockId(1),
                then_args: vec![vc],
                else_bb: BlockId(1),
                else_args: vec![v1],
            },
            term_lineno: 1,
            term_col_span: (0, 0, 0, 0),
            preds: vec![],
            exc_depth: 0,
        });
        f.blocks.push(MirBlock {
            id: BlockId(1),
            params: vec![vp],
            instrs: vec![],
            term: Terminator::Return(vp),
            term_lineno: 2,
            term_col_span: (0, 0, 0, 0),
            preds: vec![],
            exc_depth: 0,
        });
        f.rebuild_preds();
        assert_emits_load_const("phi_edge_arg", f);
    }
}

#[test]
fn call_base_forwarding_to_return_and_branch_4186() {
    use crate::bytecode::Insn;
    use crate::bytecode::validate::validate_bytecode_invariants;

    // 1. `def f(fn_, x): return fn_(x)`: ZERO Move after Call; Return reads `base` directly.
    let ret_code = lowered_fn("def f(fn_, x):\n    return fn_(x)\n");
    assert_eq!(validate_bytecode_invariants(&ret_code), Ok(()));
    let ret_call = ret_code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 1)))
        .expect("expected Call(_, 1)");
    let Insn::Call(ret_base, 1) = ret_code.insns[ret_call] else {
        unreachable!()
    };
    assert_eq!(
        total_moves(&ret_code.insns[ret_call + 1..]),
        0,
        "def f(fn_, x): return fn_(x) should emit ZERO Moves after Call: {:?}",
        ret_code.insns
    );
    assert!(
        matches!(ret_code.insns.get(ret_call + 1), Some(Insn::Return(r)) if *r == ret_base),
        "Return must read call base directly: {:?}",
        ret_code.insns
    );

    // 2. `def f(fn_, x): return 1 if fn_(x) else 2`: ZERO Move after Call; Branch reads `base` directly.
    let br_code = lowered_fn("def f(fn_, x):\n    return 1 if fn_(x) else 2\n");
    assert_eq!(validate_bytecode_invariants(&br_code), Ok(()));
    let br_call = br_code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 1)))
        .expect("expected Call(_, 1)");
    let Insn::Call(br_base, 1) = br_code.insns[br_call] else {
        unreachable!()
    };
    assert!(
        matches!(
            br_code.insns.get(br_call + 1),
            Some(Insn::JumpIfFalse(r, _) | Insn::JumpIfTrue(r, _)) if *r == br_base
        ),
        "Branch must immediately read call base directly with zero intervening Move: {:?}",
        br_code.insns
    );

    // 3. `def f(fn_, x): return fn_(x) + 1`: skips no-op elided const between Call and BinOp.
    let add_code = lowered_fn("def f(fn_, x):\n    return fn_(x) + 1\n");
    assert_eq!(validate_bytecode_invariants(&add_code), Ok(()));
    let add_call = add_code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 1)))
        .expect("expected Call(_, 1)");
    let Insn::Call(add_base, 1) = add_code.insns[add_call] else {
        unreachable!()
    };
    assert!(
        matches!(
            add_code.insns.get(add_call + 1),
            Some(Insn::BinOpConst(_, lhs, BinaryOp::Add, _, false)) if *lhs == add_base
        ),
        "BinOpConst after Call must read call base directly across elided const: {:?}",
        add_code.insns
    );

    // 4. Multi-use guard: `v = fn_(x); return v if v else 0` must NOT drop `v`
    //    (cannot forward without copying because `use_count > 1`).
    let multi_code = lowered_fn("def f(fn_, x):\n    v = fn_(x)\n    return v if v else 0\n");
    assert_eq!(validate_bytecode_invariants(&multi_code), Ok(()));
    let multi_call = multi_code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 1)))
        .expect("expected Call(_, 1)");
    let Insn::Call(multi_base, 1) = multi_code.insns[multi_call] else {
        unreachable!()
    };
    assert!(
        matches!(multi_code.insns.get(multi_call + 1), Some(Insn::Move(d, s)) if *s == multi_base && *d < multi_base),
        "multi-use call result must copy out of scratch base before Branch: {:?}",
        multi_code.insns
    );

    // 5. `PopExcept` barrier guard: `try: return fn_(x)` must NOT forward across `PopExcept`.
    let try_code = lowered_fn(
        "def f(fn_, x):\n    try:\n        return fn_(x)\n    except Exception:\n        return 0\n",
    );
    assert_eq!(validate_bytecode_invariants(&try_code), Ok(()));
    let try_call = try_code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 1)))
        .expect("expected Call(_, 1)");
    let Insn::Call(try_base, 1) = try_code.insns[try_call] else {
        unreachable!()
    };
    assert!(
        matches!(try_code.insns.get(try_call + 1), Some(Insn::Move(_, s)) if *s == try_base)
            && matches!(try_code.insns.get(try_call + 2), Some(Insn::PopExcept)),
        "try/return must preserve Move before PopExcept: {:?}",
        try_code.insns
    );
}

#[test]
fn mir_str_method_const_fold_assert_tuple_and_4kib_cap_4198() {
    use crate::bytecode::Insn;
    use crate::bytecode::validate::validate_bytecode_invariants;

    // 1. `assert "Hi".casefold() == "hi"` folds completely inside SSA MIR
    //    (SCCP -> ConstFold -> ConstBranchElim -> DCE), leaving just
    //    `LoadConst(1); Return`.
    let assert_code = lowered_fn("def f():\n    assert 'Hi'.casefold() == 'hi'\n    return 1\n");
    assert_eq!(validate_bytecode_invariants(&assert_code), Ok(()));
    assert!(
        !assert_code.insns.iter().any(|i| matches!(
            i,
            Insn::CallMethod { .. }
                | Insn::RaiseAssert(_)
                | Insn::JumpIfFalse(..)
                | Insn::JumpIfTrue(..)
                | Insn::BinOp(..)
                | Insn::BinOpConst(..)
        )),
        "constant str-method assert must fold completely in MIR: {:?}",
        assert_code.insns
    );
    assert_eq!(
        assert_code.insns.len(),
        2,
        "expected [LoadConst(1), Return] directly from MIR: {:?}",
        assert_code.insns
    );

    // 2. `("a".upper(), "b".upper())` folds directly to a constant tuple
    //    `('A', 'B')` in MIR with zero CallMethod or BuildTuple left.
    let tuple_code = lowered_fn("def f():\n    return ('a'.upper(), 'b'.upper())\n");
    assert_eq!(validate_bytecode_invariants(&tuple_code), Ok(()));
    assert!(
        !tuple_code
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallMethod { .. } | Insn::BuildTuple(..))),
        "constant str-method tuple must fold directly in MIR: {:?}",
        tuple_code.insns
    );
    let has_ab_tuple = tuple_code.consts.iter().any(|v| {
        v.as_tuple().is_some_and(|elems| {
            elems.len() == 2 && elems[0].as_str() == Some("A") && elems[1].as_str() == Some("B")
        })
    });
    assert!(
        has_ab_tuple,
        "const pool should contain folded ('A', 'B'): {:?}",
        tuple_code.consts
    );

    // 3. Chained pure str methods (`"  Hi  ".strip().casefold()`) and
    //    immutable tuple return (`"a:b".partition(":")`) fold in MIR.
    let chain_code =
        lowered_fn("def f():\n    return ('  Hi  '.strip().casefold(), 'a:b'.partition(':'))\n");
    assert_eq!(validate_bytecode_invariants(&chain_code), Ok(()));
    assert!(
        !chain_code
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallMethod { .. } | Insn::BuildTuple(..))),
        "chained str methods + partition tuple should fold completely in MIR: {:?}",
        chain_code.insns
    );

    // 4. 4 KiB output cap (S9): `if cond: return "a".zfill(10**9)` must NOT
    //    fold at compile time, while exact 4096-byte zfill DOES fold.
    let huge_code =
        lowered_fn("def f(cond):\n    if cond:\n        return 'a'.zfill(10**9)\n    return ''\n");
    assert_eq!(validate_bytecode_invariants(&huge_code), Ok(()));
    assert!(
        huge_code
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallMethod { .. })),
        "huge zfill(10**9) must stay CallMethod in MIR: {:?}",
        huge_code.insns
    );
    assert!(
        huge_code
            .consts
            .iter()
            .all(|v| v.as_str().is_none_or(|s| s.len() <= 4096)),
        "huge zfill must not materialize >4096-byte const in MIR"
    );

    let ok_cap_code = lowered_fn("def f():\n    return 'a'.zfill(4096)\n");
    assert_eq!(validate_bytecode_invariants(&ok_cap_code), Ok(()));
    assert!(
        !ok_cap_code
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallMethod { .. })),
        "exact 4096-byte zfill should fold in MIR: {:?}",
        ok_cap_code.insns
    );

    // 5. Raising calls and non-str receivers must NEVER fold in MIR.
    for bad_src in [
        "def f():\n    return 'a'.upper(1)\n",
        "def f():\n    return 'a'.zfill('bad')\n",
        "def f():\n    return (123).upper()\n",
    ] {
        let bad_code = lowered_fn(bad_src);
        assert_eq!(validate_bytecode_invariants(&bad_code), Ok(()));
        assert!(
            bad_code
                .insns
                .iter()
                .any(|i| matches!(i, Insn::CallMethod { .. })),
            "raising/non-str call `{bad_src}` must remain CallMethod: {:?}",
            bad_code.insns
        );
    }

    // 6. Named-local receiver (`s = 'text'; s.upper()`) must NOT fold so
    //    `sys.monitoring` `CALL`/`C_RETURN` events match CPython 3.12.3.
    let local_recv_code = lowered_fn("def f():\n    s = 'text'\n    s.upper()\n    return 'ok'\n");
    assert_eq!(validate_bytecode_invariants(&local_recv_code), Ok(()));
    assert!(
        local_recv_code
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallMethod { .. })),
        "str method on named local must remain CallMethod for sys.monitoring parity: {:?}",
        local_recv_code.insns
    );

    // 7. Standalone `mir_const_fold` (without `mir_sccp`) folds pure str
    //    methods directly; after `mir_copy_prop` strips window-prep copies, a
    //    second `mir_const_fold` folds `BuildTuple` into `('A', 'B')`.
    let mut mir = lower_source_fn("def f():\n    return ('a'.upper(), 'b'.upper())\n", "f");
    mir_const_fold(&mut mir);
    assert_eq!(verify_mir(&mir), Ok(()));
    assert!(
        !mir.blocks
            .iter()
            .any(|b| b.instrs.iter().any(|inst| matches!(
                inst.op,
                MirOp::SideEffectInsn {
                    insn: Insn::CallMethod { .. },
                    ..
                }
            ))),
        "standalone mir_const_fold should fold str CallMethod:\n{}",
        format_mir_fn(&mir)
    );
    mir_copy_prop(&mut mir);
    mir_const_fold(&mut mir);
    assert_eq!(verify_mir(&mir), Ok(()));
    let has_const_ab = mir.blocks.iter().any(|b| {
        b.instrs.iter().any(|inst| match &inst.op {
            MirOp::Const(v) => v.as_tuple().is_some_and(|elems| {
                elems.len() == 2 && elems[0].as_str() == Some("A") && elems[1].as_str() == Some("B")
            }),
            _ => false,
        })
    });
    assert!(
        has_const_ab,
        "standalone mir_const_fold should fold ('a'.upper(), 'b'.upper()):\n{}",
        format_mir_fn(&mir)
    );
}

#[test]
fn mir_folds_ellipsis_and_post_dce_const_tuples_4198() {
    use crate::bytecode::Insn;
    use crate::bytecode::validate::validate_bytecode_invariants;

    // 1. `(...,)` folds in MIR now that `ValueKind::Ellipsis` is a pure const.
    let ell_code = lowered_fn("def f():\n    return (...,)\n");
    assert_eq!(validate_bytecode_invariants(&ell_code), Ok(()));
    assert!(
        !ell_code
            .insns
            .iter()
            .any(|i| matches!(i, Insn::BuildTuple(..))),
        "(...,) should fold directly in MIR: {:?}",
        ell_code.insns
    );

    // 2. Post-DCE constant tuple folding: when a following `for` comprehension
    //    initially attaches a dead block-parameter phi to a tuple element temp,
    //    DCE removes the dead phi and post-DCE ConstFold folds `('list',
    //    'list-subclass')` directly in MIR so `in` lowers to `BinOpConst`.
    let rhs_code = lowered_fn(
        "\
def f(kind, k):
    if kind in ('list', 'list-subclass'):
        return [100 + i for i in range(k)]
    return []
",
    );
    assert_eq!(validate_bytecode_invariants(&rhs_code), Ok(()));
    assert!(
        !rhs_code
            .insns
            .iter()
            .any(|i| matches!(i, Insn::BuildTuple(..))),
        "post-DCE MIR should fold ('list', 'list-subclass') into a constant tuple: {:?}",
        rhs_code.insns
    );
    assert!(
        rhs_code.insns.iter().any(|i| matches!(
            i,
            Insn::BinOpConst(_, _, crate::ast::BinaryOp::In, _, false)
        )),
        "folded tuple should allow MIR lowering to emit BinOpConst(In): {:?}",
        rhs_code.insns
    );
}

#[test]
fn mir_v17_d2_module_scope_active_locals_scale_and_control_flow() {
    use crate::bytecode::validate::validate_bytecode_invariants;

    // 1. Straight-line 2,000 distinct module-level bindings (`straight_line_2000`):
    //    must lower cleanly in O(N) time, verify in MIR, and pass bytecode invariants.
    let mut src_2000 = String::with_capacity(2000 * 16);
    for i in 0..2000 {
        src_2000.push_str(&format!("v_{i} = {i}\n"));
    }
    src_2000.push_str("res = v_0 + v_999 + v_1999\nassert res == 2998\n");

    let (stmts_2000, linenos_2000) =
        Interpreter::parse_source_to_stmts_with_linenos(&src_2000).expect("parse 2000");
    let mut mir_2000 =
        lower_ast_to_mir(&stmts_2000, &linenos_2000, "<straight_2000>").expect("lower 2000");
    verify_mir(&mir_2000).expect("verify_mir 2000 pre");
    run_mir_passes(&mut mir_2000);
    verify_mir(&mir_2000).expect("verify_mir 2000 post");
    let code_2000 = lower_mir_to_fncode(&mir_2000);
    assert_eq!(validate_bytecode_invariants(&code_2000), Ok(()));

    let mut interp = Interpreter::default();
    interp.exec_program(&stmts_2000, false).expect("exec 2000");

    // 2. Module-level branching, nested loops, try/except, and SyncModuleGlobal
    //    functions must preserve exact runtime semantics after O(N) invalidation.
    let complex = "\
g = 1
h = 2
def bump(k):
    global g, h
    if k % 2 == 0:
        g += k
    else:
        h += k
    return g + h

acc = 0
for i in range(6):
    for j in range(3):
        try:
            if j == 1:
                raise ValueError('skip')
            acc += bump(i + j)
        except ValueError:
            acc += g
assert (g, h, acc) == (19, 26, 283)
";
    let (stmts_c, linenos_c) =
        Interpreter::parse_source_to_stmts_with_linenos(complex).expect("parse complex");
    let mut mir_complex =
        lower_ast_to_mir(&stmts_c, &linenos_c, "<complex>").expect("lower complex");
    verify_mir(&mir_complex).expect("verify_mir complex pre");
    run_mir_passes(&mut mir_complex);
    verify_mir(&mir_complex).expect("verify_mir complex post");
    let code_complex = lower_mir_to_fncode(&mir_complex);
    assert_eq!(validate_bytecode_invariants(&code_complex), Ok(()));

    let mut interp2 = Interpreter::default();
    interp2.exec_program(&stmts_c, false).expect("exec complex");
}
