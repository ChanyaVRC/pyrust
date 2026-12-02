use super::*;

use crate::ast::{BinaryOp, CaretSpan};

// ── pass_rotate_for_loops (#3680) ───────────────────────────────────────────

/// `GetIter; h: ForIter(->exit); body; b: Jump(->h); exit: ReturnNone`.
fn simple_for_loop() -> Vec<Insn> {
    vec![
        Insn::GetIter(0, 0),
        Insn::ForIter(1, 0, 2),
        Insn::BinOp(2, 2, BinaryOp::Add, 1),
        Insn::Jump(-3),
        Insn::ReturnNone,
    ]
}

fn rotate(mut insns: Vec<Insn>, exc_table: &[u32]) -> (Vec<Insn>, Vec<u32>, Vec<CaretSpan>) {
    let n = insns.len();
    let mut lines: Vec<u32> = (0..n as u32).map(|pc| 10 + pc).collect();
    let mut cols: Vec<CaretSpan> = (0..n as u32).map(|pc| (pc, pc, pc + 1, pc + 1)).collect();
    pass_rotate_for_loops(&mut insns, exc_table, &mut lines, &mut cols);
    (insns, lines, cols)
}

#[test]
fn back_edge_jump_becomes_for_iter_back_to_body_start() {
    let (insns, lines, cols) = rotate(simple_for_loop(), &[]);
    assert_eq!(
        insns,
        vec![
            Insn::GetIter(0, 0),
            Insn::ForIter(1, 0, 2),
            Insn::BinOp(2, 2, BinaryOp::Add, 1),
            // Loops to pc 2 (the body start), falls through to the exit.
            Insn::ForIterBack(1, 0, -2),
            Insn::ReturnNone,
        ]
    );
    // The back-edge takes over the header's line and caret span.
    assert_eq!(lines[3], lines[1]);
    assert_eq!(cols[3], cols[1]);
    // Every other entry is untouched.
    assert_eq!(lines[2], 12);
    assert_eq!(lines[4], 14);
}

#[test]
fn empty_body_loop_rotates_onto_itself() {
    // `for x in xs: pass`
    let (insns, ..) = rotate(
        vec![
            Insn::GetIter(0, 0),
            Insn::ForIter(1, 0, 1),
            Insn::Jump(-2),
            Insn::ReturnNone,
        ],
        &[],
    );
    assert_eq!(insns[2], Insn::ForIterBack(1, 0, -1));
}

#[test]
fn nested_loops_both_rotate() {
    // for a in xs: for b in ys: body
    let (insns, ..) = rotate(
        vec![
            Insn::GetIter(0, 0),
            Insn::ForIter(1, 0, 5),
            Insn::GetIter(1, 2),
            Insn::ForIter(3, 1, 2),
            Insn::BinOp(4, 4, BinaryOp::Add, 3),
            Insn::Jump(-3),
            Insn::Jump(-6),
            Insn::ReturnNone,
        ],
        &[],
    );
    assert_eq!(insns[5], Insn::ForIterBack(3, 1, -2));
    assert_eq!(insns[6], Insn::ForIterBack(1, 0, -5));
}

#[test]
fn continue_jumps_keep_targeting_the_header() {
    // for x in xs: if c: continue; body
    let (insns, ..) = rotate(
        vec![
            Insn::GetIter(0, 0),
            Insn::ForIter(1, 0, 3),
            Insn::JumpIfTrue(2, -2),
            Insn::BinOp(2, 2, BinaryOp::Add, 1),
            Insn::Jump(-4),
            Insn::ReturnNone,
        ],
        &[],
    );
    assert_eq!(insns[2], Insn::JumpIfTrue(2, -2));
    assert_eq!(insns[4], Insn::ForIterBack(1, 0, -3));
}

