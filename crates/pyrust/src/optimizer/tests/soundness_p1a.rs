use super::*;
use crate::ast::{BinaryOp, UnaryOp};
use crate::bytecode::{MakeClassDesc, MatchClassPositionalDesc, MatchExceptStarDesc};
use crate::value::Value;

// ── S1: effects.rs (`is_terminator` & `is_control_flow`) ─────────────────────

#[test]
fn s1_effects_classifies_except_star_and_yield_from() {
    assert!(
        is_terminator(&Insn::RaiseExceptStarResidual(2)),
        "RaiseExceptStarResidual must be classified as a terminator"
    );
    assert!(
        is_control_flow(&Insn::RaiseExceptStarResidual(2)),
        "RaiseExceptStarResidual must be classified as control flow"
    );
    assert!(
        is_control_flow(&Insn::MatchExceptStar(0, 2)),
        "MatchExceptStar must be classified as control flow"
    );
    assert!(
        is_control_flow(&Insn::YieldFrom {
            iter_reg: 1,
            sent_reg: 2,
            result_reg: 3,
        }),
        "YieldFrom must be classified as control flow"
    );
}

#[test]
fn s1_dse_preserves_temp_store_before_match_except_star_branch() {
    let mut descs = Vec::new();
    let d = push_desc(
        &mut descs,
        InsnDesc::MatchExceptStar(MatchExceptStarDesc {
            type_reg: 0,
            src_group: 1,
            matched_dst: 2,
        }),
    );
    // [0] LoadConst(r4, 0)       — live on the MatchExceptStar taken branch -> [4]
    // [1] MatchExceptStar(d, 2)  — jumps to [4] on non-match
    // [2] LoadConst(r4, 1)       — overwrites r4 on fallthrough only
    // [3] Return(r4)
    // [4] Return(r4)             — reads r4 from [0]
    let insns = vec![
        Insn::LoadConst(4, 0),
        Insn::MatchExceptStar(d, 2),
        Insn::LoadConst(4, 1),
        Insn::Return(4),
        Insn::Return(4),
    ];
    let out = pass_dead_store_elim(
        insns,
        &mut SourceLocs::empty(),
        &descs,
        3,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out.len(),
        5,
        "store before MatchExceptStar branch must not be deleted: {out:?}"
    );
    assert!(matches!(out[0], Insn::LoadConst(4, 0)));
}

#[test]
fn s1_dse_preserves_temp_store_before_yield_from() {
    // [0] SetupExcept(4)          -> handler [5]
    // [1] LoadConst(r4, 0)        — live if YieldFrom raises/throws to handler [5]
    // [2] YieldFrom { .. }        — control-flow suspension/throw point
    // [3] LoadConst(r4, 1)        — overwrites r4 only on normal completion
    // [4] Return(r4)
    // [5] Return(r4)              — handler reads r4 from [1]
    let insns = vec![
        Insn::SetupExcept(4),
        Insn::LoadConst(4, 0),
        Insn::YieldFrom {
            iter_reg: 1,
            sent_reg: 2,
            result_reg: 3,
        },
        Insn::LoadConst(4, 1),
        Insn::Return(4),
        Insn::Return(4),
    ];
    let out = pass_dead_store_elim(
        insns,
        &mut SourceLocs::empty(),
        &[],
        3,
        &mut BytecodeCtx::new(),
    );
    assert!(
        matches!(out[1], Insn::LoadConst(4, 0)),
        "store before YieldFrom must not be eliminated: {out:?}"
    );
}

#[test]
fn s1_dse_treats_raise_except_star_residual_as_terminator() {
    // [0] JumpIfFalse(r0, 2)     -> [3]
    // [1] LoadConst(r4, 0)       — dead: RaiseExceptStarResidual terminates without reading r4
    // [2] RaiseExceptStarResidual(r1)
    // [3] LoadConst(r4, 1)
    // [4] Return(r4)
    let insns = vec![
        Insn::JumpIfFalse(0, 2),
        Insn::LoadConst(4, 0),
        Insn::RaiseExceptStarResidual(1),
        Insn::LoadConst(4, 1),
        Insn::Return(4),
    ];
    let out = pass_dead_store_elim(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out.len(),
        4,
        "dead LoadConst before RaiseExceptStarResidual should be eliminated: {out:?}"
    );
    assert!(matches!(out[1], Insn::RaiseExceptStarResidual(1)));
}

