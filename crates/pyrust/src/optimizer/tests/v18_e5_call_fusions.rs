use super::*;
use crate::bytecode::validate::validate_bytecode_invariants;

fn compile_inner_fn(src: &str) -> FnCode {
    let module_code = compile_fn(src);
    let optimized = optimize(module_code);
    (*optimized.fn_protos[0].code).clone()
}

fn uniform_locs(len: usize, line: u32) -> SourceLocs {
    SourceLocs {
        linenos: vec![line; len],
        cols: vec![EMPTY_CARET_SPAN; len],
    }
}

// ── CallGlobalUnary(UNARY_BUILTIN_TYPE) ──────────────────────────────────────

#[test]
fn call_global_unary_fuses_one_arg_type_but_not_three_arg_type() {
    let code1 = compile_inner_fn(
        "def f(xs):\n    t = None\n    for x in xs:\n        t = type(x)\n    return t\n",
    );
    validate_bytecode_invariants(&code1).expect("1-arg type bytecode must be valid");
    assert!(
        code1.insns.iter().any(|i| matches!(
            i,
            Insn::CallGlobalUnary {
                expected_tag: Insn::UNARY_BUILTIN_TYPE,
                ..
            }
        )),
        "expected CallGlobalUnary(UNARY_BUILTIN_TYPE); got {:?}",
        code1.insns
    );

    let code3 = compile_inner_fn("def make_cls():\n    return type('Dyn', (object,), {'x': 1})\n");
    validate_bytecode_invariants(&code3).expect("3-arg type bytecode must be valid");
    assert!(
        !code3.insns.iter().any(|i| matches!(
            i,
            Insn::CallGlobalUnary {
                expected_tag: Insn::UNARY_BUILTIN_TYPE,
                ..
            }
        )),
        "3-arg type(name, bases, dict) must NOT fuse to CallGlobalUnary; got {:?}",
        code3.insns
    );
}

// ── Insn::IsSubclassGlobal ───────────────────────────────────────────────────

#[test]
fn issubclass_global_fuses_global_pair() {
    let code = compile_inner_fn(
        "def f(n):\n    r = False\n    for _ in range(n):\n        r = issubclass(Derived, Base)\n    return r\n",
    );
    validate_bytecode_invariants(&code).expect("issubclass_global bytecode must be valid");
    assert!(
        code.insns
            .iter()
            .any(|i| matches!(i, Insn::IsSubclassGlobal { .. })),
        "expected IsSubclassGlobal; got {:?}",
        code.insns
    );
    assert!(
        code.insns
            .iter()
            .any(|i| matches!(i, Insn::ForIterBack(..))),
        "expected enclosing for-loop to still rotate; got {:?}",
        code.insns
    );
}

#[test]
fn issubclass_global_respects_line_and_jump_target_guards() {
    let names = vec![
        pyrust_core::Symbol::from("issubclass"),
        pyrust_core::Symbol::from("Derived"),
        pyrust_core::Symbol::from("Base"),
    ];
    let insns = vec![
        Insn::LoadGlobal(2, 0),
        Insn::LoadGlobal(3, 1),
        Insn::LoadGlobal(4, 2),
        Insn::Call(2, 2),
        Insn::Return(2),
    ];

    // Different line across the sequence must block fusion.
    let mut locs_diff_line = SourceLocs {
        linenos: vec![1, 1, 2, 2, 3],
        cols: vec![EMPTY_CARET_SPAN; insns.len()],
    };
    let mut exc_table = Vec::new();
    let mut ctx = BytecodeCtx::new();
    let out_diff = pass_builtin_call_fusion(
        insns.clone(),
        &mut locs_diff_line,
        &mut Vec::new(),
        &names,
        1,
        &mut exc_table,
        &mut ctx,
    );
    assert!(
        !out_diff
            .iter()
            .any(|i| matches!(i, Insn::IsSubclassGlobal { .. })),
        "line split must block IsSubclassGlobal fusion: {out_diff:?}"
    );

    // Same line fuses cleanly to IsSubclassGlobal + Return.
    let mut locs_same = uniform_locs(insns.len(), 5);
    let mut ctx2 = BytecodeCtx::new();
    let out_same = pass_builtin_call_fusion(
        insns,
        &mut locs_same,
        &mut Vec::new(),
        &names,
        1,
        &mut exc_table,
        &mut ctx2,
    );
    assert!(
        matches!(
            out_same.as_slice(),
            [
                Insn::IsSubclassGlobal {
                    dst: 2,
                    fn_name_idx: 0,
                    cls_idx: 1,
                    base_idx: 2,
                },
                Insn::Return(2),
            ]
        ),
        "expected IsSubclassGlobal + Return; got {out_same:?}"
    );
}

// ── Insn::CallReg ────────────────────────────────────────────────────────────