#[test]
fn header_exiting_elsewhere_is_not_rotated() {
    // The header exits past an `else` block, not to the back-edge's
    // fall-through: a `ForIterBack` there would fall into the wrong pc.
    let insns = vec![
        Insn::GetIter(0, 0),
        Insn::ForIter(1, 0, 3),
        Insn::BinOp(2, 2, BinaryOp::Add, 1),
        Insn::Jump(-3),
        Insn::ReturnNone,
        Insn::ReturnNone,
    ];
    let (rotated, ..) = rotate(insns.clone(), &[]);
    assert_eq!(rotated, insns);
}

#[test]
fn forward_jump_to_a_for_iter_is_not_rotated() {
    let insns = vec![
        Insn::Jump(0),
        Insn::ForIter(1, 0, 1),
        Insn::Jump(-2),
        Insn::ReturnNone,
    ];
    let (rotated, ..) = rotate(insns, &[]);
    assert_eq!(rotated[0], Insn::Jump(0));
    assert_eq!(rotated[2], Insn::ForIterBack(1, 0, -1));
}

#[test]
fn back_edge_in_a_different_handler_region_is_not_rotated() {
    let insns = simple_for_loop();
    let none = EXC_NO_HANDLER;
    let (rotated, lines, _) = rotate(insns.clone(), &[none, none, 4, 4, none]);
    assert_eq!(rotated, insns);
    assert_eq!(lines[3], 13);
    // Same region on both ends rotates.
    let (rotated, ..) = rotate(insns, &[none, 4, 4, 4, none]);
    assert!(matches!(rotated[3], Insn::ForIterBack(1, 0, -2)));
}

#[test]
fn dynamic_handler_bail_path_is_not_rotated() {
    // An empty exception table with `SetupExcept` still in the stream means
    // `build_exc_table` bailed to the dynamic handler stack: stay unrotated.
    let insns = vec![
        Insn::SetupExcept(4),
        Insn::GetIter(0, 0),
        Insn::ForIter(1, 0, 1),
        Insn::Jump(-2),
        Insn::PopExcept,
        Insn::ReturnNone,
    ];
    let (rotated, ..) = rotate(insns.clone(), &[]);
    assert_eq!(rotated, insns);
}

#[test]
fn compiled_for_loops_close_with_for_iter_back_on_the_for_line() {
    let code = optimize(compile_script_with_linenos_for_test(
        "def f(xs):\n    s = 0\n    for x in xs:\n        s += x\n    return s\n",
        &[1],
    ));
    let proto = &code.fn_protos[0].code;
    let header = proto
        .insns
        .iter()
        .position(|insn| matches!(insn, Insn::ForIter(..)))
        .expect("the loop keeps its entry ForIter header");
    let back = proto
        .insns
        .iter()
        .position(|insn| matches!(insn, Insn::ForIterBack(..)))
        .unwrap_or_else(|| panic!("the loop must be rotated: {:?}", proto.insns));
    assert!(
        !proto.insns.iter().any(|insn| matches!(insn, Insn::Jump(_))),
        "the back-edge Jump must be gone: {:?}",
        proto.insns
    );
    let Insn::ForIterBack(_, _, off) = proto.insns[back] else {
        unreachable!()
    };
    assert_eq!(back as i64 + 1 + i64::from(off), header as i64 + 1);
    assert_eq!(proto.line_at(back), proto.line_at(header));
    assert_eq!(proto.col_at(back), proto.col_at(header));
}

#[test]
fn rotated_code_is_not_reoptimized() {
    let once = optimize(compile_fn("def f(xs):\n    for x in xs:\n        pass\n"));
    let proto = once.fn_protos[0].code.clone();
    let insns = proto.insns.clone();
    assert!(
        insns
            .iter()
            .any(|insn| matches!(insn, Insn::ForIterBack(..)))
    );
    let twice = optimize(Rc::try_unwrap(proto).unwrap_or_else(|rc| (*rc).clone()));
    assert_eq!(twice.insns, insns);
}
