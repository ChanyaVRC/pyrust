use super::*;
use crate::ast::BinaryOp;

fn assert_fn_code_bit_identical(label: &str, cached: &FnCode, uncached: &FnCode) {
    assert_eq!(cached.insns, uncached.insns, "{label}: insns diverged");
    assert_eq!(
        cached.lineno_table, uncached.lineno_table,
        "{label}: lineno_table diverged"
    );
    assert_eq!(
        cached.col_table, uncached.col_table,
        "{label}: col_table diverged"
    );
    assert_eq!(
        cached.exc_table, uncached.exc_table,
        "{label}: exc_table diverged"
    );
    assert_eq!(
        cached.has_exc_handlers, uncached.has_exc_handlers,
        "{label}: has_exc_handlers diverged"
    );
    assert_eq!(
        cached.num_regs, uncached.num_regs,
        "{label}: num_regs diverged"
    );
    assert_eq!(cached.descs, uncached.descs, "{label}: descs diverged");
    assert_eq!(
        cached.consts.len(),
        uncached.consts.len(),
        "{label}: consts len diverged"
    );
    assert_eq!(
        cached.fn_protos.len(),
        uncached.fn_protos.len(),
        "{label}: fn_protos len diverged"
    );
    for (idx, (cp, up)) in cached
        .fn_protos
        .iter()
        .zip(uncached.fn_protos.iter())
        .enumerate()
    {
        assert_fn_code_bit_identical(&format!("{label}::proto[{idx}]"), &cp.code, &up.code);
    }
}

fn compile_with_lines(src: &str) -> FnCode {
    let lines: Vec<u32> = (1..=src.lines().count() as u32).collect();
    compile_script_with_linenos_for_test(src, &lines)
}

#[test]
fn p2d_cached_vs_uncached_bit_for_bit_equivalence() {
    let cases: &[(&str, &str)] = &[
        ("trivial_def", "def f(x):\n    return x\n"),
        (
            "straight_line_const_and_tuple",
            "def f(x):\n    t = (1, 2, 3)\n    s = 'Hi'.casefold()\n    y = x + 1\n    z = y * 2\n    return (t, s, z)\n",
        ),
        (
            "branching_cross_jump_and_not_invert",
            "def f(a, b):\n    if not (a == b):\n        r = a + 1\n        return r\n    elif a < 0:\n        r = a + 1\n        return r\n    else:\n        r = b + 2\n        return r\n",
        ),
        (
            "const_branch_and_concat",
            "def f(x):\n    if 'Hi'.casefold() == 'hi':\n        s = 'a' + 'b' + 'c'\n    else:\n        s = 'z'\n    return s\n",
        ),
        (
            "while_loop_licm_inversion_versioning",
            "def f(n):\n    total = 0\n    i = 0\n    while i < n:\n        total += i + 10\n        i += 1\n    return total\n",
        ),
        (
            "while_true_top_and_bottom_break",
            "def f(n):\n    i = 0\n    s = 0\n    while True:\n        if i >= n:\n            break\n        s += i\n        i += 1\n    j = 0\n    while True:\n        s += j\n        j += 1\n        if j >= n:\n            break\n    return s\n",
        ),
        (
            "for_range_and_len_builtin_fusion",
            "def f(xs):\n    total = 0\n    for i in range(len(xs)):\n        v = xs[i]\n        if type(v) is int:\n            total += abs(v)\n        elif isinstance(v, (float, bool)):\n            total += 1\n    return total\n",
        ),
        (
            "try_except_nested_and_loop",
            "def f(xs):\n    acc = 0\n    for x in xs:\n        try:\n            if type(x) is not int:\n                raise ValueError('bad')\n            acc += abs(x)\n        except ValueError:\n            acc -= 1\n        except TypeError:\n            acc -= 1\n    return acc\n",
        ),
        (
            "pre_diamond_and_leaf_inline",
            "def add2(a, b):\n    return a + b\ndef f(flag):\n    a = 10\n    b = 20\n    if flag:\n        x = a + b\n    else:\n        y = 3\n    z = a + b\n    return add2(z, a)\n",
        ),
    ];

    for (name, src) in cases {
        let raw = compile_with_lines(src);
        let mut cached_ctx = BytecodeCtx::new();
        let cached = optimize_fn_code_with_ctx(raw.clone(), &mut cached_ctx);
        let mut uncached_ctx = BytecodeCtx::new_uncached();
        let uncached = optimize_fn_code_with_ctx(raw, &mut uncached_ctx);

        assert_fn_code_bit_identical(name, &cached, &uncached);
        assert!(
            crate::bytecode::validate::validate_bytecode_invariants(&cached).is_ok(),
            "{name}: bytecode invariant violation"
        );
    }
}