// ── S2: propagation/copy.rs (`YieldFrom.sent_reg`) ──────────────────────────

#[test]
fn s2_copy_prop_does_not_substitute_yield_from_sent_reg() {
    // (1) Move(r3, r1): iter alias; Move(r4, r2): sent_reg initialized from live r2.
    // pass_copy_prop may substitute iter_reg (r3 -> r1), MUST leave sent_reg as
    // r4 (not r2), and MUST kill the active copy targeting r4 (`4 -> 2`) so a
    // post-YieldFrom read of r4 is not rewritten to r2.
    let mut descs = Vec::new();
    let insns = vec![
        Insn::Move(3, 1),
        Insn::Move(4, 2),
        Insn::YieldFrom {
            iter_reg: 3,
            sent_reg: 4,
            result_reg: 5,
        },
        Insn::Return(4),
    ];
    let out = pass_copy_prop(insns, &mut descs, 0, &mut BytecodeCtx::new());
    assert!(
        matches!(
            out[2],
            Insn::YieldFrom {
                iter_reg: 1,
                sent_reg: 4,
                result_reg: 5
            }
        ),
        "YieldFrom.sent_reg must never be substituted onto an aliased register: {:?}",
        out[2]
    );
    assert!(
        matches!(out[3], Insn::Return(4)),
        "alias 4 -> 2 targeting sent_reg must be killed across YieldFrom: {:?}",
        out[3]
    );

    // (2) Move(r6, r4): active copy READING sent_reg (`6 -> 4`).
    // YieldFrom clobbers r4 in place, so `6 -> 4` MUST be killed and Return(6)
    // must NOT be rewritten to Return(4).
    let insns2 = vec![
        Insn::LoadConst(4, 0),
        Insn::Move(6, 4),
        Insn::YieldFrom {
            iter_reg: 1,
            sent_reg: 4,
            result_reg: 5,
        },
        Insn::Return(6),
    ];
    let out2 = pass_copy_prop(insns2, &mut descs, 0, &mut BytecodeCtx::new());
    assert!(
        matches!(out2[3], Insn::Return(6)),
        "alias 6 -> 4 reading sent_reg must be killed across YieldFrom: {:?}",
        out2[3]
    );
}

#[test]
fn s2_copy_prop_does_not_alias_yield_from_iter_onto_sent() {
    let mut descs = Vec::new();
    let insns = vec![
        Insn::Move(3, 4),
        Insn::YieldFrom {
            iter_reg: 3,
            sent_reg: 4,
            result_reg: 5,
        },
        Insn::Return(5),
    ];
    let out = pass_copy_prop(insns, &mut descs, 0, &mut BytecodeCtx::new());
    assert!(
        matches!(
            out[1],
            Insn::YieldFrom {
                iter_reg: 3,
                sent_reg: 4,
                result_reg: 5
            }
        ),
        "iter_reg must not be aliased onto sent_reg: {:?}",
        out[1]
    );
}

// ── S3: loop_motion/licm.rs ─────────────────────────────────────────────────

