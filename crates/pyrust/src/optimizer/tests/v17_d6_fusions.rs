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

// ── Insn::DictGetAddStore fusion ──────────────────────────────────────────────

#[test]
fn dict_get_add_store_fuses_dict_str_count_loop() {
    let code = compile_inner_fn(
        "def p_dict_str_count(n):\n    keys = ['alpha', 'beta', 'gamma', 'delta']\n    d = {}\n    for i in range(n):\n        k = keys[i & 3]\n        d[k] = d.get(k, 0) + 1\n    return d\n",
    );
    validate_bytecode_invariants(&code).expect("bytecode invariants must hold");
    assert!(
        code.insns
            .iter()
            .any(|i| matches!(i, Insn::DictGetAddStore(_))),
        "expected DictGetAddStore in p_dict_str_count; got {:?}",
        code.insns
    );
    assert!(
        !code
            .insns
            .iter()
            .any(|i| matches!(i, Insn::CallMethod { .. } | Insn::SetItem(..))),
        "expected CallMethod and SetItem to be fused away; got {:?}",
        code.insns
    );
    assert!(
        code.insns
            .iter()
            .any(|i| matches!(i, Insn::ForIterBack(..))),
        "expected enclosing for-loop to still rotate to ForIterBack; got {:?}",
        code.insns
    );
}

