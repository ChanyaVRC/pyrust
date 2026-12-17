use super::*;

#[test]
fn binop_const_fusion_skips_ternary_rhs_merge() {
    // Ternary-as-right-operand shape (issue #2565): `a + (10 if a else 20)`.
    // The rhs is a conditional merge of two constants, so the Add must stay a
    // dynamic `BinOp` rather than folding to one arm's `BinOpConst`.
    let code = optimize(compile_fn("def f(a):\n    return a + (10 if a else 20)\n"));
    let insns = &code.fn_protos[0].code.insns;
    assert!(
        insns
            .iter()
            .any(|i| matches!(i, Insn::BinOp(_, _, BinaryOp::Add, _))),
        "ternary rhs merge must remain dynamic BinOp, got: {insns:?}"
    );
    assert!(
        !insns
            .iter()
            .any(|i| matches!(i, Insn::BinOpConst(_, _, BinaryOp::Add, _, _))),
        "must not fuse one ternary arm's constant into Add: {insns:?}"
    );
}

#[test]
fn binop_const_fusion_fires_for_loop_body_constants_and_bound() {
    // Issue #2889: `while i < N: if i % 2 == 0: ...` — MIR lowering emits
    // `BinOpConst` / `CmpJump*Const` directly for both the loop bound and body
    // operand constants so loop inversion / int-loop versioning see the loop.
    let code = optimize(compile_fn(
        "def f(n):\n    i = 0\n    s = 0\n    while i < 100:\n        if i % 2 == 0:\n            s += i * 2 - 1\n        i += 1\n    return s\n",
    ));
    let insns = &code.fn_protos[0].code.insns;
    assert!(
        insns.iter().any(|i| matches!(
            i,
            Insn::BinOpConst(_, _, BinaryOp::Mod, _, false)
                | Insn::CmpJumpIfFalseConst(..)
                | Insn::CmpJumpIfTrueConst(..)
        )),
        "expected constant-RHS binops / comparisons in loop to lower via MIR: {insns:?}"
    );
}

#[test]
fn binop_const_fusion_preserves_multi_use_and_local_constants() {
    // Multi-use constant `c = 5; return (n * c) - c`: MIR `elided_const`
    // handles multi-use RHS constants cleanly without losing the constant.
    let code = optimize(compile_fn("def f(n):\n    c = 5\n    return (n * c) - c\n"));
    let insns = &code.fn_protos[0].code.insns;
    assert!(
        insns
            .iter()
            .any(|i| matches!(i, Insn::BinOpConst(_, _, BinaryOp::Mul, _, false)))
            && insns
                .iter()
                .any(|i| matches!(i, Insn::BinOpConst(_, _, BinaryOp::Sub, _, false))),
        "expected MIR multi-use elided_const to emit BinOpConst for both uses: {insns:?}"
    );
}

#[test]
fn binop_const_fusion_on_compiled_code() {
    // Use a function argument so the lhs is not a compile-time constant.
    // MIR lowering emits `BinOpConst(dst, n, Add, 5)` directly.
    let code = compile_fn("def f(n):\n    return n + 5\n");
    let optimized = optimize(code);
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(
        has_binopconst,
        "optimizer should lower n + 5 to BinOpConst via MIR"
    );
}

#[test]
fn binop_const_fusion_preserves_const_lhs_operand_order() {
    // `5 + x` and `5 - x` have the constant on the LHS. Swapping operands
    // would break reflected dunder dispatch (`__radd__` / `__rsub__`), so both
    // must keep `BinOp` rather than flipping into `BinOpConst`.
    for src in [
        "def f(x):\n    return 5 + x\n",
        "def f(x):\n    return 5 - x\n",
    ] {
        let optimized = optimize(compile_fn(src));
        let insns = &optimized.fn_protos[0].code.insns;
        assert!(
            !insns.iter().any(|i| matches!(i, Insn::BinOpConst(..))),
            "const-LHS binop must not swap into BinOpConst for `{src}`: {insns:?}"
        );
        assert!(
            insns.iter().any(|i| matches!(i, Insn::BinOp(..))),
            "const-LHS binop must remain BinOp for `{src}`: {insns:?}"
        );
    }
}

// ── Unary constant folding (end-to-end via MIR + optimizer pipeline) ──────