#[test]
fn s3_licm_does_not_hoist_loop_carried_load_const() {
    // [0] LoadConst(r5, 0)         — iteration-1 initial value for r5
    // [1] ForIter(r0, slot0, 4)    — header, exits to [6]
    // [2] BinOp(r1, r1, Add, r5)   — reads r5 BEFORE LoadConst(r5, 1)
    // [3] LoadConst(r5, 1)         — sole writer in loop, but r5 is read before def
    // [4] Jump(-4)                 — back edge -> [1]
    // [5] Return(r1)
    let insns = vec![
        Insn::LoadConst(5, 0),
        Insn::ForIter(0, 0, 3),
        Insn::BinOp(1, 1, BinaryOp::Add, 5),
        Insn::LoadConst(5, 1),
        Insn::Jump(-4),
        Insn::Return(1),
    ];
    let before = insns.clone();
    let out = pass_licm(
        insns,
        &mut SourceLocs::empty(),
        &[],
        5,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out, before,
        "loop-carried LoadConst read before def must not be hoisted"
    );
}

#[test]
fn s3_licm_does_not_hoist_load_const_live_on_zero_trip_exit() {
    // [0] LoadConst(r5, 0)         — initial value if loop takes 0 iterations
    // [1] ForIter(r0, slot0, 2)    — exits to [4] on empty iterable
    // [2] LoadConst(r5, 1)         — sole writer in loop, never read in loop
    // [3] Jump(-3)                 — back edge -> [1]
    // [4] Return(r5)               — reads r5 after loop!
    let insns = vec![
        Insn::LoadConst(5, 0),
        Insn::ForIter(0, 0, 2),
        Insn::LoadConst(5, 1),
        Insn::Jump(-3),
        Insn::Return(5),
    ];
    let before = insns.clone();
    let out = pass_licm(
        insns,
        &mut SourceLocs::empty(),
        &[],
        5,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out, before,
        "LoadConst whose dst is live on zero-trip exit must not be hoisted"
    );
}

#[test]
fn s3_licm_stops_hoist_bound_at_jump_return_and_raise() {
    for barrier in [
        Insn::Jump(2),
        Insn::Return(0),
        Insn::ReturnNone,
        Insn::RaiseValue(0),
        Insn::RaiseExceptStarResidual(0),
        Insn::RaiseReRaise,
        Insn::RaiseAssert(NO_ASSERT_MSG),
    ] {
        // [0] ForIter(r0, slot0, 3)
        // [1] <barrier>               — stops hoist_bound!
        // [2] LoadConst(r5, 0)        — unreachable/skipped; must NOT be hoisted
        // [3] Jump(-4)                — back edge -> [0]
        // [4] Return(r1)
        let insns = vec![
            Insn::ForIter(0, 0, 3),
            barrier.clone(),
            Insn::LoadConst(5, 0),
            Insn::Jump(-4),
            Insn::Return(1),
        ];
        let before = insns.clone();
        let out = pass_licm(
            insns,
            &mut SourceLocs::empty(),
            &[],
            5,
            &mut BytecodeCtx::new(),
        );
        assert_eq!(
            out, before,
            "hoist_bound must stop at {barrier:?} and not hoist LoadConst after it"
        );
    }
}

#[test]
fn s3_licm_external_entry_jump_targets_hoisted_preheader() {
    // [0] JumpIfFalse(r0, 1)       — jumps directly to loop header [2]
    // [1] LoadConst(r1, 0)
    // [2] ForIter(r0, slot0, 3)    — header
    // [3] LoadConst(r5, 0)         — hoistable to pre-header [2]
    // [4] BinOp(r1, r1, Add, r5)
    // [5] Jump(-4)                 — back edge -> [2] (must redirect to [3])
    // [6] Return(r1)
    let insns = vec![
        Insn::JumpIfFalse(0, 1),
        Insn::LoadConst(1, 0),
        Insn::ForIter(0, 0, 3),
        Insn::LoadConst(5, 0),
        Insn::BinOp(1, 1, BinaryOp::Add, 5),
        Insn::Jump(-4),
        Insn::Return(1),
    ];
    let out = pass_licm(
        insns,
        &mut SourceLocs::empty(),
        &[],
        5,
        &mut BytecodeCtx::new(),
    );
    assert!(matches!(out[2], Insn::LoadConst(5, 0)));
    assert!(matches!(out[3], Insn::ForIter(0, 0, 2)));
    // External entry [0] must still target [2] (the hoisted LoadConst), offset = 2 - 1 = 1.
    assert!(
        matches!(out[0], Insn::JumpIfFalse(0, 1)),
        "external entry jump must target the hoisted pre-header: {:?}",
        out[0]
    );
    // Back-edge [5] must target [3] (ForIter), offset = 3 - 6 = -3.
    assert!(
        matches!(out[5], Insn::Jump(-3)),
        "back-edge must jump past the hoisted pre-header: {:?}",
        out[5]
    );
}

