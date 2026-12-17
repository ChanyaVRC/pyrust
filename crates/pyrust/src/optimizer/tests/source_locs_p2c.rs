use super::*;
use crate::ast::{BinaryOp, UnaryOp};

#[test]
fn p2c_s10_pre_compensation_preserves_all_binop_carets_and_block_lines() {
    // S10 regression: when `pass_pre` inserts a compensation `BinOp` on one arm
    // of a diamond, every surviving `BinOp` (including a later raising `BinOp`
    // with the same operator) must retain its exact PEP 657 caret span, and the
    // compensation copy must carry its insertion block's line with no caret.
    //
    // Block 0 (line 10):
    //   0: LoadConst(0, c1)               (a = 1, exact Int)
    //   1: LoadConst(1, c2)               (b = 2, exact Int)
    //   2: CmpJumpIfFalse(0, Lt, 1, +2)   (if a < b -> else Block 2 at pc 5)
    // Block 1 (line 11):
    //   3: BinOp(3, 0, Add, 1)            (x = a + b, caret C_THEN)
    //   4: Jump(+1)                       (-> Block 3 at pc 6)
    // Block 2 (line 12):
    //   5: LoadConst(4, c3)               (y = 3; PRE inserts compensation Add here)
    // Block 3 (line 13 & 14):
    //   6: BinOp(5, 0, Add, 1)            (z = a + b, replaced by Move(5, temp))
    //   7: BinOp(6, 2, Add, 5)            (raising/unknown-type Add, caret C_RAISE)
    //   8: Return(6)
    let c_then = (11, 8, 11, 13);
    let c_join = (13, 8, 13, 13);
    let c_raise = (14, 8, 14, 15);
    let insns = vec![
        Insn::LoadConst(0, 0),
        Insn::LoadConst(1, 1),
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 2),
        Insn::BinOp(3, 0, BinaryOp::Add, 1),
        Insn::Jump(1),
        Insn::LoadConst(4, 2),
        Insn::BinOp(5, 0, BinaryOp::Add, 1),
        Insn::BinOp(6, 2, BinaryOp::Add, 5),
        Insn::Return(6),
    ];
    let mut locs = SourceLocs {
        linenos: vec![10, 10, 10, 11, 11, 12, 13, 14, 14],
        cols: vec![
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            c_then,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            c_join,
            c_raise,
            EMPTY_CARET_SPAN,
        ],
    };
    let consts = vec![Value::int(1), Value::int(2), Value::int(3)];
    let mut num_regs = 7;

    let out = pass_pre(
        insns,
        &mut locs,
        &[],
        &consts,
        7,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(locs.linenos.len(), out.len());
    assert_eq!(locs.cols.len(), out.len());

    // PRE must have fired: pc 6 (`BinOp(5, 0, Add, 1)`) replaced by `Move(5, temp)`.
    assert!(
        out.iter().any(|i| matches!(i, Insn::Move(5, _))),
        "expected PRE to replace redundant join BinOp with Move: {out:?}"
    );
    // The original then-branch BinOp keeps its exact line and caret.
    let then_pc = out
        .iter()
        .position(|i| matches!(i, Insn::BinOp(3, 0, BinaryOp::Add, 1)))
        .expect("then BinOp must survive");
    assert_eq!(locs.linenos[then_pc], 11);
    assert_eq!(locs.cols[then_pc], c_then);

    // The inserted compensation `BinOp(temp, 0, Add, 1)` carries line 12 (else block)
    // and no caret — never stealing line 13/14 or shifting later BinOp carets.
    let comp_pc = out
        .iter()
        .position(|i| matches!(i, Insn::BinOp(d, 0, BinaryOp::Add, 1) if *d >= 7))
        .expect("compensation BinOp must be inserted");
    assert_eq!(locs.linenos[comp_pc], 12);
    assert_eq!(locs.cols[comp_pc], EMPTY_CARET_SPAN);

    // The trailing unknown-type `BinOp(6, 2, Add, 5)` keeps its exact line 14 and caret.
    let raise_pc = out
        .iter()
        .position(|i| matches!(i, Insn::BinOp(6, 2, BinaryOp::Add, 5)))
        .expect("trailing BinOp must survive");
    assert_eq!(locs.linenos[raise_pc], 14);
    assert_eq!(locs.cols[raise_pc], c_raise);
}

#[test]
fn p2c_binop_const_and_cmpjump_fusion_preserve_binop_caret_and_line() {
    let cmp_col = (5, 7, 5, 13);
    let insns = vec![
        Insn::LoadConst(2, 0),
        Insn::BinOp(3, 0, BinaryOp::Lt, 2),
        Insn::JumpIfFalse(3, 1),
        Insn::Return(0),
        Insn::ReturnNone,
    ];
    let mut locs = SourceLocs {
        linenos: vec![5, 5, 6, 7, 8],
        cols: vec![
            (5, 12, 5, 13),
            cmp_col,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
        ],
    };

    let out = pass_binop_const_fusion(insns, &mut locs, &[], 2, &mut BytecodeCtx::new());
    assert_eq!(out.len(), 4);
    assert!(matches!(
        out[0],
        Insn::BinOpConst(3, 0, BinaryOp::Lt, 0, false)
    ));
    assert_eq!(locs.linenos, vec![5, 6, 7, 8]);
    assert_eq!(locs.cols[0], cmp_col);

    let out = pass_cmpjump_fusion(out, &mut locs, &[], 2, &mut BytecodeCtx::new());
    assert_eq!(out.len(), 3);
    assert!(matches!(
        out[0],
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 1)
    ));
    assert_eq!(locs.linenos, vec![5, 7, 8]);
    assert_eq!(locs.cols[0], cmp_col);
}