#[test]
fn unary_fold_folds_negated_literals_before_and_inside_a_loop() {
    use crate::ast::UnaryOp;
    use crate::value::ValueKind;

    let code = compile_fn(
        r#"def f(n):
    before_int = -5
    before_float = -2.5
    inside_int = 0
    inside_float = 0.0
    while n:
        inside_int = -7
        inside_float = -0.5
        n = n - 1
    return before_int, before_float, inside_int, inside_float
"#,
    );

    let raw = &code.fn_protos[0].code.insns;
    assert!(
        raw.windows(2).any(|pair| matches!(
            pair,
            [Insn::LoadConst(reg, _), Insn::UnaryOp(dst, UnaryOp::Neg, src)]
                if reg == dst && dst == src
        )),
        "the compiler must expose the self-destination literal shape: {raw:?}"
    );

    let optimized = optimize(code);
    let function = &optimized.fn_protos[0].code;
    assert!(
        !function
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::UnaryOp(_, UnaryOp::Neg, _))),
        "literal negations must fold even when a later back edge exists: {:?}",
        function.insns
    );
    for expected in [-5, -7] {
        assert!(
            function
                .consts
                .iter()
                .any(|value| matches!(value.kind(), ValueKind::Int(value) if value == expected)),
            "folded int {expected} must remain in the constant pool: {:?}",
            function.consts
        );
    }
    for expected in [-2.5, -0.5] {
        assert!(
            function
                .consts
                .iter()
                .any(|value| matches!(value.kind(), ValueKind::Float(value) if value == expected)),
            "folded float {expected} must remain in the constant pool: {:?}",
            function.consts
        );
    }
}

#[test]
fn unary_fold_on_compiled_literal() {
    // -5 is a literal unary-neg in the source; the optimizer pipeline folds it
    // into a constant in the pool.
    let code = compile_fn("x = -5\nprint(x)\n");
    let optimized = optimize(code);
    let has_neg5 = optimized
        .consts
        .iter()
        .any(|v| matches!(v.kind(), crate::value::ValueKind::Int(-5)));
    assert!(has_neg5, "constant -5 should appear after unary fold");
}

// ── Dynamic operator semantics (issue #438) ───────────────────────────────
//
// Constant folding must NOT rewrite
// `x + 0` / `x * 1` / `x * 0` / `x ** 0` / `x ** 1` when `x` is a function
// parameter of unknown type, because a user class may override `__add__`
// etc. Any such rewrite would skip dunder dispatch.

#[test]
fn dynamic_add_zero_keeps_protocol_dispatch() {
    // x + 0 inside a function must NOT be rewritten to Move(dst, x),
    // because `x` may be a user instance with a `__add__` override.
    let code = compile_fn("def f(x):\n    return x + 0\n");
    let optimized = optimize(code);
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(
        has_binopconst,
        "x+0 must keep BinOpConst so __add__ dispatch runs at runtime"
    );
}

#[test]
fn dynamic_mul_zero_keeps_protocol_dispatch() {
    // x * 0 must NOT collapse to LoadConst(0) — user `__mul__` may run.
    let code = compile_fn("def f(x):\n    return x * 0\n");
    let optimized = optimize(code);
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(
        has_binopconst,
        "x*0 must keep BinOpConst so __mul__ dispatch runs at runtime"
    );
}

#[test]
fn dynamic_pow_zero_keeps_protocol_dispatch() {
    // x ** 0 must NOT collapse to LoadConst(1) — user `__pow__` may run.
    let code = compile_fn("def f(x):\n    return x ** 0\n");
    let optimized = optimize(code);
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(
        has_binopconst,
        "x**0 must keep BinOpConst so __pow__ dispatch runs at runtime"
    );
}

#[test]
fn constant_add_zero_folds_via_const_fold() {
    // `5 + 0` should still fold to `5` — handled by `pass_const_fold`,
    // not the removed algebraic-simplify pass.
    let code = compile_fn("def f():\n    return 5 + 0\n");
    let optimized = optimize(code);
    // No BinOpConst should remain: const_fold turned it into LoadConst(_, 5).
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(
        !has_binopconst,
        "5+0 must still be constant-folded by pass_const_fold"
    );
}

// ── Constant-fold coverage and conservative dynamic cases ────────────────

#[test]
fn const_fold_known_int_add_zero() {
    // The preceding forward constant pass already knows `x == 5`, so it can
    // fold the operation without a separate algebraic identity pass.
    let code = compile_fn("def f():\n    x = 5\n    return x + 0\n");
    let optimized = optimize(code);
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(
        !has_binopconst,
        "x+0 with x known Int (LoadConst 5) should be simplified"
    );
}