// ── S4: loop_motion/peepholes.rs (`pass_not_invert`) ────────────────────────

#[test]
fn s4_not_invert_preserves_unary_not_when_read_across_backedge() {
    // [0] LoadConst(r2, 0)
    // [1] BinOp(r1, r1, Add, r2)     — reads r2 on loop back-edge!
    // [2] UnaryOp(r2, Not, r0)       — defines r2
    // [3] JumpIfTrue(r2, -3)         — backward jump to [1] where r2 IS read
    // [4] Return(r1)
    let insns = vec![
        Insn::LoadConst(2, 0),
        Insn::BinOp(1, 1, BinaryOp::Add, 2),
        Insn::UnaryOp(2, UnaryOp::Not, 0),
        Insn::JumpIfTrue(2, -3),
        Insn::Return(1),
    ];
    let before = insns.clone();
    let out = pass_not_invert(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out, before,
        "pass_not_invert must not drop UnaryOp(r2, Not, _) when r2 is read across a backward branch"
    );
}

#[test]
fn s4_not_invert_preserves_self_inverting_loop_backedge() {
    // [0] LoadConst(r2, 0)
    // [1] UnaryOp(r2, Not, r2)       — inverts r2 in place on every iteration
    // [2] JumpIfTrue(r2, -2)         — jumps back to [1], which reads r2!
    // [3] ReturnNone
    let insns = vec![
        Insn::LoadConst(2, 0),
        Insn::UnaryOp(2, UnaryOp::Not, 2),
        Insn::JumpIfTrue(2, -2),
        Insn::ReturnNone,
    ];
    let before = insns.clone();
    let out = pass_not_invert(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out, before,
        "pass_not_invert must not drop self-inverting UnaryOp on a back-edge"
    );
}

#[test]
fn s4_not_invert_still_fuses_dead_temp_with_backedge() {
    // [0] UnaryOp(r2, Not, r0)
    // [1] JumpIfTrue(r2, -2)         — jumps back to [0] where r2 is immediately overwritten (not read)
    // [2] Return(r1)                 — does not read r2
    let insns = vec![
        Insn::UnaryOp(2, UnaryOp::Not, 0),
        Insn::JumpIfTrue(2, -2),
        Insn::Return(1),
    ];
    let out = pass_not_invert(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out.len(),
        2,
        "genuinely dead UnaryOp(Not) in loop should still fuse: {out:?}"
    );
    assert!(matches!(out[0], Insn::JumpIfFalse(0, -1)));
}

// ── S5: control_flow/string_concat.rs (`for_each_write`) ────────────────────

#[test]
fn s5_concat_merge_evicts_multi_write_unpack_from_str_regs() {
    // r3, r4, r5 are temps (>= num_locals=2) initially holding string constants.
    // Unpack(4, 0, 2) overwrites r4 and r5 with unknown values from local r0.
    // The subsequent Add chain r3 + r4 + r5 must NOT be merged into Concat.
    let consts = vec![Value::string("a"), Value::string("b"), Value::string("c")];
    let insns = vec![
        Insn::LoadConst(3, 0),
        Insn::LoadConst(4, 1),
        Insn::LoadConst(5, 2),
        Insn::Unpack(4, 0, 2),
        Insn::BinOp(6, 3, BinaryOp::Add, 4),
        Insn::BinOp(7, 6, BinaryOp::Add, 5),
        Insn::Return(7),
    ];
    let mut num_regs = 8;
    let out = pass_concat_merge(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut num_regs,
        &consts,
        &mut BytecodeCtx::new(),
    );
    assert!(
        !out.iter().any(|i| matches!(i, Insn::Concat { .. })),
        "Unpack must evict overwritten temp registers from str_regs: {out:?}"
    );
}