#[test]
fn dict_get_add_store_fuses_shape_a_and_shape_b() {
    let names = vec![pyrust_core::Symbol::from("get")];

    // Shape A: Move(args_base, key) + CallMethod + BinOpImm + SetItem.
    // Locals: r0=d, r1=k; Temps: r3=args_base, r4=default (hoisted), r5=r_get, r6=r_sum.
    let insns_a = vec![
        Insn::Move(3, 1),
        Insn::CallMethod {
            dst: 5,
            obj: 0,
            name_idx: 0,
            args_base: 3,
            nargs: 2,
        },
        Insn::BinOpImm(6, 5, BinaryOp::Add, 1, false),
        Insn::SetItem(0, 1, 6),
        Insn::Return(0),
    ];
    let mut locs = uniform_locs(insns_a.len(), 10);
    let mut descs = Vec::new();
    let mut exc_table = vec![EXC_NO_HANDLER; insns_a.len()];
    let out_a = pass_dict_get_add_store_fusion(
        insns_a,
        &mut locs,
        &mut descs,
        &names,
        2,
        &mut exc_table,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_a.len(),
        2,
        "Shape A should compact to 2 insns: {out_a:?}"
    );
    let Insn::DictGetAddStore(didx) = out_a[0] else {
        panic!("expected DictGetAddStore at pc 0, got {:?}", out_a[0]);
    };
    let d = descs[didx as usize].as_dict_get_add_store();
    assert_eq!((d.dict_reg, d.key_reg, d.default_reg), (0, 1, 4));
    assert_eq!((d.delta_const_idx, d.delta_imm), (u16::MAX, 1));

    // Shape C: Move(args_base, key) + Move(args_base+1, default) + CallMethod + BinOpImm + SetItem.
    // Locals: r0=d, r1=k, r2=default; Temps: r3=args_base, r4=args_base+1, r5=r_get, r6=r_sum.
    let insns_c = vec![
        Insn::Move(3, 1),
        Insn::Move(4, 2),
        Insn::CallMethod {
            dst: 5,
            obj: 0,
            name_idx: 0,
            args_base: 3,
            nargs: 2,
        },
        Insn::BinOpImm(6, 5, BinaryOp::Add, 3, false),
        Insn::SetItem(0, 1, 6),
        Insn::Return(0),
    ];
    let mut locs = uniform_locs(insns_c.len(), 11);
    let mut descs = Vec::new();
    let mut exc_table = vec![EXC_NO_HANDLER; insns_c.len()];
    let out_c = pass_dict_get_add_store_fusion(
        insns_c,
        &mut locs,
        &mut descs,
        &names,
        3,
        &mut exc_table,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_c.len(),
        2,
        "Shape C should compact to 2 insns: {out_c:?}"
    );
    let Insn::DictGetAddStore(didx) = out_c[0] else {
        panic!("expected DictGetAddStore at pc 0, got {:?}", out_c[0]);
    };
    let d = descs[didx as usize].as_dict_get_add_store();
    assert_eq!((d.dict_reg, d.key_reg, d.default_reg), (0, 1, 2));
    assert_eq!((d.delta_const_idx, d.delta_imm), (u16::MAX, 3));

    // Shape D: Move(args_base, key) + LoadConst(args_base+1, 0) + CallMethod + BinOpImm + SetItem.
    let insns_d = vec![
        Insn::Move(3, 1),
        Insn::LoadConst(4, 0),
        Insn::CallMethod {
            dst: 5,
            obj: 0,
            name_idx: 0,
            args_base: 3,
            nargs: 2,
        },
        Insn::BinOpImm(6, 5, BinaryOp::Add, 1, false),
        Insn::SetItem(0, 1, 6),
        Insn::Return(0),
    ];
    let mut locs = uniform_locs(insns_d.len(), 11);
    let mut descs = Vec::new();
    let mut exc_table = vec![EXC_NO_HANDLER; insns_d.len()];
    let out_d = pass_dict_get_add_store_fusion(
        insns_d,
        &mut locs,
        &mut descs,
        &names,
        2,
        &mut exc_table,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_d.len(),
        3,
        "Shape D should compact to 3 insns: {out_d:?}"
    );
    assert!(matches!(out_d[0], Insn::LoadConst(4, 0)));
    let Insn::DictGetAddStore(didx) = out_d[1] else {
        panic!("expected DictGetAddStore at pc 1, got {:?}", out_d[1]);
    };
    let d = descs[didx as usize].as_dict_get_add_store();
    assert_eq!((d.dict_reg, d.key_reg, d.default_reg), (0, 1, 4));
    assert_eq!((d.delta_const_idx, d.delta_imm), (u16::MAX, 1));

    // Shape B: CallMethod (key already in args_base=1, default in 2) + BinOpConst + SetItem.
    // Locals: r0=d, r1=k, r2=default; Temps: r3=r_get, r4=r_sum.
    let insns_b = vec![
        Insn::CallMethod {
            dst: 3,
            obj: 0,
            name_idx: 0,
            args_base: 1,
            nargs: 2,
        },
        Insn::BinOpConst(4, 3, BinaryOp::Add, 7, false),
        Insn::SetItem(0, 1, 4),
        Insn::Return(0),
    ];
    let mut locs = uniform_locs(insns_b.len(), 12);
    let mut descs = Vec::new();
    let mut exc_table = vec![EXC_NO_HANDLER; insns_b.len()];
    let out_b = pass_dict_get_add_store_fusion(
        insns_b,
        &mut locs,
        &mut descs,
        &names,
        3,
        &mut exc_table,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_b.len(),
        2,
        "Shape B should compact to 2 insns: {out_b:?}"
    );
    let Insn::DictGetAddStore(didx) = out_b[0] else {
        panic!("expected DictGetAddStore at pc 0, got {:?}", out_b[0]);
    };
    let d = descs[didx as usize].as_dict_get_add_store();
    assert_eq!((d.dict_reg, d.key_reg, d.default_reg), (0, 1, 2));
    assert_eq!(d.delta_const_idx, 7);
}