#[test]
fn dynamic_loop_target_add_zero_remains_observable() {
    // The name `range` is resolved at runtime and may produce arbitrary
    // objects. A ForIter destination therefore cannot seed an integer type
    // fact, and `i + 0` must retain its Python addition dispatch.
    let code = compile_fn(
        "def f():\n    t = 0\n    for i in range(100):\n        t = i + 0\n    return t\n",
    );
    let optimized = optimize(code);
    let inner = &optimized.fn_protos[0].code;
    let runtime_add_zero = inner.insns.iter().any(|insn| {
        matches!(insn, Insn::BinOp(_, _, crate::ast::BinaryOp::Add, _))
            || matches!(insn, Insn::BinOpConst(_, _, crate::ast::BinaryOp::Add, c_idx, ..)
                if matches!(inner.consts[*c_idx as usize].kind(),
                            crate::value::ValueKind::Int(0)))
            || matches!(insn, Insn::BinOpImm(_, _, crate::ast::BinaryOp::Add, 0, ..))
    });
    assert!(
        runtime_add_zero,
        "ForIter targets are dynamic; i + 0 must remain an observable operation"
    );
}

#[test]
fn const_fold_known_int_mul_one() {
    let code = compile_fn("def f():\n    x = 7\n    return x * 1\n");
    let optimized = optimize(code);
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(!has_binopconst, "x*1 with x known Int should be simplified");
}

#[test]
fn const_fold_known_int_mul_zero() {
    // `x = 7; return x * 0` — `x` is Int, so `x * 0` becomes LoadConst(0)
    // (no BinOpConst left after the pass).
    let code = compile_fn("def f():\n    x = 7\n    return x * 0\n");
    let optimized = optimize(code);
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(
        !has_binopconst,
        "x*0 with x known Int should fold to LoadConst(0)"
    );
}

#[test]
fn unknown_lhs_still_keeps_binopconst() {
    // Param `x` of unknown type — pass MUST NOT fire (regression pin).
    // This is the original #438 test, restated to make sure the gating
    // works for the bug case.
    let code = compile_fn("def f(x):\n    return x + 0\n");
    let optimized = optimize(code);
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(
        has_binopconst,
        "x+0 with unknown-type x MUST keep BinOpConst (#438)"
    );
}

#[test]
fn float_lhs_keeps_runtime_binop() {
    // `x = 1.5; return x + 0` — x is Float, pass MUST NOT fire because
    // `float * 0` returns `0.0` (not int 0) and `float + 0` preserves
    // NaN/inf semantics.
    let code = compile_fn("def f():\n    x = 1.5\n    return x + 0\n");
    let optimized = optimize(code);
    let has_binopconst = optimized.fn_protos[0]
        .code
        .insns
        .iter()
        .any(|i| matches!(i, Insn::BinOpConst(..)));
    assert!(
        has_binopconst,
        "x+0 with Float x MUST keep BinOpConst (gating works for non-Int)"
    );
}

// ── Constant folding (end-to-end via MIR + optimizer pipeline) ────────────

#[test]
fn const_fold_on_compiled_chain() {
    // Function locals are not published through SyncModuleGlobal, so a pure
    // x = 5; y = x * 2 chain should still fold to 10. Module-level bindings
    // intentionally cross the namespace-storage barrier after each store.
    let code = compile_fn("def folded():\n    x = 5\n    y = x * 2\n    return y\n");
    let optimized = optimize(code);
    let has_10 = optimized.fn_protos[0]
        .code
        .consts
        .iter()
        .any(|v| matches!(v.kind(), crate::value::ValueKind::Int(10)));
    assert!(
        has_10,
        "constant 10 should appear in pool after folding x*2 with x=5"
    );
}

#[test]
fn const_fold_fully_constant_associative_chain() {
    // The SSA constant folding pass handles the full constant chain.
    let code = compile_fn("def f():\n    return (5 + 1) + 2\n");
    let optimized = optimize(code);
    let inner = &optimized.fn_protos[0].code;
    assert!(
        inner
            .consts
            .iter()
            .any(|v| matches!(v.kind(), crate::value::ValueKind::Int(8))),
        "the folded result should be interned in the constant pool"
    );
    assert!(
        !inner
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::BinOpConst(..))),
        "constant folding should eliminate the full constant chain"
    );
}

#[test]
fn const_tuple_fold_keeps_ternary_merge_build() {
    // A one-element tuple around a ternary `(10 if cond else 20,)` must keep a
    // runtime `BuildTuple` so the then-arm returns `(10,)` rather than `(20,)`.
    let code = optimize(compile_fn(
        "def f(cond):\n    return (10 if cond else 20,)\n",
    ));
    let insns = &code.fn_protos[0].code.insns;
    assert!(
        insns.iter().any(|i| matches!(i, Insn::BuildTuple(_, _, 1))),
        "a shared BuildTuple around a ternary must not fold into one arm's constant: {insns:?}"
    );
}