#[test]
fn s5_str_regs_transfer_evicts_all_multi_write_insns() {
    let consts = vec![Value::string("s")];
    let mut descs = Vec::new();
    let d_star = push_desc(
        &mut descs,
        InsnDesc::MatchExceptStar(MatchExceptStarDesc {
            type_reg: 0,
            src_group: 4,
            matched_dst: 5,
        }),
    );
    let d_cls = push_desc(
        &mut descs,
        InsnDesc::MatchClassPositional(MatchClassPositionalDesc {
            subj: 0,
            cls: 1,
            dst_base: 4,
            n: 2,
            nkw: 0,
            kwnames_idx: 0,
        }),
    );

    let cases = [
        Insn::Unpack(4, 0, 2),
        Insn::UnpackEx {
            src: 0,
            before: 1,
            after: 0,
            dst_base: 4,
        },
        Insn::MatchExceptStar(d_star, 1),
        Insn::MatchClassPositional(d_cls),
        Insn::YieldFrom {
            iter_reg: 0,
            sent_reg: 4,
            result_reg: 5,
        },
    ];
    for insn in cases {
        let mut str_regs: HashSet<u32> = [3, 4, 5].into_iter().collect();
        apply_str_regs_transfer(&insn, &descs, &consts, 2, &mut str_regs);
        assert!(
            str_regs.contains(&3) && !str_regs.contains(&4) && !str_regs.contains(&5),
            "{insn:?} must evict written temp regs 4 and 5 while keeping untouched 3: {str_regs:?}"
        );
    }
}

// ── S6: constant_folding/tuple_folding.rs ───────────────────────────────────

#[test]
fn s6_tuple_fold_keeps_live_element_load_const_forward_and_backedge() {
    // Forward live read of element temp r3 after BuildTuple(r4, base=2, argc=2).
    let mut consts = vec![Value::int(10), Value::int(20)];
    let insns = vec![
        Insn::LoadConst(2, 0),
        Insn::LoadConst(3, 1),
        Insn::BuildTuple(4, 2, 2),
        Insn::BinOp(5, 4, BinaryOp::Add, 3),
        Insn::Return(5),
    ];
    let out = pass_fold_const_tuple(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut consts,
        &mut BytecodeCtx::new(),
    );
    assert!(
        out.iter().any(|i| matches!(i, Insn::LoadConst(3, 1))),
        "live element LoadConst(r3, 1) must be preserved: {out:?}"
    );
    assert!(
        !out.iter().any(|i| matches!(i, Insn::LoadConst(2, 0))),
        "dead element LoadConst(r2, 0) may still be dropped: {out:?}"
    );
    assert!(
        out.iter().any(|i| matches!(i, Insn::LoadConst(4, 2))),
        "BuildTuple should still fold into LoadConst(r4, tuple_idx): {out:?}"
    );

    // Back-edge live read: r3 is read before the tuple on the next loop iteration.
    let mut consts2 = vec![Value::int(10), Value::int(20)];
    let loop_insns = vec![
        Insn::JumpIfFalse(0, 5),             // [0] -> [6]
        Insn::BinOp(1, 1, BinaryOp::Add, 3), // [1] reads r3 across back-edge!
        Insn::LoadConst(2, 0),               // [2]
        Insn::LoadConst(3, 1),               // [3] live across back-edge
        Insn::BuildTuple(4, 2, 2),           // [4]
        Insn::Jump(-6),                      // [5] -> [0]
        Insn::Return(4),                     // [6]
    ];
    let out2 = pass_fold_const_tuple(
        loop_insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut consts2,
        &mut BytecodeCtx::new(),
    );
    assert!(
        out2.iter().any(|i| matches!(i, Insn::LoadConst(3, 1))),
        "element LoadConst live across a back-edge must not be deleted: {out2:?}"
    );

    // Descriptor-backed read (MakeClass reading r3 via meta_reg).
    let mut consts3 = vec![Value::int(10), Value::int(20)];
    let mut descs = Vec::new();
    let d_cls = push_desc(
        &mut descs,
        InsnDesc::MakeClass(MakeClassDesc {
            dst: 5,
            proto_idx: 0,
            bases_base: 4,
            bases_n: 1,
            name_idx: 0,
            kwarg_base: 4,
            kwarg_n: 0,
            meta_reg: 3,
        }),
    );
    let desc_insns = vec![
        Insn::LoadConst(2, 0),
        Insn::LoadConst(3, 1),
        Insn::BuildTuple(4, 2, 2),
        Insn::MakeClass(d_cls),
        Insn::Return(5),
    ];
    let out3 = pass_fold_const_tuple(
        desc_insns,
        &mut SourceLocs::empty(),
        &descs,
        2,
        &mut consts3,
        &mut BytecodeCtx::new(),
    );
    assert!(
        out3.iter().any(|i| matches!(i, Insn::LoadConst(3, 1))),
        "element LoadConst read by descriptor-backed insn must be preserved: {out3:?}"
    );
}