#[test]
fn p2c_not_invert_recovers_operand_caret_only_when_prev_writes_src() {
    // Case 1: `if not B():` where pc 0 produces `src` (reg 2) on the same line.
    let call_col = (10, 11, 10, 14);
    let not_col = (10, 7, 10, 14);
    let insns = vec![
        Insn::Call(2, 0),
        Insn::UnaryOp(3, UnaryOp::Not, 2),
        Insn::JumpIfFalse(3, 1),
        Insn::Return(0),
        Insn::ReturnNone,
    ];
    let mut locs = SourceLocs {
        linenos: vec![10, 10, 10, 11, 12],
        cols: vec![
            call_col,
            not_col,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
        ],
    };
    let out = pass_not_invert(insns, &mut locs, &[], 2, &mut BytecodeCtx::new());
    assert_eq!(out.len(), 4);
    assert!(matches!(out[1], Insn::JumpIfTrue(2, 1)));
    assert_eq!(locs.linenos, vec![10, 10, 11, 12]);
    assert_eq!(locs.cols[1], call_col);

    // Case 2: `f(); if not local_x:` on the same line — prev insn writes reg 2,
    // NOT `local_x` (reg 0), so the fused jump must NOT steal `f()`'s caret.
    let insns2 = vec![
        Insn::Call(2, 0),
        Insn::UnaryOp(3, UnaryOp::Not, 0),
        Insn::JumpIfFalse(3, 1),
        Insn::Return(0),
        Insn::ReturnNone,
    ];
    let mut locs2 = SourceLocs {
        linenos: vec![10, 10, 10, 11, 12],
        cols: vec![
            call_col,
            not_col,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
        ],
    };
    let out2 = pass_not_invert(insns2, &mut locs2, &[], 2, &mut BytecodeCtx::new());
    assert_eq!(out2.len(), 4);
    assert!(matches!(out2[1], Insn::JumpIfTrue(0, 1)));
    assert_eq!(locs2.cols[1], EMPTY_CARET_SPAN);
}

#[test]
fn p2c_licm_hoisted_load_const_uses_loop_header_line_not_body_line() {
    // Hoisting `LoadConst(5, 0)` from line 10 above the loop header on line 8
    // must assign it line 8 (and no caret) so `sys.settrace` never fires line 10
    // before entering the loop (including on zero-trip loops).
    let cmp_col = (8, 6, 8, 11);
    let add_col = (11, 8, 11, 13);
    let insns = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 3), // pc 0: line 8 (header)
        Insn::LoadConst(5, 0),                       // pc 1: line 10 (hoisted)
        Insn::BinOp(0, 0, BinaryOp::Add, 5),         // pc 2: line 11
        Insn::Jump(-4),                              // pc 3: line 11
        Insn::Return(0),                             // pc 4: line 12
    ];
    let mut locs = SourceLocs {
        linenos: vec![8, 10, 11, 11, 12],
        cols: vec![
            cmp_col,
            (10, 4, 10, 6),
            add_col,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
        ],
    };
    let out = pass_licm(insns, &mut locs, &[], 2, &mut BytecodeCtx::new());
    assert!(matches!(out[0], Insn::LoadConst(5, 0)));
    assert!(matches!(
        out[1],
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, _)
    ));
    assert_eq!(locs.linenos, vec![8, 8, 11, 11, 12]);
    assert_eq!(locs.cols[0], EMPTY_CARET_SPAN);
    assert_eq!(locs.cols[1], cmp_col);
    assert_eq!(locs.cols[2], add_col);
}

