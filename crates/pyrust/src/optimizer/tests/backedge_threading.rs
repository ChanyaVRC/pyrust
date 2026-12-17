use super::*;

use crate::ast::BinaryOp;

// ── pass_thread_loop_exit_backedges: bottom break ───────────────────────────

#[test]
fn bottom_break_threads_the_exit_test_into_the_back_edge() {
    // while True: i += 1; if i >= c: break
    let insns = vec![
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, 1),
        Insn::ReturnNone,
        Insn::Jump(-4),
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new()),
        vec![
            Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
            Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, -2),
            Insn::ReturnNone,
        ]
    );
}

#[test]
fn bottom_break_threads_a_forward_jump_exit() {
    let insns = vec![
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, 1),
        Insn::Jump(1),
        Insn::Jump(-4),
        Insn::Return(0),
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new()),
        vec![
            Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
            Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -2),
            Insn::Jump(0),
            Insn::Return(0),
        ]
    );
}

#[test]
fn bottom_break_keeps_a_back_edge_other_jumps_land_on() {
    // The first branch also targets the `Jump` at index 4, so it must survive
    // even though the second branch is threaded straight to the loop head.
    let insns = vec![
        Insn::CmpJumpIfFalse(1, BinaryOp::Eq, 2, 3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, 1),
        Insn::ReturnNone,
        Insn::Jump(-5),
    ];
    let mut expected = insns.clone();
    expected[2] = Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, -3);
    assert_eq!(
        pass_thread_loop_exit_backedges(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new()),
        expected
    );
}

#[test]
fn bottom_break_threads_through_a_multi_instruction_exit_block() {
    // while True: i += 1; if i >= n: <two-insn exit block>
    let insns = vec![
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfFalse(0, BinaryOp::Ge, 1, 2),
        Insn::LoadConst(2, 0),
        Insn::Return(2),
        Insn::Jump(-5),
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new()),
        vec![
            Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
            Insn::CmpJumpIfFalse(0, BinaryOp::Ge, 1, -2),
            Insn::LoadConst(2, 0),
            Insn::Return(2),
        ]
    );
}

#[test]
fn bottom_break_leaves_header_style_loops_to_loop_inversion() {
    // while i < n: i += 1; if i == c: return — the header test exits past the
    // back-edge, so `pass_loop_inversion` needs the unconditional `Jump`.
    let insns = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 4),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfFalse(0, BinaryOp::Eq, 2, 1),
        Insn::Return(0),
        Insn::Jump(-5),
        Insn::ReturnNone,
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(
            insns.clone(),
            &mut SourceLocs::empty(),
            &mut BytecodeCtx::new()
        ),
        insns
    );
}

#[test]
fn bottom_break_only_touches_comparison_fused_jumps() {
    // Truthiness tests keep their structural identity for source-line recovery.
    let insns = vec![
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::JumpIfFalse(1, 1),
        Insn::ReturnNone,
        Insn::Jump(-4),
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(
            insns.clone(),
            &mut SourceLocs::empty(),
            &mut BytecodeCtx::new()
        ),
        insns
    );
}

#[test]
fn bottom_break_requires_a_strictly_earlier_loop_head() {
    // `while not c: pass` spins on the test itself; leave it alone.
    let insns = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 1),
        Insn::ReturnNone,
        Insn::Jump(-3),
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(
            insns.clone(),
            &mut SourceLocs::empty(),
            &mut BytecodeCtx::new()
        ),
        insns
    );
}

#[test]
fn bottom_break_threads_inside_a_balanced_try_region() {
    // try: while True: i += 1; if i >= c: break
    let insns = vec![
        Insn::SetupExcept(5),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, 1),
        Insn::ReturnNone,
        Insn::Jump(-4),
        Insn::PopExcept,
        Insn::ReturnNone,
    ];
    let out =
        pass_thread_loop_exit_backedges(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new());
    assert_eq!(out.len(), 6, "the back-edge Jump is dropped: {out:?}");
    assert_eq!(out[2], Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, -2));
}

#[test]
fn bottom_break_is_skipped_when_handler_stacks_conflict() {
    // The back-edge re-enters the loop head under a deeper handler stack than
    // the head was first reached with: no single exception table can describe
    // it, so the pass must leave the stream untouched.
    let insns = vec![
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SetupExcept(3),
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, 1),
        Insn::ReturnNone,
        Insn::Jump(-5),
        Insn::ReturnNone,
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(
            insns.clone(),
            &mut SourceLocs::empty(),
            &mut BytecodeCtx::new()
        ),
        insns
    );
}