// ── S7: register_analysis/liveness.rs (`scratch_dead_after`) ────────────────

#[test]
fn s7_scratch_dead_after_stops_at_exception_barriers() {
    let mut descs = Vec::new();
    let d_star = push_desc(
        &mut descs,
        InsnDesc::MatchExceptStar(MatchExceptStarDesc {
            type_reg: 0,
            src_group: 1,
            matched_dst: 2,
        }),
    );
    let barriers = [
        Insn::MatchExcept(0, 2),
        Insn::MatchExceptStar(d_star, 2),
        Insn::RaiseValue(0),
        Insn::RaiseExceptStarResidual(0),
        Insn::RaiseFrom(0, 1),
        Insn::RaiseReRaise,
        Insn::RaiseAssert(NO_ASSERT_MSG),
        Insn::PopExcept,
        Insn::EndExcept,
    ];
    for barrier in barriers {
        let insns = vec![barrier.clone(), Insn::LoadConst(4, 0), Insn::Return(4)];
        assert!(
            !scratch_dead_after(&insns, &descs, 0, 4),
            "scratch_dead_after must treat {barrier:?} as a conservative barrier"
        );
    }
}

// ── S8: elimination/dead_stores.rs (`move_src_initialized`) ─────────────────

#[test]
fn s8_dse_keeps_dead_move_from_uninitialized_slot_all_three_branches() {
    // Branch 1: `!read_anywhere` fast path — r2 is never read anywhere, r0 is unset.
    let b1 = vec![Insn::Move(2, 0), Insn::ReturnNone];
    let out1 = pass_dead_store_elim(
        b1,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out1.len(),
        2,
        "uninitialized Move must not be deleted on !read_anywhere path: {out1:?}"
    );
    assert!(matches!(out1[0], Insn::Move(2, 0)));

    // Branch 2: middle block-local temp branch (inside a loop with back-edge).
    let b2 = vec![
        Insn::JumpIfFalse(0, 3),
        Insn::Move(2, 1), // r1 is unset; r2 is block-local and overwritten at [2]
        Insn::LoadConst(2, 0),
        Insn::Jump(-4), // back-edge -> [0]
        Insn::Return(2),
    ];
    let out2 = pass_dead_store_elim(
        b2,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert!(
        out2.iter().any(|i| matches!(i, Insn::Move(2, 1))),
        "uninitialized Move must not be deleted on block-local temp path: {out2:?}"
    );

    // Branch 3: straight-line kill branch (no back-edge, r2 read later).
    let b3 = vec![
        Insn::Move(2, 0),      // r0 is unset; r2 overwritten at [1]
        Insn::LoadConst(2, 0), // kills r2 before Return(2)
        Insn::Return(2),
    ];
    let out3 = pass_dead_store_elim(
        b3,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out3.len(),
        3,
        "uninitialized Move must not be deleted on straight-line kill path: {out3:?}"
    );
    assert!(matches!(out3[0], Insn::Move(2, 0)));

    // Positive control: when source IS proven initialized in the block, dead Move IS removed.
    let ok = vec![Insn::LoadConst(0, 0), Insn::Move(2, 0), Insn::ReturnNone];
    let out_ok = pass_dead_store_elim(
        ok,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_ok.len(),
        2,
        "initialized dead Move should still be eliminated: {out_ok:?}"
    );
}

// ── S9: constant_folding/string_method_folding.rs (4 KiB cap) ───────────────

#[test]
fn s9_str_method_fold_caps_expanding_methods_at_4096_bytes() {
    use pyrust_core::Symbol;

    let run_fold = |recv: &str, method: &str, args: Vec<Value>| -> (Vec<Insn>, Vec<Value>) {
        let mut consts = vec![Value::string(recv)];
        let mut insns = vec![Insn::LoadConst(2, 0)];
        for (idx, arg) in args.into_iter().enumerate() {
            let c_idx = consts.len() as u16;
            consts.push(arg);
            insns.push(Insn::LoadConst(3 + idx as u32, c_idx));
        }
        let nargs = (consts.len() - 1) as u8;
        insns.push(Insn::CallMethod {
            dst: 10,
            obj: 2,
            name_idx: 0,
            args_base: 3,
            nargs,
        });
        insns.push(Insn::Return(10));
        let names = vec![Symbol::intern(method)];
        let out = pass_str_method_const_fold(
            insns,
            &mut SourceLocs::empty(),
            &[],
            &mut consts,
            &names,
            2,
            &mut BytecodeCtx::new(),
        );
        (out, consts)
    };

    // Huge expanding calls must NOT fold (and must return instantaneously).
    for (recv, method, args) in [
        ("a", "zfill", vec![Value::int(1_000_000_000)]),
        ("a", "center", vec![Value::int(1_000_000_000)]),
        ("a", "ljust", vec![Value::int(1_000_000_000)]),
        ("a", "rjust", vec![Value::int(1_000_000_000)]),
        ("\t", "expandtabs", vec![Value::int(1_000_000_000)]),
        (
            "a".repeat(100).as_str(),
            "replace",
            vec![Value::string("a"), Value::string("b".repeat(100))],
        ),
        // 4 KiB + 1 byte boundary must NOT fold.
        ("a", "zfill", vec![Value::int(4097)]),
        ("\t", "expandtabs", vec![Value::int(4097)]),
    ] {
        let initial_consts = 1 + args.len();
        let (out, consts) = run_fold(recv, method, args);
        assert!(
            out.iter().any(|i| matches!(i, Insn::CallMethod { .. })),
            "oversized str.{method} must not be constant-folded"
        );
        assert_eq!(
            consts.len(),
            initial_consts,
            "oversized str.{method} must not allocate a constant-pool entry"
        );
    }

    // Exact 4096-byte boundary DOES still fold cleanly.
    let (out_ok, consts_ok) = run_fold("a", "zfill", vec![Value::int(4096)]);
    assert!(
        !out_ok.iter().any(|i| matches!(i, Insn::CallMethod { .. })),
        "4096-byte zfill should still fold"
    );
    assert_eq!(
        consts_ok.last().and_then(|v| v.as_str()).map(str::len),
        Some(4096)
    );

    // End-to-end compile of untaken huge branch must not fold a huge string.
    let code = optimize(compile_fn(
        "def f():\n    if False:\n        return 'a'.zfill(10**9)\n    return 1\n",
    ));
    let f = code
        .fn_protos
        .iter()
        .find(|p| &*p.name == "f")
        .expect("f proto");
    assert!(
        f.code
            .consts
            .iter()
            .all(|v| v.as_str().is_none_or(|s| s.len() <= 4096)),
        "untaken huge zfill must not materialize in const pool"
    );
}

// ── Bonus Guards: PRE MAX_FRAME_REGS & exception_regions TypeIsGlobalJump ───

#[test]
fn bonus_pre_respects_max_frame_regs() {
    // Same PRE-eligible diamond as `pre_eliminates_partial_redundancy_in_diamond_with_else`,
    // but with `num_regs == MAX_FRAME_REGS` so no fresh temp can be allocated.
    let consts = vec![
        Value::int(3),
        Value::int(5),
        Value::int(7),
        Value::int(11),
        Value::int(0),
    ];
    let insns = vec![
        Insn::JumpIfFalse(0, 2),
        Insn::LoadConst(1, 0),
        Insn::Jump(1),
        Insn::LoadConst(1, 1),
        Insn::CmpJumpIfFalseConst(1, BinaryOp::Eq, 0, 2),
        Insn::LoadConst(2, 2),
        Insn::Jump(1),
        Insn::LoadConst(2, 3),
        Insn::CmpJumpIfFalse(1, BinaryOp::Lt, 2, 2),
        Insn::BinOp(3, 1, BinaryOp::Mul, 2),
        Insn::Jump(1),
        Insn::LoadConst(3, 4),
        Insn::BinOp(4, 1, BinaryOp::Mul, 2),
        Insn::BinOp(5, 3, BinaryOp::Add, 4),
        Insn::Return(5),
    ];
    let before = insns.clone();
    let mut num_regs = MAX_FRAME_REGS;
    let out = pass_pre(
        insns,
        &mut SourceLocs::empty(),
        &[],
        &consts,
        5,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        num_regs, MAX_FRAME_REGS,
        "num_regs must not exceed MAX_FRAME_REGS"
    );
    assert_eq!(
        out, before,
        "pass_pre must skip rewriting when MAX_FRAME_REGS is already reached"
    );
}

#[test]
fn bonus_exception_regions_propagates_type_is_global_jump() {
    // [0] SetupExcept(4)            -> handler at [5]
    // [1] TypeIsGlobalJump(+2)      -> jumps inside try to [4] (stack = [5])
    // [2] PopExcept
    // [3] ReturnNone
    // [4] PopExcept                 — ONLY reachable via TypeIsGlobalJump!
    // [5] ReturnNone                — handler
    let insns = vec![
        Insn::SetupExcept(4),
        Insn::TypeIsGlobalJump {
            arg: 0,
            type_name_idx: 0,
            target_name_idx: 1,
            jump_if_match: true,
            offset: 2,
        },
        Insn::PopExcept,
        Insn::ReturnNone,
        Insn::PopExcept,
        Insn::ReturnNone,
    ];
    let stacks = analyze_active_handler_stacks(&insns)
        .expect("consistent TypeIsGlobalJump inside try must succeed");
    assert_eq!(
        stacks[4].as_deref(),
        Some(&[5usize][..]),
        "TypeIsGlobalJump target must inherit active handler stack [5]"
    );

    // Mismatched handler stack: TypeIsGlobalJump jumps from inside try (stack=[4])
    // to [3] which is also reached after PopExcept (stack=[]). Must return None.
    let mismatch = vec![
        Insn::SetupExcept(3), // [0] -> handler [4]
        Insn::TypeIsGlobalJump {
            arg: 0,
            type_name_idx: 0,
            target_name_idx: 1,
            jump_if_match: true,
            offset: 1, // jumps to [3] with stack [4]
        },
        Insn::PopExcept,  // [2] pops to [] and falls through to [3]
        Insn::ReturnNone, // [3] sees both [4] and [] -> inconsistent!
        Insn::ReturnNone, // [4] handler
    ];
    assert!(
        analyze_active_handler_stacks(&mismatch).is_none(),
        "TypeIsGlobalJump causing handler-stack conflict must be detected"
    );
}