#[test]
fn dict_get_add_store_rejects_live_temp_jump_target_aug_wrong_method_and_arity() {
    let names = vec![
        pyrust_core::Symbol::from("get"),
        pyrust_core::Symbol::from("pop"),
    ];

    // 1. Live temp `r_sum` (r4) read after SetItem must NOT fuse.
    let live_sum = vec![
        Insn::CallMethod {
            dst: 3,
            obj: 0,
            name_idx: 0,
            args_base: 1,
            nargs: 2,
        },
        Insn::BinOpImm(4, 3, BinaryOp::Add, 1, false),
        Insn::SetItem(0, 1, 4),
        Insn::Return(4),
    ];
    let mut locs = uniform_locs(live_sum.len(), 1);
    let mut descs = Vec::new();
    let mut exc = vec![EXC_NO_HANDLER; live_sum.len()];
    let out = pass_dict_get_add_store_fusion(
        live_sum.clone(),
        &mut locs,
        &mut descs,
        &names,
        3,
        &mut exc,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(out, live_sum, "live r_sum after SetItem must block fusion");

    // 2. Interior jump target (jumping onto BinOpImm) must NOT fuse.
    let interior_jump = vec![
        Insn::JumpIfTrue(0, 1), // jumps to pc 2 (BinOpImm)
        Insn::CallMethod {
            dst: 3,
            obj: 0,
            name_idx: 0,
            args_base: 1,
            nargs: 2,
        },
        Insn::BinOpImm(4, 3, BinaryOp::Add, 1, false),
        Insn::SetItem(0, 1, 4),
        Insn::Return(0),
    ];
    let mut locs = uniform_locs(interior_jump.len(), 1);
    let mut descs = Vec::new();
    let mut exc = vec![EXC_NO_HANDLER; interior_jump.len()];
    let out = pass_dict_get_add_store_fusion(
        interior_jump.clone(),
        &mut locs,
        &mut descs,
        &names,
        3,
        &mut exc,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(out, interior_jump, "interior jump target must block fusion");

    // 3. `is_aug = true` must NOT fuse.
    let aug_add = vec![
        Insn::CallMethod {
            dst: 3,
            obj: 0,
            name_idx: 0,
            args_base: 1,
            nargs: 2,
        },
        Insn::BinOpImm(4, 3, BinaryOp::Add, 1, true),
        Insn::SetItem(0, 1, 4),
        Insn::Return(0),
    ];
    let mut locs = uniform_locs(aug_add.len(), 1);
    let mut descs = Vec::new();
    let mut exc = vec![EXC_NO_HANDLER; aug_add.len()];
    let out = pass_dict_get_add_store_fusion(
        aug_add.clone(),
        &mut locs,
        &mut descs,
        &names,
        3,
        &mut exc,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(out, aug_add, "augmented BinOpImm must block fusion");

    // 4. Non-`get` method (`pop`) must NOT fuse.
    let wrong_method = vec![
        Insn::CallMethod {
            dst: 3,
            obj: 0,
            name_idx: 1,
            args_base: 1,
            nargs: 2,
        },
        Insn::BinOpImm(4, 3, BinaryOp::Add, 1, false),
        Insn::SetItem(0, 1, 4),
        Insn::Return(0),
    ];
    let mut locs = uniform_locs(wrong_method.len(), 1);
    let mut descs = Vec::new();
    let mut exc = vec![EXC_NO_HANDLER; wrong_method.len()];
    let out = pass_dict_get_add_store_fusion(
        wrong_method.clone(),
        &mut locs,
        &mut descs,
        &names,
        3,
        &mut exc,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(out, wrong_method, "non-get method must block fusion");

    // 5. `nargs != 2` must NOT fuse.
    let wrong_arity = vec![
        Insn::CallMethod {
            dst: 3,
            obj: 0,
            name_idx: 0,
            args_base: 1,
            nargs: 1,
        },
        Insn::BinOpImm(4, 3, BinaryOp::Add, 1, false),
        Insn::SetItem(0, 1, 4),
        Insn::Return(0),
    ];
    let mut locs = uniform_locs(wrong_arity.len(), 1);
    let mut descs = Vec::new();
    let mut exc = vec![EXC_NO_HANDLER; wrong_arity.len()];
    let out = pass_dict_get_add_store_fusion(
        wrong_arity.clone(),
        &mut locs,
        &mut descs,
        &names,
        3,
        &mut exc,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(out, wrong_arity, "nargs != 2 must block fusion");
}

// ── LoadNone & bool LoadConst LICM ────────────────────────────────────────────

#[test]
fn licm_hoists_temp_load_none_and_preserves_header_lineno() {
    let insns = vec![
        Insn::ForIter(0, 0, 3), // [0] header (line 10)
        Insn::LoadNone(5),      // [1] temp LoadNone (line 11) -> hoist!
        Insn::GetSlice(1, 2, 3),
        Insn::Jump(-4),
        Insn::Return(1),
    ];
    let mut locs = SourceLocs {
        linenos: vec![10, 11, 11, 11, 12],
        cols: vec![EMPTY_CARET_SPAN; 5],
    };
    let out = pass_licm(insns, &mut locs, &[], 3, &mut BytecodeCtx::new());
    assert!(
        matches!(out[0], Insn::LoadNone(5)),
        "expected LoadNone(5) hoisted before loop header; got {out:?}"
    );
    assert!(
        matches!(out[1], Insn::ForIter(0, 0, _)),
        "expected ForIter at pc 1 after hoisting; got {out:?}"
    );
    assert_eq!(
        locs.line_at(0),
        10,
        "hoisted LoadNone must inherit loop header line 10, not interior line 11"
    );
}

#[test]
fn licm_s3_refuses_hoisting_loop_entry_live_load_none_or_named_local() {
    // S3 negative 1: temp r5 is live at loop entry (read after zero-trip exit).
    let insns_live = vec![
        Insn::LoadConst(5, 0),  // pre-loop value in r5
        Insn::ForIter(0, 0, 2), // [1] header -> exits to [4]
        Insn::LoadNone(5),      // [2] would clobber r5 on 0-trip if hoisted!
        Insn::Jump(-3),         // [3] -> [1]
        Insn::Return(5),        // [4] reads r5 on exit!
    ];
    let out_live = pass_licm(
        insns_live.clone(),
        &mut SourceLocs::empty(),
        &[],
        3,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_live, insns_live,
        "loop-entry live temp LoadNone must NOT be hoisted"
    );

    // S3 negative 2: named local r1 (< num_locals=3) must NOT be hoisted.
    let insns_local = vec![
        Insn::ForIter(0, 0, 2),
        Insn::LoadNone(1),
        Insn::Jump(-3),
        Insn::Return(1),
    ];
    let out_local = pass_licm(
        insns_local.clone(),
        &mut SourceLocs::empty(),
        &[],
        3,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_local, insns_local,
        "named-local LoadNone must NOT be hoisted"
    );
}

#[test]
fn licm_hoists_slice_load_none_out_of_for_loop() {
    let code = compile_inner_fn(
        "def f(b, n):\n    out = b\n    for i in range(n):\n        out = b[1:5]\n    return out\n",
    );
    validate_bytecode_invariants(&code).expect("bytecode invariants must hold");
    let header_pc = code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::ForIter(..)))
        .expect("expected ForIter header");
    let back_pc = code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::ForIterBack(..) | Insn::Jump(_)))
        .expect("expected loop back-edge");
    assert!(
        code.insns[..header_pc]
            .iter()
            .any(|i| matches!(i, Insn::LoadNone(_))),
        "expected LoadNone hoisted before ForIter header; got {:?}",
        code.insns
    );
    assert!(
        !code.insns[header_pc..=back_pc]
            .iter()
            .any(|i| matches!(i, Insn::LoadNone(_))),
        "expected zero LoadNone inside loop body; got {:?}",
        code.insns
    );
}

#[test]
fn licm_hoists_bool_load_const_out_of_for_loop() {
    let code = compile_inner_fn(
        "def f(d, n):\n    for i in range(n):\n        d[i] = d.get(i, True)\n    return d\n",
    );
    validate_bytecode_invariants(&code).expect("bytecode invariants must hold");
    let header_pc = code
        .insns
        .iter()
        .position(|i| matches!(i, Insn::ForIter(..)))
        .expect("expected ForIter header");
    assert!(
        code.insns[..header_pc].iter().any(|i| {
            matches!(
                i,
                Insn::LoadConst(_, idx)
                    if code.consts.get(*idx as usize).is_some_and(|v| v.is_bool())
            )
        }),
        "expected bool LoadConst hoisted before ForIter header; got {:?}",
        code.insns
    );
}

// ── CallGlobalUnary UNARY_BUILTIN_SET ─────────────────────────────────────────

#[test]
fn builtin_call_fusion_fuses_global_set() {
    let code = compile_inner_fn(
        "def f(xs, n):\n    s = None\n    for i in range(n):\n        s = set(xs)\n    return s\n",
    );
    validate_bytecode_invariants(&code).expect("bytecode invariants must hold");
    assert!(
        code.insns.iter().any(|i| matches!(
            i,
            Insn::CallGlobalUnary {
                expected_tag: Insn::UNARY_BUILTIN_SET,
                ..
            }
        )),
        "expected CallGlobalUnary(UNARY_BUILTIN_SET); got {:?}",
        code.insns
    );
    assert!(
        code.insns
            .iter()
            .any(|i| matches!(i, Insn::ForIterBack(..))),
        "expected enclosing for-loop to rotate to ForIterBack; got {:?}",
        code.insns
    );
}