#[test]
fn call_reg_fuses_local_zero_one_and_two_arg_loops() {
    let bm0 = compile_inner_fn("def p_bm_call0(g, n):\n    for _ in range(n):\n        g()\n");
    validate_bytecode_invariants(&bm0).expect("bm_call0 bytecode must be valid");
    assert!(
        bm0.insns
            .iter()
            .any(|i| matches!(i, Insn::CallReg { argc: 0, .. })),
        "expected CallReg(argc=0) for bm_call0; got {:?}",
        bm0.insns
    );

    let call1 =
        compile_inner_fn("def p_local1(fn_obj, n):\n    for i in range(n):\n        fn_obj(i)\n");
    validate_bytecode_invariants(&call1).expect("local1 bytecode must be valid");
    assert!(
        call1
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallReg { argc: 1, .. })),
        "expected CallReg(argc=1) for local1; got {:?}",
        call1.insns
    );

    let issub_local = compile_inner_fn(
        "def p_issub_local(iss, d, b, n):\n    r = False\n    for _ in range(n):\n        r = iss(d, b)\n    return r\n",
    );
    validate_bytecode_invariants(&issub_local).expect("issub_local bytecode must be valid");
    assert!(
        issub_local
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallReg { argc: 2, .. })),
        "expected CallReg(argc=2) for issub_local; got {:?}",
        issub_local.insns
    );

    let set_add = compile_inner_fn(
        "def p_set_add_local(add, n):\n    for i in range(n):\n        add(i & 255)\n",
    );
    validate_bytecode_invariants(&set_add).expect("set_add_local bytecode must be valid");
    assert!(
        set_add
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallReg { argc: 1, .. })),
        "expected CallReg(argc=1) for add(i & 255); got {:?}",
        set_add.insns
    );

    let ctor2 = compile_inner_fn(
        "def p_ctor2(n):\n    x = None\n    for i in range(n):\n        x = PP(i, i)\n    return x\n",
    );
    validate_bytecode_invariants(&ctor2).expect("ctor2 bytecode must be valid");
    assert!(
        ctor2
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallReg { argc: 2, .. })),
        "expected CallReg(argc=2) for PP(i, i); got {:?}",
        ctor2.insns
    );
}

#[test]
fn call_reg_absorbs_trailing_move_with_aliasing_and_respects_guards() {
    // r0 = f, r1 = x (num_locals = 2); temps r2 = w0, r3 = w1.
    // `x = f(x)` -> Move(2, 0); Move(3, 1); Call(2, 1); Move(1, 2); Return(1)
    let insns = vec![
        Insn::Move(2, 0),
        Insn::Move(3, 1),
        Insn::Call(2, 1),
        Insn::Move(1, 2),
        Insn::Return(1),
    ];
    let mut locs = uniform_locs(insns.len(), 10);
    let mut exc_table = Vec::new();
    let mut ctx = BytecodeCtx::new();
    let out = pass_builtin_call_fusion(
        insns,
        &mut locs,
        &mut Vec::new(),
        &[],
        2,
        &mut exc_table,
        &mut ctx,
    );
    assert!(
        matches!(
            out.as_slice(),
            [
                Insn::CallReg {
                    dst: 1,
                    func: 0,
                    arg0: 1,
                    arg1: 0,
                    argc: 1,
                },
                Insn::Return(1),
            ]
        ),
        "expected aliased CallReg(dst=1, func=0, arg0=1); got {out:?}"
    );

    // Guard 1: w0 < num_locals (named local) must NOT fuse so raising calls
    // preserve observable local assignment before the call.
    let named_w0 = vec![Insn::Move(0, 1), Insn::Call(0, 0), Insn::Return(0)];
    let mut locs2 = uniform_locs(named_w0.len(), 10);
    let mut ctx2 = BytecodeCtx::new();
    let out2 = pass_builtin_call_fusion(
        named_w0,
        &mut locs2,
        &mut Vec::new(),
        &[],
        2,
        &mut exc_table,
        &mut ctx2,
    );
    assert!(
        !out2.iter().any(|i| matches!(i, Insn::CallReg { .. })),
        "named-local w0 must NOT fuse to CallReg: {out2:?}"
    );

    // Guard 2: arg0 == w0 aliasing in Move(w0, f); Move(w1, w0); Call(w0, 1)
    // must NOT fuse naively.
    let alias_w0 = vec![
        Insn::Move(2, 0),
        Insn::Move(3, 2),
        Insn::Call(2, 1),
        Insn::Return(2),
    ];
    let mut locs3 = uniform_locs(alias_w0.len(), 10);
    let mut ctx3 = BytecodeCtx::new();
    let out3 = pass_builtin_call_fusion(
        alias_w0,
        &mut locs3,
        &mut Vec::new(),
        &[],
        2,
        &mut exc_table,
        &mut ctx3,
    );
    assert!(
        !out3.iter().any(|i| matches!(
            i,
            Insn::CallReg {
                argc: 1,
                arg0: 2,
                ..
            }
        )),
        "arg0 == w0 alias must NOT produce wrong CallReg: {out3:?}"
    );

    // Guard 3: live w1 after Call must block CR1 fusion.
    let live_w1 = vec![
        Insn::Move(2, 0),
        Insn::Move(3, 1),
        Insn::Call(2, 1),
        Insn::Return(3),
    ];
    let mut locs4 = uniform_locs(live_w1.len(), 10);
    let mut ctx4 = BytecodeCtx::new();
    let out4 = pass_builtin_call_fusion(
        live_w1,
        &mut locs4,
        &mut Vec::new(),
        &[],
        2,
        &mut exc_table,
        &mut ctx4,
    );
    assert!(
        !out4.iter().any(|i| matches!(i, Insn::CallReg { .. })),
        "live w1 after Call must block CallReg fusion: {out4:?}"
    );
}

#[test]
fn call_reg_is_registered_for_call_builtin_cache_and_stays_16_bytes() {
    assert_eq!(std::mem::size_of::<Insn>(), 16);
    assert!(crate::bytecode::is_call_builtin_cache_site(
        &Insn::CallReg {
            dst: 0,
            func: 1,
            arg0: 2,
            arg1: 3,
            argc: 2,
        }
    ));
}