#[test]
fn p2d_rebuild_count_reduction() {
    // 1. Trivial function body: at most 1 CFG rebuild (down from 14+).
    let trivial_mod = compile_with_lines("def f(x):\n    return x\n");
    let trivial_fn = (*trivial_mod.fn_protos[0].code).clone();
    let mut cached_trivial = BytecodeCtx::new();
    let mut uncached_trivial = BytecodeCtx::new_uncached();
    let out_c = optimize_fn_code_with_ctx(trivial_fn.clone(), &mut cached_trivial);
    let out_u = optimize_fn_code_with_ctx(trivial_fn, &mut uncached_trivial);
    assert_fn_code_bit_identical("trivial_rebuild", &out_c, &out_u);
    assert!(
        cached_trivial.cfg_rebuilds <= 1,
        "expected <= 1 CFG rebuild on trivial function, got {}",
        cached_trivial.cfg_rebuilds
    );
    assert!(
        cached_trivial.cfg_rebuilds < uncached_trivial.cfg_rebuilds,
        "expected cached rebuilds ({}) < uncached ({})",
        cached_trivial.cfg_rebuilds,
        uncached_trivial.cfg_rebuilds
    );

    // 2. Branching function: typical 1-4 cached rebuilds vs 10+ uncached queries.
    let branch_mod = compile_with_lines(
        "def f(a, b, c):\n\
         \x20   if a > 0:\n\
         \x20       x = b + 1\n\
         \x20   elif c > 0:\n\
         \x20       x = b + 2\n\
         \x20   else:\n\
         \x20       x = b + 3\n\
         \x20   return x\n",
    );
    let branch_fn = (*branch_mod.fn_protos[0].code).clone();
    let mut cached_branch = BytecodeCtx::new();
    let mut uncached_branch = BytecodeCtx::new_uncached();
    let out_c = optimize_fn_code_with_ctx(branch_fn.clone(), &mut cached_branch);
    let out_u = optimize_fn_code_with_ctx(branch_fn, &mut uncached_branch);
    assert_fn_code_bit_identical("branch_rebuild", &out_c, &out_u);
    assert!(
        cached_branch.cfg_rebuilds <= 5,
        "expected <= 5 CFG rebuilds on branching function, got {}",
        cached_branch.cfg_rebuilds
    );
    assert!(
        uncached_branch.cfg_rebuilds >= 10,
        "expected >= 10 uncached CFG queries on branching function, got {}",
        uncached_branch.cfg_rebuilds
    );
    assert!(
        cached_branch.cfg_rebuilds < uncached_branch.cfg_rebuilds,
        "cached ({}) should strictly beat uncached ({})",
        cached_branch.cfg_rebuilds,
        uncached_branch.cfg_rebuilds
    );

    // 3. Try/except function: handler_stacks should be reused lazily.
    let exc_mod = compile_with_lines(
        "def f(x):\n\
         \x20   try:\n\
         \x20       if x > 0:\n\
         \x20           return x + 1\n\
         \x20       return x + 2\n\
         \x20   except ValueError:\n\
         \x20       return 0\n",
    );
    let exc_fn = (*exc_mod.fn_protos[0].code).clone();
    let mut cached_exc = BytecodeCtx::new();
    let mut uncached_exc = BytecodeCtx::new_uncached();
    let out_c = optimize_fn_code_with_ctx(exc_fn.clone(), &mut cached_exc);
    let out_u = optimize_fn_code_with_ctx(exc_fn, &mut uncached_exc);
    assert_fn_code_bit_identical("exc_rebuild", &out_c, &out_u);
    assert!(
        cached_exc.handler_stack_rebuilds < uncached_exc.handler_stack_rebuilds,
        "expected handler_stack_rebuilds cached ({}) < uncached ({})",
        cached_exc.handler_stack_rebuilds,
        uncached_exc.handler_stack_rebuilds
    );
}

#[test]
fn p2d_ctx_flags_and_inline_to_heap_reset() {
    let mut ctx = BytecodeCtx::new();
    // Small stream with SetupExcept, MatchExcept, back-edge, and 2 terminators.
    let small = vec![
        Insn::SetupExcept(3),
        Insn::JumpIfFalse(0, 1),
        Insn::Return(0),
        Insn::PopExcept,
        Insn::MatchExcept(1, 1),
        Insn::Jump(-6),
        Insn::ReturnNone,
    ];
    assert!(ctx.has_setup_except(&small));
    assert!(ctx.has_except(&small));
    assert!(ctx.has_back_edges(&small));
    assert!(ctx.has_uncond_back_edge(&small));
    assert!(ctx.has_multi_block(&small));
    assert_eq!(ctx.terminator_count(&small), 2);
    assert!(ctx.is_jump_target(&small)[0]); // backward Jump(-6) at pc 5 -> target 0
    assert!(ctx.is_jump_target(&small)[4]); // SetupExcept(3) at pc 0 -> target 4
    assert_eq!(ctx.cfg_rebuilds, 1);
    ctx.debug_assert_consistent(&small, "small");

    // Invalidate and grow past InlineBoolBuf's 128-slot inline capacity, then
    // shrink back below 128 to exercise Heap buffer reuse cleanly.
    ctx.invalidate_cfg();
    let mut big = vec![Insn::LoadNone(0); 180];
    big.push(Insn::ReturnNone);
    assert!(!ctx.has_multi_block(&big));
    assert!(!ctx.has_back_edges(&big));
    assert!(!ctx.has_except(&big));
    assert_eq!(ctx.terminator_count(&big), 1);
    assert_eq!(ctx.cfg_rebuilds, 2);
    ctx.debug_assert_consistent(&big, "big");

    ctx.invalidate_cfg();
    let tiny = vec![Insn::ReturnNone];
    assert!(!ctx.has_multi_block(&tiny));
    assert_eq!(ctx.terminator_count(&tiny), 1);
    assert_eq!(ctx.cfg_rebuilds, 3);
    ctx.debug_assert_consistent(&tiny, "tiny");
}