#[test]
fn named_local_effect_classifier_is_a_conservative_false_whitelist() {
    use crate::ast::{BinaryOp, UnaryOp};

    for safe in [
        Insn::LoadConst(0, 0),
        Insn::LoadGlobal(0, 0),
        Insn::LoadCell(0, 0),
        Insn::LoadNone(0),
        Insn::Move(0, 1),
        Insn::CheckLocal(0, 0),
        Insn::BuildList(0, 1, 1),
        Insn::BuildListReserve(0, 1),
        Insn::BuildDictReserve(0, 1),
        Insn::BuildTuple(0, 1, 1),
        Insn::BuildString(0, 1, 1),
        Insn::BuildSlice(0, 1),
        Insn::MakeFunction(0),
    ] {
        assert!(
            !may_invalidate_named_locals(&safe),
            "audited register-only instruction became a barrier: {safe:?}"
        );
    }

    for barrier in [
        Insn::UnaryOp(2, UnaryOp::Neg, 1),
        Insn::BinOp(2, 0, BinaryOp::Add, 1),
        Insn::GetAttr(2, 1, 0),
        Insn::GetItem(2, 0, 1),
        Insn::GetSlice(2, 0, 1),
        Insn::GetIter(0, 1),
        Insn::FormatValue(2, 1),
        Insn::FormatValueSpec(2, 1, 0),
        Insn::JumpIfFalse(0, 1),
        Insn::ForIter(2, 0, 1),
        Insn::ImportModule(2, 0),
        Insn::ImportStar(1),
        Insn::MakeClass(0),
        Insn::StoreGlobal(0, 1),
        Insn::StoreCell(0, 1),
        Insn::DeleteName(0),
        Insn::DeleteCell(0, true),
        Insn::LoadClassDeref(0, 0),
        Insn::SyncModuleGlobal(0, 0),
        Insn::DeleteModuleGlobal(0),
        Insn::SetAttr(0, 0, 1),
        Insn::SetItem(0, 1, 2),
        Insn::ListExtend(0, 1),
        Insn::DictUpdate(0, 1),
        Insn::GetAwaitable(2, 1),
        Insn::Concat {
            dst: 2,
            base: 0,
            count: 2,
        },
        Insn::PrintExpr(0),
    ] {
        assert!(
            may_invalidate_named_locals(&barrier),
            "user/storage-dispatching instruction must be a barrier: {barrier:?}"
        );
    }
}

#[test]
fn sccp_preserves_lineno_for_surviving_raise_after_dead_branch_removal() {
    // End-to-end compile + optimize check: dead branch eliminated by MIR SCCP
    // must not shift the line number of a surviving ZeroDivisionError.
    let src = "\
def f():
    x = 1
    if False:
        x = 5
    if x == 5:
        return 100
    return x // 0
";
    let code = compile_fn(src);
    let optimized = optimize(code);
    let inner = &optimized.fn_protos[0].code;
    assert!(
        inner.insns.iter().any(|i| matches!(
            i,
            Insn::BinOp(_, _, BinaryOp::FloorDiv, _)
                | Insn::BinOpConst(_, _, BinaryOp::FloorDiv, _, _)
                | Insn::BinOpImm(_, _, BinaryOp::FloorDiv, _, _)
        )),
        "x // 0 must survive optimization: {:?}",
        inner.insns
    );
    assert!(
        !inner.consts.iter().any(|v| v.as_int() == Some(100)),
        "dead `return 100` branch should be eliminated by SCCP: {:?}",
        inner.consts
    );
}

// ── pass_const_branch_elim ────────────────────────────────────────────────

#[test]
fn const_branch_elim_jumpiffalse_truthy_becomes_jump0() {
    use crate::value::Value;
    // LoadConst(r=0, c=0) [consts[0]=True]  JumpIfFalse(0, 5)
    // Truthy → never jumps → replace with Jump(0)
    let consts = vec![Value::bool_(true)];
    let insns = vec![
        Insn::LoadConst(0, 0),
        Insn::JumpIfFalse(0, 5),
        Insn::Return(0),
    ];
    let out = pass_const_branch_elim(
        insns,
        &mut SourceLocs::empty(),
        &consts,
        &mut BytecodeCtx::new(),
    );
    assert!(
        matches!(out[1], Insn::Jump(0)),
        "truthy JumpIfFalse → Jump(0)"
    );
}

#[test]
fn const_branch_elim_jumpiffalse_falsy_becomes_jump_k() {
    use crate::value::Value;
    // LoadConst(r=0, c=0) [consts[0]=False]  JumpIfFalse(0, 3)
    // Falsy → always jumps → replace with Jump(3)
    let consts = vec![Value::bool_(false)];
    let insns = vec![
        Insn::LoadConst(0, 0),
        Insn::JumpIfFalse(0, 3),
        Insn::Return(0),
    ];
    let out = pass_const_branch_elim(
        insns,
        &mut SourceLocs::empty(),
        &consts,
        &mut BytecodeCtx::new(),
    );
    assert!(
        matches!(out[1], Insn::Jump(3)),
        "falsy JumpIfFalse → Jump(k)"
    );
}