#[test]
fn bottom_break_inverts_a_test_that_skips_over_the_back_edge() {
    // while True: i += 1; if i >= c: break   (the exit laid out after the loop)
    let insns = vec![
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Ge, 0, 1),
        Insn::Jump(-3),
        Insn::ReturnNone,
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new()),
        vec![
            Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
            Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, -2),
            Insn::ReturnNone,
        ]
    );
}

#[test]
fn bottom_break_past_another_exit_block_retargets_the_back_edge_jump() {
    // while True: i += 1; if a > c: a = -a; break; if i >= c: break
    // The earlier exit block sits between the back-edge and the final exit.
    let insns = vec![
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(1, BinaryOp::Gt, 0, 2),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Ge, 1, 2),
        Insn::Jump(-4),
        Insn::UnaryOp(1, crate::ast::UnaryOp::Neg, 1),
        Insn::ReturnNone,
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new()),
        vec![
            Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
            Insn::CmpJumpIfTrueConst(1, BinaryOp::Gt, 0, 2),
            Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 1, -3),
            Insn::Jump(1),
            Insn::UnaryOp(1, crate::ast::UnaryOp::Neg, 1),
            Insn::ReturnNone,
        ]
    );
}

#[test]
fn skipped_back_edge_that_other_jumps_reach_is_kept() {
    // The `continue`-style jump at index 1 also lands on the back-edge `Jump`,
    // so it cannot be dropped and the skipping test stays as it is.
    let insns = vec![
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::JumpIfTrue(1, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Ge, 0, 1),
        Insn::Jump(-5),
        Insn::ReturnNone,
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(
            insns.clone(),
            &mut SourceLocs::empty(),
            &mut BytecodeCtx::new()
        ),
        insns
    );
}

#[test]
fn skipped_back_edge_of_a_header_style_loop_is_left_to_loop_inversion() {
    // `while c0: …; if c: break` keeps its unconditional back-edge for
    // `pass_loop_inversion`.
    let insns = vec![
        Insn::CmpJumpIfFalse(1, BinaryOp::Lt, 2, 3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Ge, 0, 1),
        Insn::Jump(-4),
        Insn::ReturnNone,
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(
            insns.clone(),
            &mut SourceLocs::empty(),
            &mut BytecodeCtx::new()
        ),
        insns
    );
}

// ── pass_thread_loop_exit_backedges: top break ──────────────────────────────

#[test]
fn top_break_rotates_into_the_inverted_loop_shape() {
    // while True: if i >= n: break; i += 1
    let insns = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Ge, 1, 1),
        Insn::Return(0),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::Jump(-4),
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new()),
        vec![
            Insn::CmpJumpIfTrue(0, BinaryOp::Ge, 1, 2),
            Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
            Insn::CmpJumpIfFalse(0, BinaryOp::Ge, 1, -2),
            Insn::Return(0),
        ]
    );
}

#[test]
fn top_break_rotation_retargets_a_forward_jump_exit_and_inner_jumps() {
    // [0] test  [1] Jump(→5)  [2] body  [3] skip → the back-edge  [4] Jump(→0)
    let insns = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, 1),
        Insn::Jump(3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfFalse(2, BinaryOp::Eq, 3, 0),
        Insn::Jump(-5),
        Insn::Return(0),
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new()),
        vec![
            Insn::CmpJumpIfTrueConst(0, BinaryOp::Ge, 0, 3),
            Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
            Insn::CmpJumpIfFalse(2, BinaryOp::Eq, 3, 0),
            Insn::CmpJumpIfFalseConst(0, BinaryOp::Ge, 0, -3),
            // The relocated exit still reaches the old fallthrough block.
            Insn::Jump(0),
            Insn::Return(0),
        ]
    );
}

#[test]
fn top_break_rotation_only_touches_comparison_fused_jumps() {
    let insns = vec![
        Insn::JumpIfFalse(1, 1),
        Insn::ReturnNone,
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::Jump(-4),
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(
            insns.clone(),
            &mut SourceLocs::empty(),
            &mut BytecodeCtx::new()
        ),
        insns
    );
}