#[test]
fn p2d_shared_fusion_common_escaping_temp_and_exc_compaction() {
    let type_sym = pyrust_core::Symbol::from("type");
    let int_sym = pyrust_core::Symbol::from("int");
    let abs_sym = pyrust_core::Symbol::from("abs");
    let names = vec![type_sym, int_sym, abs_sym];

    // 1. Escaping temp (read at entry before definition) unconditionally
    //    overwritten right after the candidate:
    //    - `pass_type_is_fusion` MUST NOT fuse (allow_escaping_overwrite = None).
    let type_is_insns = vec![
        Insn::Move(0, 3), // read temp 3 before def -> temp 3 escapes
        Insn::LoadGlobal(2, 0),
        Insn::Move(3, 0),
        Insn::Call(2, 1),
        Insn::LoadGlobal(4, 1),
        Insn::BinOp(2, 2, BinaryOp::Is, 4),
        Insn::LoadNone(3), // unconditional overwrite of temp 3
        Insn::Return(2),
    ];
    let mut locs = SourceLocs {
        linenos: vec![1; type_is_insns.len()],
        cols: vec![(1, 0, 1, 5); type_is_insns.len()],
    };
    let mut exc_table = vec![EXC_NO_HANDLER; type_is_insns.len()];
    let mut ctx = BytecodeCtx::new();
    let out_ti = pass_type_is_fusion(
        type_is_insns.clone(),
        &mut locs,
        &[],
        &names,
        2,
        &mut exc_table,
        &mut ctx,
    );
    assert_eq!(
        out_ti, type_is_insns,
        "type_is_fusion must preserve conservative escaping-temp rejection"
    );

    // 2. Same escaping-temp overwrite pattern for `pass_builtin_call_fusion`:
    //    MUST fuse (allow_escaping_overwrite = Some(exc_table)) AND remap
    //    `exc_table` handler PCs + `SourceLocs` in lockstep via
    //    `compact_with_locs_and_exc_table`.
    let call_col = (2, 4, 2, 10);
    let builtin_insns = vec![
        Insn::Move(0, 3),       // pc 0: read temp 3 before def -> temp 3 escapes
        Insn::LoadGlobal(2, 2), // pc 1: abs (line 2, handler pc 5)
        Insn::Move(3, 0),       // pc 2: arg -> reg 3 (line 2, handler pc 5)
        Insn::Call(2, 1),       // pc 3: abs(x) (line 2, handler pc 5)
        Insn::LoadNone(3),      // pc 4: unconditional overwrite of escaping temp 3
        Insn::Return(2),        // pc 5: handler target
    ];
    let mut b_locs = SourceLocs {
        linenos: vec![1, 2, 2, 2, 3, 4],
        cols: vec![
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            call_col,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
        ],
    };
    let mut b_exc = vec![EXC_NO_HANDLER, 5, 5, 5, EXC_NO_HANDLER, EXC_NO_HANDLER];
    let mut b_ctx = BytecodeCtx::new();
    let out_bc = pass_builtin_call_fusion(
        builtin_insns,
        &mut b_locs,
        &mut Vec::new(),
        &names,
        2,
        &mut b_exc,
        &mut b_ctx,
    );
    // 2 instructions removed (pc 1 & 2) -> length 4; handler PC 5 remaps to 3.
    assert_eq!(out_bc.len(), 4);
    assert!(matches!(
        out_bc[1],
        Insn::CallGlobalUnary {
            dst: 2,
            arg: 0,
            name_idx: 2,
            expected_tag: Insn::UNARY_BUILTIN_ABS,
        }
    ));
    assert_eq!(
        b_exc,
        vec![EXC_NO_HANDLER, 3, EXC_NO_HANDLER, EXC_NO_HANDLER]
    );
    assert_eq!(b_locs.linenos, vec![1, 2, 3, 4]);
    assert_eq!(b_locs.cols[1], call_col);
    b_ctx.debug_assert_consistent(&out_bc, "pass_builtin_call_fusion");
}