#[test]
fn p2c_loop_inversion_and_top_break_rotation_copy_header_loc_to_backedge() {
    let hdr_col = (20, 6, 20, 11);
    // 1. Loop inversion: back-edge Jump at pc 2 becomes CmpJumpIfTrue and must
    //    inherit header pc 0's line 20 and caret `hdr_col`.
    let insns = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::Jump(-3),
        Insn::Return(0),
    ];
    let mut locs = SourceLocs {
        linenos: vec![20, 21, 21, 22],
        cols: vec![hdr_col, (21, 4, 21, 10), EMPTY_CARET_SPAN, EMPTY_CARET_SPAN],
    };
    let out = pass_loop_inversion(insns, &mut locs, &mut BytecodeCtx::new());
    assert!(matches!(
        out[2],
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -2)
    ));
    assert_eq!(locs.linenos, vec![20, 21, 20, 22]);
    assert_eq!(locs.cols[2], hdr_col);

    // 2. Top-break rotation:
    //   0: CmpJumpIfFalse(0, Eq, 1, +1)  (line 30, caret)
    //   1: Return(0)                     (line 31)
    //   2: BinOpImm(0, 0, Add, 1, true)  (line 32)
    //   3: Jump(-4)                      (line 32 -> becomes rotated back-edge)
    let brk_col = (30, 7, 30, 13);
    let insns2 = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Eq, 1, 1),
        Insn::Return(0),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::Jump(-4),
    ];
    let mut locs2 = SourceLocs {
        linenos: vec![30, 31, 32, 32],
        cols: vec![brk_col, EMPTY_CARET_SPAN, (32, 4, 32, 10), EMPTY_CARET_SPAN],
    };
    let out2 = pass_thread_loop_exit_backedges(insns2, &mut locs2, &mut BytecodeCtx::new());
    // Rotated layout:
    //   0: CmpJumpIfTrue(0, Eq, 1, +2)  (line 30, brk_col)
    //   1: BinOpImm(...)                (line 32, (32,4,32,10))
    //   2: CmpJumpIfFalse(0, Eq, 1, -2) (line 30, brk_col)
    //   3: Return(0)                    (line 31, NONE)
    assert!(matches!(
        out2[2],
        Insn::CmpJumpIfFalse(0, BinaryOp::Eq, 1, -2)
    ));
    assert!(matches!(out2[3], Insn::Return(0)));
    assert_eq!(locs2.linenos, vec![30, 32, 30, 31]);
    assert_eq!(locs2.cols[0], brk_col);
    assert_eq!(locs2.cols[2], brk_col);
    assert_eq!(locs2.cols[3], EMPTY_CARET_SPAN);
}

#[test]
fn p2c_exit_inline_copies_return_line_and_cross_jump_compacts_locs() {
    // Exit inline: `Jump -> Return(0)` on line 3 inlines `Return(0)` from line 6
    // and copies line 6 so `sys.settrace` still reports the return line.
    let insns = vec![
        Insn::JumpIfFalse(0, 2),
        Insn::LoadConst(1, 0),
        Insn::Jump(1),
        Insn::LoadConst(1, 1),
        Insn::Return(1),
    ];
    let mut locs = SourceLocs {
        linenos: vec![2, 3, 3, 5, 6],
        cols: vec![EMPTY_CARET_SPAN; 5],
    };
    let out = pass_exit_inline(insns, &mut locs, &mut BytecodeCtx::new());
    assert!(matches!(out[2], Insn::Return(1)));
    assert_eq!(locs.linenos[2], 6);

    // Cross-jump: merges identical tails with matching line+caret and compacts
    // `locs` directly in lockstep, clearing the caret on the inserted `Jump`.
    let tail_col = (9, 11, 9, 16);
    let cj_insns = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Eq, 0, 3),
        Insn::LoadConst(5, 1),
        Insn::BinOpConst(6, 5, BinaryOp::Add, 2, false),
        Insn::Return(6),
        Insn::LoadConst(5, 3),
        Insn::BinOpConst(6, 5, BinaryOp::Add, 2, false),
        Insn::Return(6),
    ];
    let mut cj_locs = SourceLocs {
        linenos: vec![7, 8, 9, 9, 10, 9, 9],
        cols: vec![
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            tail_col,
            EMPTY_CARET_SPAN,
            EMPTY_CARET_SPAN,
            tail_col,
            EMPTY_CARET_SPAN,
        ],
    };
    let cj_out = pass_cross_jump(cj_insns, &mut cj_locs, &mut BytecodeCtx::new());
    assert_eq!(cj_out.len(), 6);
    assert_eq!(cj_locs.linenos.len(), 6);
    assert_eq!(cj_locs.cols.len(), 6);
    assert_eq!(cj_locs.cols[2], tail_col);
    assert!(matches!(cj_out[5], Insn::Jump(_)));
    assert_eq!(cj_locs.cols[5], EMPTY_CARET_SPAN);
}

#[test]
fn p2c_inline_leaf_binop_keeps_call_site_line_and_caret() {
    let code = compile_script_with_linenos_for_test(
        "def leaf(a, b):\n    return a + b\nx = 3\ny = 4\nz = leaf(x, y)\n",
        &[1, 3, 4, 5],
    );
    let optimized = optimize(code);
    let guard_pc = optimized
        .insns
        .iter()
        .position(|i| matches!(i, Insn::CallInlineBinOp(..)))
        .expect("leaf call should be guarded");
    let call_pc = optimized
        .insns
        .iter()
        .position(|i| matches!(i, Insn::Call(_, 2) | Insn::CallMemo(_, 2)))
        .expect("deopt Call must survive after guard");
    assert_eq!(optimized.line_at(guard_pc), 5);
    assert_eq!(optimized.col_at(guard_pc), None);
    assert_eq!(optimized.line_at(call_pc), 5);
}