#[test]
fn const_branch_elim_keeps_shared_ternary_merge_test() {
    use crate::value::Value;

    // Both ternary arms define r1, then converge on the JumpIfFalse at [4].
    // The linear predecessor is the falsy else-arm LoadConst, but the then arm
    // reaches [4] through Jump(1) without executing it.  Folding [4] from [3]
    // would therefore make the true arm take the false branch as well.
    //
    //   [0] JumpIfFalse(r0, +2)  -> [3]
    //   [1] LoadConst(r1, True)
    //   [2] Jump(+1)             -> [4]
    //   [3] LoadConst(r1, False)
    //   [4] JumpIfFalse(r1, +1)
    //   [5] Return(r1)
    //   [6] ReturnNone
    let consts = vec![Value::bool_(true), Value::bool_(false)];
    let insns = vec![
        Insn::JumpIfFalse(0, 2),
        Insn::LoadConst(1, 0),
        Insn::Jump(1),
        Insn::LoadConst(1, 1),
        Insn::JumpIfFalse(1, 1),
        Insn::Return(1),
        Insn::ReturnNone,
    ];

    let out = pass_const_branch_elim(
        insns,
        &mut SourceLocs::empty(),
        &consts,
        &mut BytecodeCtx::new(),
    );
    assert!(
        matches!(out[4], Insn::JumpIfFalse(1, 1)),
        "a merge-point conditional must not be folded from one predecessor"
    );
}

#[test]
fn const_branch_elim_eliminates_dead_branch_on_compiled_code() {
    // "if True: print(1)\nelse: print(2)" — the else branch should be dead
    let code = compile_fn("if True:\n    print(1)\nelse:\n    print(2)\n");
    let optimized = optimize(code);
    // After optimization, the instruction stream should not contain the
    // dead-branch code that prints 2. Check by verifying only one integer
    // constant (1) is referenced, not 2.
    // Note: the constant 2 may still exist in the pool even if the code
    // referencing it is dead — but the dead code itself should be gone.
    // Instead check that no LoadConst referencing 2 appears in reachable insns.
    // Simpler: check the insn list has no BinOp/conditional jumps (the if collapsed).
    let has_cond_jump = optimized.insns.iter().any(|i| {
        matches!(
            i,
            Insn::JumpIfFalse(..)
                | Insn::JumpIfTrue(..)
                | Insn::CmpJumpIfFalse(..)
                | Insn::CmpJumpIfFalseConst(..)
                | Insn::CmpJumpIfTrue(..)
                | Insn::CmpJumpIfTrueConst(..)
        )
    });
    assert!(
        !has_cond_jump,
        "constant-condition if should have no conditional jumps"
    );
}

// ── pass_cmpjump_fusion ───────────────────────────────────────────────────