#[test]
fn top_break_rotation_needs_a_body() {
    let insns = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Ge, 1, 1),
        Insn::ReturnNone,
        Insn::Jump(-3),
    ];
    assert_eq!(
        pass_thread_loop_exit_backedges(
            insns.clone(),
            &mut SourceLocs::empty(),
            &mut BytecodeCtx::new()
        ),
        insns
    );
}

// ── end to end ──────────────────────────────────────────────────────────────

fn count_where(insns: &[Insn], pred: impl Fn(&Insn) -> bool) -> usize {
    insns.iter().filter(|insn| pred(insn)).count()
}

#[test]
fn function_bottom_break_loop_closes_on_a_conditional_back_edge() {
    let code = compile_fn(
        "def f(n):\n    i = 0\n    while True:\n        i += 1\n        if i >= n:\n            break\n    return i\n",
    );
    let optimized = optimize(code);
    let inner = &optimized.fn_protos[0].code.insns;
    assert!(
        inner.windows(2).any(|w| matches!(
            (&w[0], &w[1]),
            (Insn::BinOpImm(..), Insn::CmpJumpIfFalse(.., k)) if *k < 0
        )),
        "the body closes on the conditional back-edge itself: {inner:?}"
    );
}

#[test]
fn function_top_break_loop_closes_on_a_conditional_back_edge() {
    let code = compile_fn(
        "def f(n):\n    i = 0\n    while True:\n        if i >= n:\n            break\n        i += 1\n    return i\n",
    );
    let optimized = optimize(code);
    let inner = &optimized.fn_protos[0].code.insns;
    assert!(
        inner.windows(3).any(|w| matches!(
            (&w[0], &w[1], &w[2]),
            (
                Insn::CmpJumpIfTrue(.., hk),
                Insn::BinOpImm(..),
                Insn::CmpJumpIfFalse(.., bk)
            ) if *hk > 0 && *bk < 0
        )),
        "the top-break loop is rotated into an inverted loop: {inner:?}"
    );
}

fn assert_module_loop_is_versioned(src: &str) {
    let optimized = optimize(compile_fn(src));
    let insns = &optimized.insns;
    assert!(
        count_where(insns, |i| matches!(i, Insn::JumpIfNotInt(..))) >= 2,
        "the loop needs entry guards for `i` and `total`: {insns:?}"
    );
    assert!(
        insns.iter().any(|insn| matches!(
            insn,
            Insn::CountCmpJumpTrue(..) | Insn::CountCmpJumpFalse(..)
        )),
        "the fast copy fuses its counted back-edge: {insns:?}"
    );
}

#[test]
fn module_bottom_break_loop_reaches_int_loop_versioning() {
    assert_module_loop_is_versioned(
        "i = 0\ntotal = 0\nwhile True:\n    total += i\n    i += 1\n    if i >= 1000:\n        break\n",
    );
}

#[test]
fn module_top_break_loop_reaches_int_loop_versioning() {
    assert_module_loop_is_versioned(
        "i = 0\ntotal = 0\nwhile True:\n    if i >= 1000:\n        break\n    total += i\n    i += 1\n",
    );
}

#[test]
fn for_loop_with_a_trailing_break_keeps_its_range_back_edge() {
    // `for` headers need their unconditional back-edge for the ForIter shape.
    let code = compile_fn(
        "total = 0\nfor i in range(100):\n    total += i\n    if total > 50:\n        break\n",
    );
    let optimized = optimize(code);
    assert!(
        optimized
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::ForIter(..))),
        "{:?}",
        optimized.insns
    );
    // The unconditional back-edge survives until `pass_rotate_for_loops`
    // turns it into the loop's bottom `ForIterBack` (#3680).
    assert!(
        optimized
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::ForIterBack(_, _, k) if *k < 0)),
        "the ForIter loop keeps its back-edge, rotated to `ForIterBack`: {:?}",
        optimized.insns
    );
}

// ── loop-aware block layout (#3723): exits laid out after the loop ──────────

#[test]
fn module_top_break_loop_with_a_tail_reaches_int_loop_versioning() {
    // The code after the loop used to sit between the header test and the
    // body, so neither loop inversion nor versioning recognised the loop.
    assert_module_loop_is_versioned(
        "i = 0\ntotal = 0\nwhile True:\n    if i >= 1000:\n        break\n    total += i\n    i += 1\nassert total == 499500\nprint(total, i)\n",
    );
}