#[test]
fn cmpjump_fuses_binopconst_jumpiffalse() {
    use crate::ast::BinaryOp;
    // BinOpConst(r=5, lhs=0, Gt, c=0) + JumpIfFalse(r=5, k=0)
    // k=0: if-false jumps to old_pos 1+1+0=2 = Return.
    // After fusion+compaction: CmpJumpIfFalseConst at new_pos 0, Return at new_pos 1.
    // Rewritten offset: to_new[2]-to_new[1]-1 = 1-0-1 = 0 → same k=0.
    let insns = vec![
        Insn::BinOpConst(5, 0, BinaryOp::Gt, 0, false),
        Insn::JumpIfFalse(5, 0),
        Insn::Return(0),
    ];
    let out = pass_cmpjump_fusion(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(out.len(), 2, "BinOpConst should be removed");
    assert!(
        matches!(out[0], Insn::CmpJumpIfFalseConst(0, BinaryOp::Gt, 0, 0)),
        "should become CmpJumpIfFalseConst with same offset"
    );
}

#[test]
fn cmpjump_fuses_binop_jumpiftrue() {
    use crate::ast::BinaryOp;
    // BinOp(r=5, lhs=0, Eq, rhs=1) + JumpIfTrue(r=5, k=0)
    // → CmpJumpIfTrue(lhs=0, Eq, rhs=1, k=0)
    let insns = vec![
        Insn::BinOp(5, 0, BinaryOp::Eq, 1),
        Insn::JumpIfTrue(5, 0),
        Insn::Return(0),
    ];
    let out = pass_cmpjump_fusion(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(out.len(), 2, "BinOp should be removed");
    assert!(
        matches!(out[0], Insn::CmpJumpIfTrue(0, BinaryOp::Eq, 1, 0)),
        "should become CmpJumpIfTrue"
    );
}

#[test]
fn cmpjump_fuses_int_bitwise_and_arithmetic_ops() {
    use crate::ast::BinaryOp;
    // `if x & 1:` / `if x % 2:` / `if x - y:` have an int-int fast path in the
    // fused jump (#3562), so they must keep fusing.
    for op in [
        BinaryOp::BitAnd,
        BinaryOp::BitOr,
        BinaryOp::BitXor,
        BinaryOp::Add,
        BinaryOp::Sub,
        BinaryOp::Mul,
        BinaryOp::Mod,
    ] {
        let insns = vec![
            Insn::BinOp(5, 0, op, 1),
            Insn::JumpIfFalse(5, 0),
            Insn::Return(0),
        ];
        let out = pass_cmpjump_fusion(
            insns,
            &mut SourceLocs::empty(),
            &[],
            2,
            &mut BytecodeCtx::new(),
        );
        assert!(
            matches!(out[0], Insn::CmpJumpIfFalse(0, fused, 1, 0) if fused == op),
            "{op:?} must fuse"
        );
        let insns = vec![
            Insn::BinOpConst(5, 0, op, 0, false),
            Insn::JumpIfTrue(5, 0),
            Insn::Return(0),
        ];
        let out = pass_cmpjump_fusion(
            insns,
            &mut SourceLocs::empty(),
            &[],
            2,
            &mut BytecodeCtx::new(),
        );
        assert!(
            matches!(out[0], Insn::CmpJumpIfTrueConst(0, fused, 0, 0) if fused == op),
            "{op:?} const must fuse"
        );
    }
}

#[test]
fn cmpjump_skips_ops_without_a_fused_fast_path() {
    use crate::ast::BinaryOp;
    // `//`, `/`, `<<`, `>>`, `**` have no fused fast path: fusing them sends
    // every execution to the slow path, 2-3x slower than the unfused pair.
    for op in [
        BinaryOp::FloorDiv,
        BinaryOp::Div,
        BinaryOp::LShift,
        BinaryOp::RShift,
        BinaryOp::Pow,
        BinaryOp::MatMul,
    ] {
        let insns = vec![
            Insn::BinOp(5, 0, op, 1),
            Insn::JumpIfFalse(5, 0),
            Insn::Return(0),
        ];
        let out = pass_cmpjump_fusion(
            insns,
            &mut SourceLocs::empty(),
            &[],
            2,
            &mut BytecodeCtx::new(),
        );
        assert_eq!(out.len(), 3, "{op:?} must stay unfused");
        assert!(matches!(out[0], Insn::BinOp(5, 0, o, 1) if o == op));
        let insns = vec![
            Insn::BinOpConst(5, 0, op, 0, false),
            Insn::JumpIfFalse(5, 0),
            Insn::Return(0),
        ];
        let out = pass_cmpjump_fusion(
            insns,
            &mut SourceLocs::empty(),
            &[],
            2,
            &mut BytecodeCtx::new(),
        );
        assert_eq!(out.len(), 3, "{op:?} const must stay unfused");
    }
}

#[test]
fn cmpjump_skips_when_reg_is_local() {
    use crate::ast::BinaryOp;
    // r=1 < num_locals=3 → no fusion
    let insns = vec![
        Insn::BinOpConst(1, 0, BinaryOp::Gt, 0, false),
        Insn::JumpIfFalse(1, 1),
        Insn::Return(0),
    ];
    let out = pass_cmpjump_fusion(
        insns,
        &mut SourceLocs::empty(),
        &[],
        3,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(out.len(), 3, "no fusion when cond reg is a local");
}

#[test]
fn cmpjump_skips_when_jump_targets_the_cond_jump() {
    use crate::ast::BinaryOp;
    // Issue #2088: an `and` short-circuit lands on the trailing conditional
    // jump of the RHS comparison.  Fusing BinOp+JumpIfFalse at index 1/2
    // would make index 2 recompute (5 Ne 6) instead of re-testing the LHS
    // register — wrong on the incoming-jump path.  The JumpIfFalse(4, -1)
    // (short-circuit) targets index 2 (0 + 1 + 1 = 2), so fusion must skip.
    let insns = vec![
        Insn::JumpIfFalse(4, 1), // short-circuit LHS-false jump → targets index 2
        Insn::BinOp(3, 5, BinaryOp::Ne, 6),
        Insn::JumpIfFalse(3, 0), // index 2: jump target — must NOT be fused
        Insn::Return(0),
    ];
    let out = pass_cmpjump_fusion(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out.len(),
        4,
        "BinOp must survive: its JumpIfFalse is a jump target"
    );
    assert!(
        matches!(out[1], Insn::BinOp(3, 5, BinaryOp::Ne, 6)),
        "BinOp(3, 5, Ne, 6) must be preserved, not fused away"
    );
    assert!(
        matches!(out[2], Insn::JumpIfFalse(3, 0)),
        "trailing JumpIfFalse must remain a plain register test"
    );
}

#[test]
fn cmpjump_fusion_on_compiled_if() {
    let code = compile_fn("def f(x):\n    if x > 3:\n        print(x)\n");
    let optimized = optimize(code);
    let inner = &optimized.fn_protos[0].code;
    let has_cmpjump = inner.insns.iter().any(|i| {
        matches!(
            i,
            Insn::CmpJumpIfFalse(..)
                | Insn::CmpJumpIfTrue(..)
                | Insn::CmpJumpIfFalseConst(..)
                | Insn::CmpJumpIfTrueConst(..)
        )
    });
    assert!(
        has_cmpjump,
        "optimizer should fuse comparison into conditional jump"
    );
}

#[test]
fn not_invert_keeps_shared_ternary_merge_test() {
    use crate::ast::UnaryOp;

    // The then arm jumps directly to the shared condition at [4].  Only the
    // else arm executes UnaryOp(Not) at [3], so replacing [4] with a test of r2
    // would make the then arm read the wrong condition.
    let insns = vec![
        Insn::JumpIfFalse(0, 2),
        Insn::Move(1, 3),
        Insn::Jump(1),
        Insn::UnaryOp(1, UnaryOp::Not, 2),
        Insn::JumpIfFalse(1, 1),
        Insn::Return(1),
        Insn::ReturnNone,
    ];

    let out = pass_not_invert(
        insns,
        &mut SourceLocs::empty(),
        &[],
        1,
        &mut BytecodeCtx::new(),
    );
    assert!(
        matches!(out[3], Insn::UnaryOp(1, UnaryOp::Not, 2)),
        "the else-arm UnaryOp must survive an incoming edge to the merge test"
    );
    assert!(
        matches!(out[4], Insn::JumpIfFalse(1, 1)),
        "the merge test must continue to read the ternary result"
    );
}

// ── pass_thread_jumps ─────────────────────────────────────────────────────

#[test]
fn thread_jumps_collapses_chain() {
    // [0] Jump(1)  [1] LoadNone(0)  [2] Jump(1)  [3] LoadNone(1)  [4] Return(1)
    // Jump at 0 targets idx 2 (0+1+1=2). idx 2 is Jump(1) → idx 4.
    // After threading: Jump at 0 should target 4 directly → offset = 4-(0+1)=3.
    let insns = vec![
        Insn::Jump(1),     // 0 → 2
        Insn::LoadNone(0), // 1
        Insn::Jump(1),     // 2 → 4
        Insn::LoadNone(1), // 3
        Insn::Return(1),   // 4
    ];
    let out = pass_thread_jumps(insns);
    assert!(
        matches!(out[0], Insn::Jump(3)),
        "Jump(1) at 0 should be threaded to Jump(3) (target idx 4)"
    );
}

#[test]
fn thread_jumps_handles_self_loop() {
    // Jump(-1) loops to itself — threading must not infinite-loop.
    let insns = vec![Insn::Jump(-1)];
    let out = pass_thread_jumps(insns);
    assert_eq!(out.len(), 1);
    assert!(
        matches!(out[0], Insn::Jump(-1)),
        "self-loop must be left unchanged"
    );
}

#[test]
fn thread_jumps_stops_at_backward_jump() {
    // Simulates the nested-loop pattern that triggered issue #966.
    //
    // Layout:
    //   [0] ForIter(v, slot0, off=2)  — inner loop header
    //   [1] LoadNone(0)               — body instruction
    //   [2] Jump(-3)                  — inner back-edge → [0]
    //   [3] Jump(-4)                  — outer back-edge → before [0]
    //   [4] Return(0)
    //
    // Before the fix, follow() would start at [3] (the exit target of
    // ForIter off=2 → idx 0+1+2=3), see Jump(-4) and follow it to
    // idx 0 (3+1+(-4)=0), then see ForIter and stop. The computed
    // exit offset relative to [0] would be 0 - 0 - 1 = -1 (negative).
    //
    // After the fix, follow() stops at [3] because Jump(-4) is a backward jump
    // (k < 0). The offset for ForIter stays 2.
    let insns = vec![
        Insn::ForIter(0, 0, 2), // 0
        Insn::LoadNone(0),      // 1
        Insn::Jump(-3),         // 2  inner back-edge → 0
        Insn::Jump(-4),         // 3  outer back-edge → before [0] (simulated)
        Insn::Return(0),        // 4
    ];
    let out = pass_thread_jumps(insns);
    // The ForIter exit offset must remain 2 (not become negative).
    match out[0] {
        Insn::ForIter(_, _, off) => assert!(
            off >= 0,
            "ForIter off must not be negative after threading; got {off}"
        ),
        _ => panic!("insn[0] should still be ForIter"),
    }
}

#[test]
fn thread_conditional_jump_through_unconditional() {
    // [0] JumpIfFalse(r, 1)   [1] Jump(1)   [2] LoadNone(0)   [3] Return(0)
    // JumpIfFalse at 0 targets 2. idx 2 is Jump(1) targeting idx 4 (past end).
    // After threading JumpIfFalse should target idx 4 as well.
    let insns = vec![
        Insn::JumpIfFalse(0, 1), // 0 → target 2
        Insn::Jump(1),           // 1 → target 3
        Insn::LoadNone(0),       // 2
        Insn::Return(0),         // 3
    ];
    let out = pass_thread_jumps(insns);
    // JumpIfFalse at 0 targeted 2; idx 2 is LoadNone (not a Jump) so no threading there.
    // JumpIfFalse's target is idx 2 which is NOT a Jump — offset stays 1.
    assert!(
        matches!(out[0], Insn::JumpIfFalse(0, 1)),
        "no chain to thread for the conditional"
    );
    // Jump at 1 targets 3 (Return), which is not a Jump.
    assert!(matches!(out[1], Insn::Jump(1)));
}

#[test]
fn thread_jumps_no_change_when_no_chains() {
    // No jump chains → output equals input.
    let insns = vec![
        Insn::LoadNone(0),
        Insn::JumpIfFalse(0, 1),
        Insn::LoadNone(1),
        Insn::Return(0),
    ];
    let out = pass_thread_jumps(insns.clone());
    assert_eq!(out.len(), insns.len());
}

// ── Issue #2824: conditional-const binop must not fold across branches ────

#[test]
fn conditional_const_pow_after_merge_retains_dynamic_binop() {
    for c in ["0", "1"] {
        let src = format!(
            "def g(f, cond):\n    if cond:\n        k = {c}\n    else:\n        k = f\n    return 5 ** k\n"
        );
        let optimized = optimize(compile_fn(&src));
        let inner = &optimized.fn_protos[0].code;
        let has_dynamic_pow = inner
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::BinOp(_, _, crate::ast::BinaryOp::Pow, _)));
        assert!(
            has_dynamic_pow,
            "5 ** k with sibling k = {c} must keep dynamic BinOp(Pow); got {:?}",
            inner.insns
        );
        let has_const_pow = inner.insns.iter().any(|insn| {
            matches!(
                insn,
                Insn::BinOpConst(_, _, crate::ast::BinaryOp::Pow, _, _)
            )
        });
        assert!(
            !has_const_pow,
            "5 ** k with sibling k = {c} must not fuse RHS into BinOpConst; got {:?}",
            inner.insns
        );
    }
}

#[test]
fn conditional_const_sibling_ops_retain_dynamic_binop() {
    for (op_str, expected_op, const_val) in [
        ("**", crate::ast::BinaryOp::Pow, "0"),
        ("+", crate::ast::BinaryOp::Add, "0"),
        ("-", crate::ast::BinaryOp::Sub, "0"),
        ("*", crate::ast::BinaryOp::Mul, "1"),
        ("*", crate::ast::BinaryOp::Mul, "0"),
    ] {
        let src = format!(
            "def g(base, f, cond):\n    if cond:\n        k = {const_val}\n        res = base\n    elif not cond:\n        k = f\n        res = base {op_str} k\n    else:\n        res = 0\n    return res\n"
        );
        let optimized = optimize(compile_fn(&src));
        let inner = &optimized.fn_protos[0].code;
        let has_dynamic_op = inner
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::BinOp(_, _, op, _) if *op == expected_op));
        assert!(
            has_dynamic_op,
            "base {op_str} k with sibling k = {const_val} must keep dynamic BinOp; got {:?}",
            inner.insns
        );
    }
}

#[test]
fn genuine_const_pow_still_folds() {
    for (expr, expected) in [("5 ** 0", 1_i64), ("5 ** 1", 5_i64), ("5 ** 2", 25_i64)] {
        let src = format!("def f():\n    return {expr}\n");
        let optimized = optimize(compile_fn(&src));
        let inner = &optimized.fn_protos[0].code;
        let has_pow = inner.insns.iter().any(|insn| {
            matches!(
                insn,
                Insn::BinOp(_, _, crate::ast::BinaryOp::Pow, _)
                    | Insn::BinOpConst(_, _, crate::ast::BinaryOp::Pow, _, _)
            )
        });
        assert!(
            !has_pow,
            "genuine constant {expr} should fold at compile time; got {:?}",
            inner.insns
        );
        let has_expected_const = inner.consts.iter().any(|v| v.as_int() == Some(expected));
        assert!(
            has_expected_const,
            "folded constant pool for {expr} should contain {expected}"
        );
    }
}

// ── pass_dead_code ────────────────────────────────────────────────────────