#[test]
fn module_count_down_loop_with_a_tail_is_versioned() {
    // `test_while_true`: a decrementing counter tested with `==`.
    let optimized = optimize(compile_fn(
        "n = 1000\nacc = 0\nwhile True:\n    if n == 0:\n        break\n    acc += n\n    n -= 1\nassert acc == 500500\nprint(acc)\n",
    ));
    let insns = &optimized.insns;
    assert!(
        count_where(insns, |i| matches!(i, Insn::JumpIfNotInt(..))) >= 2,
        "the loop needs entry guards for `n` and `acc`: {insns:?}"
    );
    assert!(
        insns.iter().any(|insn| matches!(
            insn,
            Insn::CmpJumpIfFalseConst(_, BinaryOp::Eq, _, k) if *k < 0
        )),
        "the loop closes on its inverted `n == 0` test: {insns:?}"
    );
}

#[test]
fn function_top_break_loop_with_a_tail_closes_on_a_conditional_back_edge() {
    let code = compile_fn(
        "def f(n):\n    i = 0\n    out = []\n    while True:\n        if i >= n:\n            break\n        i += 1\n    out.append(i)\n    out.append(-i)\n    return out\n",
    );
    let optimized = optimize(code);
    let inner = &optimized.fn_protos[0].code.insns;
    assert!(
        inner.windows(3).any(|w| matches!(
            (&w[0], &w[1], &w[2]),
            (
                Insn::CmpJumpIfTrue(.., hk),
                Insn::BinOpImm(..),
                Insn::CmpJumpIfFalse(.., bk)
            ) if *hk > 0 && *bk < 0
        )),
        "the top-break loop is inverted despite its multi-statement tail: {inner:?}"
    );
}

/// Compile `src` the way the interpreter does, with real per-statement lines.
fn compile_with_source_lines(src: &str) -> FnCode {
    use crate::interpreter::{Interpreter, collect_local_names};
    use std::collections::HashSet;
    let (stmts, linenos) = Interpreter::parse_source_to_stmts_with_linenos(src).unwrap();
    let empty: HashSet<String> = HashSet::new();
    let names = collect_local_names(&[], &stmts, &empty, &empty);
    let local_index = std::rc::Rc::new(
        (0u32..)
            .zip(names.iter())
            .map(|(i, n)| (n.clone(), i))
            .collect(),
    );
    crate::compiler::compile_script_with_linenos(&stmts, local_index, false, &linenos, "<test>")
        .unwrap()
}

#[test]
fn inverted_loop_test_keeps_its_line_ahead_of_a_same_operator_tail() {
    // The back-edge copy of `n == 0` must not take the line of the later
    // `acc == 5` comparison, which uses the same operator.
    let code = optimize(compile_with_source_lines(
        "def f(n):\n    acc = 0\n    while True:\n        if n == 0:\n            break\n        acc += n\n        n -= 1\n    assert acc == 5\n    return acc\n",
    ));
    let proto = &code.fn_protos[0].code;
    let eq_test_on = |pc: usize, reg: u32| {
        matches!(
            proto.insns[pc],
            Insn::CmpJumpIfFalseConst(r, BinaryOp::Eq, ..)
                | Insn::CmpJumpIfTrueConst(r, BinaryOp::Eq, ..) if r == reg
        )
    };
    let header = (0..proto.insns.len())
        .find(|&pc| eq_test_on(pc, 0))
        .expect("the `n == 0` header test");
    let back = (header + 1..proto.insns.len())
        .find(|&pc| {
            eq_test_on(pc, 0)
                && crate::mir::insn_info::jump_offset(&proto.insns[pc])
                    .is_some_and(|k| pc as i64 + 1 + i64::from(k) == header as i64 + 1)
        })
        .unwrap_or_else(|| panic!("the loop is inverted: {:?}", proto.insns));
    let tail = (0..proto.insns.len())
        .find(|&pc| eq_test_on(pc, 1))
        .expect("the `acc == 5` test");
    assert_eq!(proto.line_at(header), 4);
    assert_eq!(proto.line_at(back), 4, "{:?}", proto.insns);
    assert_eq!(proto.line_at(tail), 8, "{:?}", proto.insns);
}
