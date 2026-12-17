use super::*;

use crate::ast::{BinaryOp, UnaryOp};
use crate::bytecode::EXC_NO_HANDLER;

fn jump_target(pc: usize, insn: &Insn) -> Option<usize> {
    let offset = match insn {
        Insn::Jump(offset)
        | Insn::JumpIfFalse(_, offset)
        | Insn::JumpIfTrue(_, offset)
        | Insn::JumpIfNotInt(_, offset)
        | Insn::JumpIfNotSeq(_, offset)
        | Insn::JumpIfIterNotIntRange(_, offset)
        | Insn::JumpIfIterNotIndexedSeq(_, offset)
        | Insn::JumpIfIterNotPairCursor(_, offset)
        | Insn::JumpIfIterNotEnumerate(_, offset)
        | Insn::JumpIfIterNotIntRangeExact(_, offset)
        | Insn::JumpIfNotBuiltinLen(_, offset)
        | Insn::LenSeqOrExit(_, _, offset)
        | Insn::CmpJumpIfFalse(_, _, _, offset)
        | Insn::CmpJumpIfTrue(_, _, _, offset)
        | Insn::CmpJumpIfFalseConst(_, _, _, offset)
        | Insn::CmpJumpIfTrueConst(_, _, _, offset)
        | Insn::CountCmpJumpTrue(_, _, _, _, offset)
        | Insn::CountCmpJumpFalse(_, _, _, _, offset)
        | Insn::ForIter(_, _, offset)
        | Insn::ForIterBack(_, _, offset)
        | Insn::SetupExcept(offset)
        | Insn::MatchExcept(_, offset)
        | Insn::MatchExceptStar(_, offset)
        | Insn::CallInlineBinOp(_, offset) => *offset,
        Insn::GetItemSeqIntOrExit(_, _, _, offset) => i32::from(*offset),
        _ => return None,
    };
    Some((pc as i64 + 1 + i64::from(offset)) as usize)
}

fn versioned(input: Vec<Insn>, constants: &[Value]) -> IntLoopVersioningResult {
    versioned_with_names(input, constants, &[])
}

fn versioned_with_names_and_descs(
    input: Vec<Insn>,
    constants: &[Value],
    names: &[pyrust_core::Symbol],
) -> (IntLoopVersioningResult, Vec<InsnDesc>) {
    let mut num_regs = 16;
    let mut constants = constants.to_vec();
    let mut descs = Vec::new();
    let res = pass_int_loop_version(
        input,
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        names,
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );
    (res, descs)
}

fn versioned_with_names(
    input: Vec<Insn>,
    constants: &[Value],
    names: &[pyrust_core::Symbol],
) -> IntLoopVersioningResult {
    versioned_with_names_and_descs(input, constants, names).0
}

fn version(input: Vec<Insn>, constants: &[Value]) -> Vec<Insn> {
    versioned(input, constants).insns
}

#[test]
fn int_loop_version_emits_guarded_copy_and_fused_true_latch() {
    // Inverted straight-line module loop:
    //   while r0 < r1:
    //       r0 += 1
    //       SyncModuleGlobal(r0, "i")
    let input = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -3),
        Insn::Return(0),
    ];

    let output = version(input, &[]);

    assert_eq!(
        output
            .iter()
            .filter(|insn| matches!(insn, Insn::JumpIfNotInt(..)))
            .count(),
        2,
        "both register operands need entry guards: {output:?}"
    );
    assert!(
        output
            .iter()
            .any(|insn| matches!(insn, Insn::CountCmpJumpTrue(0, BinaryOp::Lt, 1, 1, _))),
        "the copied add + true latch must fuse: {output:?}"
    );
    for (pc, insn) in output.iter().enumerate() {
        if let Some(target) = jump_target(pc, insn) {
            assert!(
                target <= output.len(),
                "pc {pc} has out-of-range target {target}: {insn:?}; stream={output:?}"
            );
        }
    }
}

#[test]
fn int_loop_version_emits_fused_false_latch() {
    // `while True: if r0 >= r1: break; r0 += 1` after if-break fusion and
    // loop inversion uses a true header and false back-edge.
    let input = vec![
        Insn::CmpJumpIfTrue(0, BinaryOp::Ge, 1, 3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfFalse(0, BinaryOp::Ge, 1, -3),
        Insn::Return(0),
    ];

    let output = version(input, &[]);

    assert!(
        output
            .iter()
            .any(|insn| matches!(insn, Insn::CountCmpJumpFalse(0, BinaryOp::Ge, 1, 1, _))),
        "the copied add + false latch must fuse: {output:?}"
    );
}

#[test]
fn int_loop_version_preserves_the_final_past_end_target() {
    // The candidate itself exits to old pc 4. The unrelated final Jump at old
    // pc 4 exits to old `n` and must still mean bytecode past-the-end after the
    // optimizer appends its out-of-line copy.
    let input = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -3),
        Insn::Jump(0),
    ];

    let output = version(input, &[]);
    // Two guards plus their fast-copy jump precede the five original
    // instructions, so old pc 4 is rebuilt at pc 7.
    assert_eq!(
        jump_target(7, &output[7]),
        Some(output.len()),
        "old past-the-end must not become the first appended copy: {output:?}"
    );
}

#[test]
fn int_loop_version_blocks_main_stream_fallthrough_into_fast_copies() {
    // Module frames commonly end by falling off the instruction stream. Once
    // a fast copy is appended, a barrier must preserve that implicit return.
    let input = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -3),
    ];

    let output = version(input, &[]);
    // guards(2) + dispatch jump(1) + original stream(4) = barrier pc 7.
    assert_eq!(
        jump_target(7, &output[7]),
        Some(output.len()),
        "main fallthrough barrier must skip every appended copy: {output:?}"
    );
}

#[test]
fn for_range_past_end_exhaustion_keeps_the_deferred_sync_stub() {
    // Module-level:
    //   for r0 in <machine-int range>:
    //       r1 += 1
    //
    // Both assignments have module syncs and the loop exhausts directly at
    // old past-the-end. The fast ForIter must target its sync stub, not be
    // rewritten to final_len by the generic old-past-end patch.
    let input = vec![
        Insn::ForIter(0, 0, 4),
        Insn::SyncModuleGlobal(0, 0),
        Insn::BinOpImm(1, 1, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(1, 1),
        Insn::Jump(-5),
    ];

    let versioned = versioned(input, &[]);
    let output = versioned.insns;
    let fast_for_pc = output
        .iter()
        .enumerate()
        .skip(versioned.source_prefix_len)
        .find_map(|(pc, insn)| matches!(insn, Insn::ForIter(..)).then_some(pc))
        .expect("the guarded for-range candidate must have a fast ForIter copy");
    let stub_pc = jump_target(fast_for_pc, &output[fast_for_pc]).unwrap();

    assert_ne!(
        stub_pc,
        output.len(),
        "fast exhaustion must not bypass deferred module-global syncs: {output:?}"
    );
    assert!(
        matches!(output[stub_pc], Insn::SyncModuleGlobal(0, 0)),
        "target sync must be the first exhaustion-stub operation: {output:?}"
    );
    assert!(
        matches!(output[stub_pc + 1], Insn::SyncModuleGlobal(1, 1)),
        "body sync must remain in the exhaustion stub: {output:?}"
    );
    assert_eq!(
        jump_target(stub_pc + 2, &output[stub_pc + 2]),
        Some(output.len()),
        "only the stub's terminal jump may receive the final-length patch"
    );
}

#[test]
fn int_loop_version_remaps_two_candidates_and_their_exit_edges() {
    let input = vec![
        // Candidate 1 exits to candidate 2's old head at pc 4.
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -3),
        // Candidate 2 exits past the old stream.
        Insn::CmpJumpIfFalse(2, BinaryOp::Lt, 3, 3),
        Insn::BinOpImm(2, 2, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(2, 1),
        Insn::CmpJumpIfTrue(2, BinaryOp::Lt, 3, -3),
    ];

    let versioned = versioned(input, &[]);
    let output = versioned.insns;

    assert_eq!(
        output
            .iter()
            .filter(|insn| matches!(insn, Insn::CountCmpJumpTrue(..)))
            .count(),
        2,
        "both non-overlapping candidates need a fast copy: {output:?}"
    );
    // Candidate 1: guards at 0..2, original header at 3. Candidate 2's guard
    // block begins at 7, so every old edge to its head must enter the guards.
    assert_eq!(jump_target(3, &output[3]), Some(7));
    // Candidate 2's original header is at 10 and exits past the final stream.
    assert_eq!(jump_target(10, &output[10]), Some(output.len()));
    // Rebuilt main stream ends at pc 14 after both guard blocks.
    assert_eq!(jump_target(14, &output[14]), Some(output.len()));
    assert_eq!(
        versioned.source_prefix_len, 15,
        "source-origin accounting must stop after the main-stream barrier"
    );
    for (pc, insn) in output.iter().enumerate() {
        if let Some(target) = jump_target(pc, insn) {
            assert!(
                target <= output.len(),
                "pc {pc} has out-of-range target {target}: {insn:?}; stream={output:?}"
            );
        }
    }
}

#[test]
fn appended_generic_binop_does_not_pollute_source_origin_counts() {
    let input = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 4),
        Insn::BinOpInPlace(4, 4, BinaryOp::Add, 0),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -4),
    ];

    let versioned = versioned(input, &[]);
    let prefix_len = versioned.source_prefix_len;
    let output = versioned.insns;
    let count = |stream: &[Insn]| {
        stream
            .iter()
            .filter(|insn| matches!(insn, Insn::BinOpInPlace(..)))
            .count()
    };
    assert_eq!(count(&output[..prefix_len]), 1);
    assert_eq!(
        count(&output),
        2,
        "the test must exercise an appended generic arithmetic duplicate"
    );
}

#[test]
fn appended_fast_copy_preserves_direct_source_locations() {
    let input = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 4),
        Insn::BinOpInPlace(4, 4, BinaryOp::Add, 0),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -4),
    ];
    let old_linenos = vec![10, 11, 12, 13, 14];
    let old_cols = vec![
        (10, 0, 10, 1),
        (11, 2, 11, 7),
        (12, 2, 12, 8),
        (13, 2, 13, 3),
        (14, 0, 14, 6),
    ];
    let mut locs = SourceLocs {
        linenos: old_linenos,
        cols: old_cols,
    };
    let mut descs = Vec::new();
    let mut consts = Vec::new();
    let mut num_regs = 16;
    let versioned = pass_int_loop_version(
        input,
        &mut locs,
        &mut descs,
        &mut consts,
        &[],
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );

    assert_eq!(locs.linenos.len(), versioned.insns.len());
    assert_eq!(locs.cols.len(), versioned.insns.len());
    // Entry guards before the original header inherit header line 10 and no caret.
    let main_header = versioned.insns[..versioned.source_prefix_len]
        .iter()
        .position(|i| matches!(i, Insn::CmpJumpIfFalse(..)))
        .expect("main loop header must survive");
    assert!(main_header > 0, "entry guards must precede main header");
    for pc in 0..main_header {
        assert_eq!(locs.linenos[pc], 10);
        assert_eq!(locs.cols[pc], EMPTY_CARET_SPAN);
    }
    // Original loop body retains its exact per-instruction lines and carets.
    assert_eq!(
        locs.linenos[main_header..main_header + 5],
        [10, 11, 12, 13, 14]
    );
    assert_eq!(locs.cols[main_header + 1], (11, 2, 11, 7));

    // The out-of-line fast copy carries its own copied source line/caret directly.
    let fast_binop_rel = versioned.insns[versioned.source_prefix_len..]
        .iter()
        .position(|insn| matches!(insn, Insn::BinOpInPlace(..)))
        .expect("the suffix must contain a structurally duplicated generic binop");
    let fast_binop_pc = versioned.source_prefix_len + fast_binop_rel;
    assert_eq!(locs.linenos[fast_binop_pc], 11);
    assert_eq!(locs.cols[fast_binop_pc], (11, 2, 11, 7));
}

#[test]
fn constant_stop_fusion_allocates_one_temporary_and_uses_it() {
    let input = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -2),
    ];
    let mut constants = vec![Value::int(10)];
    let mut num_regs = 2;

    let mut descs = Vec::new();
    let result = pass_int_loop_version(
        input,
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &[],
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );

    assert_eq!(num_regs, 3);
    assert!(
        result
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::LoadConst(2, 0))),
        "the constant stop must be materialised once in the guard block"
    );
    assert!(
        result
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::CountCmpJumpTrue(0, BinaryOp::Lt, 2, 1, _))),
        "the fused latch must compare against the fresh stop register"
    );
}

#[test]
fn constant_stop_fusion_respects_the_frame_register_limit() {
    let input = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -2),
    ];
    let mut constants = vec![Value::int(10)];
    let mut num_regs = MAX_FRAME_REGS;

    let mut descs = Vec::new();
    let result = pass_int_loop_version(
        input.clone(),
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &[],
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );

    assert_eq!(num_regs, MAX_FRAME_REGS);
    assert_eq!(result.insns, input);
    assert_eq!(result.source_prefix_len, input.len());
}

#[test]
fn interior_landing_rejects_fusion_without_allocating_a_temporary() {
    // The jump at pc 1 lands on the latch at pc 3. Fusing pc 2 + pc 3 would
    // wrongly execute the increment when entering through that edge.
    let input = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 3),
        Insn::Jump(1),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -3),
    ];
    let mut constants = vec![Value::int(10)];
    let mut num_regs = 2;

    let mut descs = Vec::new();
    let result = pass_int_loop_version(
        input.clone(),
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &[],
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );

    assert_eq!(num_regs, 2);
    assert_eq!(result.insns, input);
}

#[test]
fn sync_bearing_branching_loop_is_not_versioned() {
    // The first execution assigns y, while the second assigns x.  Deferring
    // both syncs in lexical x/y order would change globals() insertion order.
    let input = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 6),
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Eq, 0, 2),
        Insn::LoadConst(2, 1),
        Insn::SyncModuleGlobal(2, 1),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 2),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -6),
        Insn::Return(0),
    ];
    let constants = vec![Value::int(1), Value::int(7)];

    assert_eq!(
        version(input.clone(), &constants),
        input,
        "sync deferral needs a straight-line body"
    );
}

#[test]
fn exception_table_follows_guard_and_counted_jump_edges() {
    // Both raising sites are reachable only through newly introduced
    // conditional edges. They must retain the try handler after block-setup
    // instructions are stripped into the zero-cost exception table.
    //
    // 0 SetupExcept -> 9
    // 1 JumpIfNotInt -> 6 (original/deopt raise), fallthrough -> fast copy
    // 2 CountCmpJumpTrue -> 5 (fast branch raise), fallthrough -> normal exit
    // 3 Jump -> 8
    // 4 LoadNone (unreachable padding)
    // 5 RaiseValue
    // 6 RaiseValue
    // 7 Jump -> 8
    // 8 PopExcept
    // 9 handler
    let input = vec![
        Insn::SetupExcept(8),
        Insn::JumpIfNotInt(0, 4),
        Insn::CountCmpJumpTrue(0, BinaryOp::Lt, 1, 1, 2),
        Insn::Jump(4),
        Insn::LoadNone(3),
        Insn::RaiseValue(1),
        Insn::RaiseValue(0),
        Insn::Jump(0),
        Insn::PopExcept,
        Insn::LoadNone(9),
        Insn::Return(9),
    ];

    let mut locs = SourceLocs {
        linenos: (100..100 + input.len() as u32).collect(),
        cols: (0..input.len() as u32).map(|i| (1, i, 1, i + 1)).collect(),
    };
    let (output, table) = build_exc_table_with_locs(input, &mut locs, &mut BytecodeCtx::new());

    assert!(
        !output
            .iter()
            .any(|insn| matches!(insn, Insn::SetupExcept(_) | Insn::PopExcept))
    );
    let handler = output
        .iter()
        .position(|insn| matches!(insn, Insn::LoadNone(9)))
        .expect("handler must survive");
    let protected_raises: Vec<usize> = output
        .iter()
        .enumerate()
        .filter_map(|(pc, insn)| matches!(insn, Insn::RaiseValue(_)).then_some(pc))
        .collect();
    assert_eq!(protected_raises.len(), 2);
    for pc in protected_raises {
        assert_ne!(table[pc], EXC_NO_HANDLER, "raise at pc {pc} lost handler");
        assert_eq!(table[pc] as usize, handler);
    }
    assert_eq!(locs.linenos.len(), output.len());
    assert_eq!(locs.cols.len(), output.len());
    // Original PCs 5, 6 (RaiseValue) and 9 (handler LoadNone) compact to PCs 4, 5, 7.
    assert_eq!(locs.linenos[4], 105);
    assert_eq!(locs.cols[4], (1, 5, 1, 6));
    assert_eq!(locs.linenos[5], 106);
    assert_eq!(locs.cols[5], (1, 6, 1, 7));
    assert_eq!(locs.linenos[handler], 109);
    assert_eq!(locs.cols[handler], (1, 9, 1, 10));
}

#[test]
fn optimized_try_protects_the_production_deopt_target() {
    let code = optimize(compile_fn(
        "try:\n    i = 0\n    while i < 2:\n        i += 1\nexcept Exception:\n    i = -1\n",
    ));
    let (guard_pc, offset) = code
        .insns
        .iter()
        .enumerate()
        .find_map(|(pc, insn)| match insn {
            Insn::JumpIfNotInt(_, offset) => Some((pc, *offset)),
            _ => None,
        })
        .expect("the production pipeline must version the straight-line int loop");
    let deopt_target = (guard_pc as i64 + 1 + i64::from(offset)) as usize;

    assert!(
        !code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::SetupExcept(_) | Insn::PopExcept)),
        "production optimization should use the zero-cost exception table"
    );
    assert_ne!(
        code.exc_table[deopt_target], EXC_NO_HANDLER,
        "the original loop reached by a failed int guard must remain protected"
    );
}

#[test]
fn counted_false_jump_is_a_conditional_exception_cfg_edge() {
    let input = vec![
        Insn::SetupExcept(4),
        Insn::CountCmpJumpFalse(0, BinaryOp::Lt, 1, 1, 1),
        Insn::Jump(1),
        Insn::RaiseValue(0),
        Insn::PopExcept,
        Insn::LoadNone(1),
        Insn::Return(1),
    ];

    let stacks = analyze_active_handler_stacks(&input).expect("CFG must be consistent");
    assert!(
        stacks[3].as_ref().is_some_and(|stack| !stack.is_empty()),
        "CountCmpJumpFalse branch target must inherit the active handler"
    );
}

#[test]
fn int_loop_opcodes_participate_in_register_analysis_and_compaction() {
    let guard = Insn::JumpIfNotInt(4, 0);
    let counted = Insn::CountCmpJumpFalse(5, BinaryOp::Ge, 6, -1, 0);

    assert!(insn_reads_reg(&guard, &[], 4));
    assert!(insn_reads_reg(&counted, &[], 5));
    assert!(insn_reads_reg(&counted, &[], 6));
    let mut writes = HashSet::new();
    collect_writes(&counted, &[], &mut writes);
    assert_eq!(writes, HashSet::from([5]));

    // Removing old pc 2 shifts both the guard's forward target and the counted
    // jump's backward target by one instruction.
    let compacted = compact(
        vec![
            Insn::LoadNone(0),
            Insn::JumpIfNotInt(0, 2),
            Insn::LoadNone(1),
            Insn::CountCmpJumpFalse(2, BinaryOp::Lt, 3, 1, -3),
            Insn::ReturnNone,
        ],
        &[true, true, false, true, true],
    );
    assert!(matches!(compacted[1], Insn::JumpIfNotInt(0, 1)));
    assert!(matches!(
        compacted[2],
        Insn::CountCmpJumpFalse(2, BinaryOp::Lt, 3, 1, -2)
    ));
}

#[test]
fn compiler_fuses_single_if_break_and_continue_to_direct_conditional_jumps() {
    let break_code = compile_fn("i = 0\nwhile True:\n    if i >= 3:\n        break\n    i += 1\n");
    assert!(
        break_code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfTrue(_, offset) if *offset > 0)),
        "single if-break should branch directly to the loop exit: {:?}",
        break_code.insns
    );

    let continue_code =
        compile_fn("i = 0\nwhile i < 4:\n    i += 1\n    if i == 2:\n        continue\n");
    assert!(
        continue_code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfTrue(_, offset) if *offset < 0)),
        "single if-continue should branch directly to the loop header: {:?}",
        continue_code.insns
    );
}

/// Issue #2889: `while i < N: if i % 2 == 0: … continue` at module scope.
///
/// The body reloads one scratch temp with a different constant per operand, so
/// the loop bound's `LoadConst` used to survive on the back-edge target.  That
/// made the region head a `LoadConst` and the back edge unconditional — a shape
/// neither `pass_loop_inversion` nor `pass_int_loop_version` recognises.  With
/// the bound folded into the comparison the back edge lands on the header again
/// and the loop reaches the guarded int version.
#[test]
fn continue_at_loop_top_reaches_int_loop_versioning() {
    let code = compile_fn(
        "i = 0\ntotal = 0\nwhile i < 10:\n    if i % 2 == 0:\n        i += 1\n        continue\n    total += i\n    i += 1\n",
    );
    let optimized = optimize(code);

    assert!(
        optimized
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::CmpJumpIfTrueConst(_, _, _, k) if *k < 0)),
        "the bound folds into the header, so loop inversion turns the \
         unconditional back-edge into a re-check: {:?}",
        optimized.insns
    );
    assert!(
        optimized
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfNotInt(..))),
        "the versioned copy needs entry guards: {:?}",
        optimized.insns
    );
    assert!(
        optimized.insns.iter().any(|insn| matches!(
            insn,
            Insn::CountCmpJumpTrue(..) | Insn::CountCmpJumpFalse(..)
        )),
        "the versioned copy needs a fused counted back-edge: {:?}",
        optimized.insns
    );
}

// ── Mid-loop side exits (#2887) ──────────────────────────────────────────────

/// Follow the dispatch `Jump` that terminates the guard chain beginning at
/// `guard_pc`, returning the first instruction index of the fast copy it
/// selects.
fn fast_copy_head(insns: &[Insn], guard_pc: usize) -> usize {
    let mut pc = guard_pc;
    while !matches!(insns[pc], Insn::Jump(_)) {
        pc += 1;
    }
    jump_target(pc, &insns[pc]).expect("a guard chain ends in its dispatch jump")
}

/// Walk a deferred-sync stub, returning its `SyncModuleGlobal` operands and the
/// index its terminal `Jump` resumes at.
fn stub_at(insns: &[Insn], mut pc: usize) -> (Vec<(Reg, u16)>, usize) {
    let mut syncs = Vec::new();
    while let Insn::SyncModuleGlobal(reg, name_idx) = insns[pc] {
        syncs.push((reg, name_idx));
        pc += 1;
    }
    let resume = jump_target(pc, &insns[pc]).expect("a stub ends in its resume jump");
    (syncs, resume)
}

#[test]
fn for_over_a_list_gets_its_own_guarded_copy_with_an_element_side_exit() {
    let code = optimize(compile_fn(
        "xs = [1, 2, 3]\ntotal = 0\nfor x in xs:\n    total += x\n",
    ));
    let insns = &code.insns;

    // The range guard chain stays first, so a `for … in range(…)` still enters
    // its copy through exactly the instructions it used before.
    let range_guard = insns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfIterNotIntRange(..)))
        .expect("the machine-int range chain must still be emitted");
    let seq_guard = insns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfIterNotIndexedSeq(..)))
        .expect("a canonical list/tuple cursor must get its own guard chain");
    assert!(
        range_guard < seq_guard,
        "the range chain must be tried first: {insns:?}"
    );
    assert_eq!(
        jump_target(range_guard, &insns[range_guard]),
        Some(seq_guard),
        "a rejected range cursor falls through to the sequence chain"
    );

    let head = fast_copy_head(insns, seq_guard);
    let Insn::ForIter(loop_var, _, _) = insns[head] else {
        panic!("the sequence copy must open with its ForIter: {insns:?}");
    };
    let Insn::JumpIfNotInt(guarded, _) = insns[head + 1] else {
        panic!("the element type is a per-iteration fact: {insns:?}");
    };
    assert_eq!(
        guarded, loop_var,
        "the side exit must guard the loop variable"
    );

    // The side exit flushes every deferred sync and resumes the *original*
    // loop after its ForIter, because the shared cursor already advanced.
    let (syncs, resume) = stub_at(
        insns,
        jump_target(head + 1, &insns[head + 1]).expect("the guard jumps to its stub"),
    );
    assert_eq!(
        syncs.len(),
        2,
        "both the loop variable and the accumulator are deferred: {insns:?}"
    );
    assert!(
        resume < head,
        "a side exit resumes the original stream, not the copy: {insns:?}"
    );
    assert!(
        matches!(insns[resume], Insn::SyncModuleGlobal(reg, _) if reg == loop_var),
        "resume lands on the instruction after the original ForIter: {insns:?}"
    );
    assert!(
        matches!(insns[resume - 1], Insn::ForIter(..)),
        "resume lands immediately after the original ForIter: {insns:?}"
    );
}

#[test]
fn a_branching_for_body_keeps_only_the_range_copy() {
    // Interior control flow would let an execution path reach a use of the
    // loop variable without passing its side exit, so only the range cursor —
    // whose elements are ints by construction — is admitted.  Both synced
    // names are pre-bound so the branching body still clears the existing
    // globals-insertion-order condition.
    let code = optimize(compile_fn(
        "item = 0\nseen = 0\nfor item in [1, 2, 3]:\n    if item == 2:\n        seen += 1\n",
    ));

    assert!(
        code.insns
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfIterNotIntRange(..))),
        "the range copy is unaffected: {:?}",
        code.insns
    );
    assert!(
        !code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfIterNotIndexedSeq(..))),
        "a branching body must not get a sequence copy: {:?}",
        code.insns
    );
}

#[test]
fn a_subscript_side_exit_resumes_the_original_get_item() {
    let code = optimize(compile_fn(
        "xs = [1, 2, 3]\ntotal = 0\nfor i in range(3):\n    total += xs[i]\n",
    ));
    let insns = &code.insns;

    let original_get_item = insns
        .iter()
        .position(|insn| matches!(insn, Insn::GetItem(..)))
        .expect("the original subscript must stay in place as the deopt target");
    let fast_pc = insns
        .iter()
        .position(|insn| matches!(insn, Insn::GetItemSeqIntOrExit(..)))
        .expect("the fast copy must run the deopting subscript form");
    let Insn::GetItemSeqIntOrExit(dst, obj, idx, _) = insns[fast_pc] else {
        unreachable!()
    };
    assert!(
        matches!(insns[original_get_item], Insn::GetItem(d, o, i) if (d, o, i) == (dst, obj, idx)),
        "the deopting form must carry the original operands: {insns:?}"
    );
    // The element type is a per-iteration fact carried by the same
    // instruction: it shares the subscript's deopt target, so it needs no
    // separate `JumpIfNotInt`.
    assert!(
        !matches!(insns[fast_pc + 1], Insn::JumpIfNotInt(guarded, _) if guarded == dst),
        "the element check folds into the read rather than following it: {insns:?}"
    );

    // The out-of-range, non-sequence and non-int-element deopts all resume at
    // the original subscript, which re-reads the same element — or raises with
    // its own line and caret.
    let (syncs, resume) = stub_at(
        insns,
        jump_target(fast_pc, &insns[fast_pc]).expect("a side exit jumps to its stub"),
    );
    assert_eq!(syncs.len(), 2, "every deferred sync is flushed: {insns:?}");
    assert_eq!(
        resume, original_get_item,
        "the subscript side exit must resume at the original subscript: {insns:?}"
    );
}

#[test]
fn a_subscript_clobbering_its_own_operand_is_not_versioned() {
    // Deopting after the fast read would destroy the operand the original
    // GetItem needs, so the whole candidate is rejected.
    let input = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 4),
        Insn::GetItem(2, 2, 0),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -4),
    ];

    assert_eq!(
        version(input.clone(), &[]),
        input,
        "a self-clobbering subscript must keep the original loop"
    );
}

#[test]
fn side_exit_opcodes_participate_in_register_analysis_and_compaction() {
    let subscript = Insn::GetItemSeqIntOrExit(4, 5, 6, 0);
    let seq_guard = Insn::JumpIfNotSeq(10, 0);
    let iter_guard = Insn::JumpIfIterNotIndexedSeq(0, 0);
    let enum_guard = Insn::JumpIfIterNotEnumerate(0, 0);
    let length = Insn::LenSeqOrExit(7, 8, 0);
    let len_guard = Insn::JumpIfNotBuiltinLen(9, 0);

    assert!(insn_reads_reg(&subscript, &[], 5));
    assert!(insn_reads_reg(&subscript, &[], 6));
    assert!(!insn_reads_reg(&subscript, &[], 4));
    assert!(insn_reads_reg(&seq_guard, &[], 10));
    assert!(!insn_reads_reg(&seq_guard, &[], 9));
    assert!(!insn_reads_reg(&iter_guard, &[], 0));
    assert!(!insn_reads_reg(&enum_guard, &[], 0));
    assert!(insn_reads_reg(&length, &[], 8));
    assert!(!insn_reads_reg(&length, &[], 7));
    assert!(insn_reads_reg(&len_guard, &[], 9));
    let mut writes = HashSet::new();
    collect_writes(&subscript, &[], &mut writes);
    assert_eq!(writes, HashSet::from([4]));
    let mut writes = HashSet::new();
    collect_writes(&seq_guard, &[], &mut writes);
    assert!(
        writes.is_empty(),
        "a sequence guard writes nothing: {writes:?}"
    );
    let mut writes = HashSet::new();
    collect_writes(&length, &[], &mut writes);
    assert_eq!(writes, HashSet::from([7]));
    let mut writes = HashSet::new();
    collect_writes(&len_guard, &[], &mut writes);
    assert!(
        writes.is_empty(),
        "a value guard writes nothing: {writes:?}"
    );

    // Removing old pc 5 shifts every forward target by one instruction.
    let compacted = compact(
        vec![
            Insn::JumpIfNotSeq(10, 6),
            Insn::JumpIfIterNotIndexedSeq(0, 5),
            Insn::JumpIfIterNotEnumerate(0, 4),
            Insn::GetItemSeqIntOrExit(1, 2, 3, 3),
            Insn::JumpIfNotBuiltinLen(4, 2),
            Insn::LoadNone(5),
            Insn::LenSeqOrExit(6, 7, 1),
            Insn::ReturnNone,
        ],
        &[true, true, true, true, true, false, true, true],
    );
    assert!(matches!(compacted[0], Insn::JumpIfNotSeq(10, 5)));
    assert!(matches!(compacted[1], Insn::JumpIfIterNotIndexedSeq(0, 4)));
    assert!(matches!(compacted[2], Insn::JumpIfIterNotEnumerate(0, 3)));
    assert!(matches!(
        compacted[3],
        Insn::GetItemSeqIntOrExit(1, 2, 3, 2)
    ));
    assert!(matches!(compacted[4], Insn::JumpIfNotBuiltinLen(4, 1)));
    assert!(matches!(compacted[5], Insn::LenSeqOrExit(6, 7, 1)));
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "ran after a late-stage guarded pass")]
fn early_passes_reject_late_stage_opcodes_in_debug() {
    // A driver reorder that fed guarded-pass output back into an early
    // register-rewriting pass would miscompile silently (their kill-set
    // helpers use wildcard arms).  The debug guard must fail loudly instead.
    let insns = vec![Insn::JumpIfNotInt(0, 1), Insn::ReturnNone];
    let mut descs = Vec::new();
    let _ = pass_copy_prop(insns, &mut descs, 1, &mut BytecodeCtx::new());
}

#[test]
fn every_guarded_opcode_this_pass_emits_is_classified_late_stage() {
    // The driver's re-entry skip and the early passes' debug assert both key
    // off `is_late_stage_guard_insn`. An opcode this pass emits but that
    // predicate does not recognise would slip past both and reach a
    // register-rewriting pass whose wildcard kill-set arms cannot model it.
    for insn in [
        Insn::JumpIfNotInt(0, 1),
        Insn::JumpIfNotSeq(0, 1),
        Insn::JumpIfIterNotIntRange(0, 1),
        Insn::JumpIfIterNotIndexedSeq(0, 1),
        Insn::JumpIfIterNotPairCursor(0, 1),
        Insn::JumpIfIterNotEnumerate(0, 1),
        Insn::JumpIfIterNotIntRangeExact(0, 1),
        Insn::GetItemSeqIntOrExit(0, 1, 2, 1),
        Insn::JumpIfNotBuiltinLen(0, 1),
        Insn::LenSeqOrExit(0, 1, 1),
        Insn::CountCmpJumpTrue(0, BinaryOp::Lt, 1, 1, -1),
        Insn::CountCmpJumpFalse(0, BinaryOp::Lt, 1, 1, -1),
    ] {
        assert!(
            is_late_stage_guard_insn(&insn),
            "{insn:?} is emitted by a late-stage guarded pass but is not classified as one"
        );
    }
}

// ── Closed-form counted loops ─────────────────────────────────────────────

/// The module-scope shape the compiler emits for
/// `for v in range(<args>): <body>`, with the producing call sitting adjacent
/// to the header exactly as the closed-form trace requires.  R2 is the call
/// base, R1 the loop variable, R0 the accumulator.
fn const_range_loop(args: &[u16], body: Vec<Insn>) -> Vec<Insn> {
    let mut insns = vec![Insn::LoadGlobal(2, 0)];
    for (k, &cidx) in args.iter().enumerate() {
        insns.push(Insn::LoadConst(3 + k as Reg, cidx));
    }
    insns.push(Insn::Call(2, args.len() as u8));
    insns.push(Insn::GetIter(0, 2));
    let k = (body.len() + 1) as i32;
    insns.push(Insn::ForIter(1, 0, k));
    insns.extend(body);
    // The back-edge sits at `head + k` and returns to the header.
    insns.push(Insn::Jump(-(k + 1)));
    insns
}

fn range_names() -> Vec<pyrust_core::Symbol> {
    ["range", "total", "v"]
        .map(pyrust_core::Symbol::intern)
        .to_vec()
}

/// `for v in range(<args>): total += 1` — the shape
/// `bench/cases/for_range_const.py` compiles to, one sync per assignment.
fn counted_loop(args: &[u16]) -> Vec<Insn> {
    const_range_loop(
        args,
        vec![
            Insn::SyncModuleGlobal(1, 2),
            Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
            Insn::SyncModuleGlobal(0, 1),
        ],
    )
}

/// The appended out-of-line copies, i.e. everything past the source prefix.
fn fast_copies(result: &IntLoopVersioningResult) -> &[Insn] {
    &result.insns[result.source_prefix_len..]
}

fn has_closed_form_guard(result: &IntLoopVersioningResult) -> bool {
    result
        .insns
        .iter()
        .any(|insn| matches!(insn, Insn::JumpIfIterNotIntRangeExact(..)))
}

#[test]
fn nested_constant_range_inner_loop_reaches_closed_form_after_licm() {
    let optimized = optimize(compile_fn(
        "total = 0\nfor outer in range(3):\n    for inner in range(5):\n        total += 1\n",
    ));

    assert!(
        optimized.insns.iter().any(|insn| match insn {
            Insn::JumpIfIterNotIntRangeExact(desc_idx, _) => {
                let guard = optimized.descs[*desc_idx as usize].as_int_range_exact_guard();
                (guard.start, guard.stop, guard.step) == (0, 5, 1)
            }
            _ => false,
        }),
        "LICM-hoisted inner range bound must still reach the closed form: {:?}",
        optimized.insns
    );
}

#[test]
fn closed_form_traces_a_constant_bound_hoisted_before_the_call_setup() {
    // LICM hoists the inner loop's constant argument out of the outer loop,
    // ahead of the inner `LoadGlobal range`. The scratch register was used for
    // the outer bound too, but the later constant dominates this call and is
    // not overwritten around the enclosing loop's back edge.
    let insns = vec![
        Insn::LoadConst(3, 1),
        Insn::LoadConst(3, 0),
        Insn::LoadGlobal(2, 0),
        Insn::Call(2, 1),
        Insn::GetIter(0, 2),
        Insn::ForIter(1, 0, 4),
        Insn::SyncModuleGlobal(1, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 1),
        Insn::Jump(-5),
    ];

    let (result, descs) =
        versioned_with_names_and_descs(insns, &[Value::int(1000), Value::int(3)], &range_names());

    let guard = result
        .insns
        .iter()
        .find_map(|insn| match insn {
            Insn::JumpIfIterNotIntRangeExact(desc_idx, _) => {
                Some(descs[*desc_idx as usize].as_int_range_exact_guard())
            }
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!(
                "a dominating hoisted constant must seed the range trace: {:?}",
                result.insns
            )
        });
    assert_eq!(
        (guard.start, guard.stop, guard.step),
        (0, 1000, 1),
        "the later producer must replace the outer bound"
    );
}

#[test]
fn closed_form_declines_a_hoisted_bound_overwritten_before_the_call() {
    let insns = vec![
        Insn::LoadConst(3, 0),
        Insn::Move(3, 7),
        Insn::LoadGlobal(2, 0),
        Insn::Call(2, 1),
        Insn::GetIter(0, 2),
        Insn::ForIter(1, 0, 4),
        Insn::SyncModuleGlobal(1, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 1),
        Insn::Jump(-5),
    ];

    let result = versioned_with_names(insns, &[Value::int(1000)], &range_names());

    assert!(
        !has_closed_form_guard(&result),
        "an overwritten producer must not seed the range trace: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_declines_branch_ambiguous_hoisted_bound_definitions() {
    let insns = vec![
        Insn::JumpIfTrue(7, 2),
        Insn::LoadConst(3, 0),
        Insn::Jump(1),
        Insn::LoadConst(3, 1),
        Insn::LoadGlobal(2, 0),
        Insn::Call(2, 1),
        Insn::GetIter(0, 2),
        Insn::ForIter(1, 0, 4),
        Insn::SyncModuleGlobal(1, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 1),
        Insn::Jump(-5),
    ];

    let result = versioned_with_names(insns, &[Value::int(1000), Value::int(5)], &range_names());

    assert!(
        !has_closed_form_guard(&result),
        "a join with two reaching definitions must remain ambiguous: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_declines_a_loop_carried_overwrite_of_a_hoisted_bound() {
    let insns = vec![
        Insn::LoadConst(4, 0),
        Insn::LoadGlobal(3, 0),
        Insn::Call(3, 1),
        Insn::GetIter(0, 3),
        Insn::LoadConst(4, 1),
        Insn::ForIter(1, 0, 10),
        Insn::LoadGlobal(3, 0),
        Insn::Call(3, 1),
        Insn::GetIter(1, 3),
        Insn::ForIter(2, 1, 4),
        Insn::SyncModuleGlobal(2, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 1),
        Insn::Jump(-5),
        Insn::Move(4, 7),
        Insn::Jump(-11),
    ];

    let result = versioned_with_names(insns, &[Value::int(3), Value::int(1000)], &range_names());

    assert!(
        !has_closed_form_guard(&result),
        "a later write carried back past the call must invalidate the producer: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_declines_an_overwrite_carried_through_chained_backedges() {
    // Neither back edge spans both the inner call at pc 7 and the overwrite at
    // pc 16. Together, however, 17 -> 15 -> 5 carries the overwrite back to
    // that call without re-running the producer at pc 4.
    let insns = vec![
        Insn::LoadConst(4, 0),
        Insn::LoadGlobal(3, 0),
        Insn::Call(3, 1),
        Insn::GetIter(0, 3),
        Insn::LoadConst(4, 1),
        Insn::ForIter(1, 0, 12),
        Insn::LoadGlobal(3, 0),
        Insn::Call(3, 1),
        Insn::GetIter(1, 3),
        Insn::ForIter(2, 1, 4),
        Insn::SyncModuleGlobal(2, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 1),
        Insn::Jump(-5),
        Insn::Jump(1),
        Insn::Jump(-11),
        Insn::Move(4, 7),
        Insn::Jump(-3),
    ];

    let result = versioned_with_names(insns, &[Value::int(3), Value::int(1000)], &range_names());

    assert!(
        !has_closed_form_guard(&result),
        "a write carried through chained back edges must invalidate the producer: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_folds_a_constant_counted_loop_into_a_straight_line_copy() {
    // `for v in range(1000): total += 1`
    let (result, descs) =
        versioned_with_names_and_descs(counted_loop(&[0]), &[Value::int(1000)], &range_names());

    let guard = result
        .insns
        .iter()
        .find_map(|insn| match insn {
            Insn::JumpIfIterNotIntRangeExact(desc_idx, _) => {
                Some(descs[*desc_idx as usize].as_int_range_exact_guard().clone())
            }
            _ => None,
        })
        .expect("a constant counted loop must get a closed-form guard");
    assert_eq!(
        (guard.slot, guard.start, guard.stop, guard.step),
        (0, 0, 1000, 1),
        "the guard must pin the exact traced bounds, not just the cursor kind"
    );

    // The closed-form copy leads the appended copies: the loop variable's last
    // value, one add per accumulator, then straight into the sync stub. No
    // back-edge and no exit jump.
    let copies = fast_copies(&result);
    assert!(
        matches!(copies[0], Insn::LoadConst(1, _)),
        "the loop variable must be bound to the range's last value: {copies:?}"
    );
    assert!(
        matches!(copies[1], Insn::BinOpConst(0, 0, BinaryOp::Add, _, _)),
        "the accumulator must be settled with one add: {copies:?}"
    );
    assert!(
        matches!(copies[2], Insn::SyncModuleGlobal(1, 2)),
        "the copy must fall straight into its deferred-sync stub: {copies:?}"
    );
}

#[test]
fn closed_form_constants_hold_the_exact_fold() {
    // `for v in range(10, 1000, 3): total += v` — the delta is the sum of the
    // yielded values, not a per-step constant.
    let body = vec![
        Insn::SyncModuleGlobal(1, 2),
        Insn::BinOpInPlace(0, 0, BinaryOp::Add, 1),
        Insn::SyncModuleGlobal(0, 1),
    ];
    let mut constants = vec![Value::int(10), Value::int(1000), Value::int(3)];
    let mut num_regs = 16;

    let mut descs = Vec::new();
    let result = pass_int_loop_version(
        const_range_loop(&[0, 1, 2], body),
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &range_names(),
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );

    let copies = fast_copies(&result);
    let Insn::LoadConst(1, var_slot) = copies[0] else {
        panic!("expected the loop variable's final binding: {copies:?}")
    };
    let Insn::BinOpConst(0, 0, BinaryOp::Add, delta_slot, _) = copies[1] else {
        panic!("expected the folded accumulator add: {copies:?}")
    };
    // range(10, 1000, 3) yields 330 values, 10 through 997, summing to 166155.
    assert_eq!(constants[usize::from(var_slot)].as_int(), Some(997));
    assert_eq!(
        constants[usize::from(delta_slot)].as_int(),
        Some(166_155),
        "the delta must be the exact sum the iterated adds would produce"
    );
}

#[test]
fn closed_form_declines_a_register_stop() {
    // `range(n)`: the argument is a register, so no triple can be proposed and
    // the guard would have nothing to pin.
    let mut insns = counted_loop(&[0]);
    insns[1] = Insn::Move(3, 7);

    let result = versioned_with_names(insns, &[Value::int(1000)], &range_names());

    assert!(
        !has_closed_form_guard(&result),
        "a non-constant bound must not fold: {:?}",
        result.insns
    );
    assert!(
        result
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfIterNotIntRange(..))),
        "the ordinary per-iteration copy must still be emitted: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_declines_a_zero_trip_range() {
    // `for v in range(0)` binds nothing and accumulates nothing; folding it
    // would hand the exit stub bindings the original never made.
    let result = versioned_with_names(counted_loop(&[0]), &[Value::int(0)], &range_names());

    assert!(
        !has_closed_form_guard(&result),
        "a zero-trip range must be left to the ordinary copy: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_declines_bounds_beyond_the_compact_cursor() {
    // A range whose one-past-the-end cursor leaves i64 becomes `BigRange` at
    // runtime, so an exact machine-int guard could never match it.
    let result = versioned_with_names(
        counted_loop(&[0, 1]),
        &[Value::int(i64::MIN), Value::int(i64::MAX)],
        &range_names(),
    );

    assert!(
        !has_closed_form_guard(&result),
        "a range outside the compact cursor must not fold: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_declines_a_shadowed_range_name() {
    // The producing call resolves some other global. A rebound `range` would
    // still be caught by the runtime guard, but the pass has no reason to
    // propose a triple for a name it cannot recognise.
    let names = ["shadow", "total", "v"]
        .map(pyrust_core::Symbol::intern)
        .to_vec();

    let result = versioned_with_names(counted_loop(&[0]), &[Value::int(1000)], &names);

    assert!(
        !has_closed_form_guard(&result),
        "only a call to the name `range` proposes a triple: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_declines_a_non_linear_body() {
    // `total *= 2` does not accumulate a per-trip delta.
    let body = vec![
        Insn::SyncModuleGlobal(1, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Mul, 2, true),
        Insn::SyncModuleGlobal(0, 1),
    ];

    let result = versioned_with_names(
        const_range_loop(&[0], body),
        &[Value::int(1000)],
        &range_names(),
    );

    assert!(
        !has_closed_form_guard(&result),
        "a non-linear body must not fold: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_declines_a_body_that_rebinds_the_loop_variable() {
    // Writing `v` invalidates the traced sequence the fold is built from.
    let body = vec![
        Insn::SyncModuleGlobal(1, 2),
        Insn::BinOpImm(1, 1, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 1),
    ];

    let result = versioned_with_names(
        const_range_loop(&[0], body),
        &[Value::int(1000)],
        &range_names(),
    );

    assert!(
        !has_closed_form_guard(&result),
        "a body that rebinds the loop variable must not fold: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_guard_leads_the_chain_without_displacing_the_ordinary_copies() {
    let result = versioned_with_names(counted_loop(&[0]), &[Value::int(1000)], &range_names());

    let guards: Vec<usize> = result
        .insns
        .iter()
        .enumerate()
        .filter_map(|(pc, insn)| {
            matches!(
                insn,
                Insn::JumpIfIterNotIntRangeExact(..)
                    | Insn::JumpIfIterNotIntRange(..)
                    | Insn::JumpIfIterNotIndexedSeq(..)
                    | Insn::JumpIfIterNotPairCursor(..)
                    | Insn::JumpIfIterNotEnumerate(..)
            )
            .then_some(pc)
        })
        .collect();
    assert_eq!(guards.len(), 3, "all three iterator guards must be emitted");
    assert!(
        matches!(
            result.insns[guards[0]],
            Insn::JumpIfIterNotIntRangeExact(..)
        ),
        "the closed form must be tried first: {:?}",
        result.insns
    );

    for (pc, insn) in result.insns.iter().enumerate() {
        if let Some(target) = jump_target(pc, insn) {
            assert!(
                target <= result.insns.len(),
                "pc {pc} has out-of-range target {target}: {insn:?}"
            );
        }
    }
}

#[test]
fn closed_form_traces_a_negated_literal_bound() {
    // `for v in range(100, 0, -7): total += v`.  The full optimizer pipeline
    // folds this setup before loop versioning, but keep the pass itself robust
    // when handed the unnormalised `LoadConst` + `UnaryOp(Neg)` + `Move` shape
    // directly rather than assuming one instruction per argument.
    let insns = vec![
        Insn::LoadGlobal(2, 0),
        Insn::LoadConst(3, 0),
        Insn::LoadConst(4, 1),
        Insn::LoadConst(6, 2),
        Insn::UnaryOp(6, UnaryOp::Neg, 6),
        Insn::Move(5, 6),
        Insn::Call(2, 3),
        Insn::GetIter(0, 2),
        Insn::ForIter(1, 0, 4),
        Insn::SyncModuleGlobal(1, 2),
        Insn::BinOpInPlace(0, 0, BinaryOp::Add, 1),
        Insn::SyncModuleGlobal(0, 1),
        Insn::Jump(-5),
    ];
    let mut constants = vec![Value::int(100), Value::int(0), Value::int(7)];
    let mut num_regs = 16;

    let mut descs = Vec::new();
    let result = pass_int_loop_version(
        insns,
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &range_names(),
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );

    let guard = result
        .insns
        .iter()
        .find_map(|insn| match insn {
            Insn::JumpIfIterNotIntRangeExact(desc_idx, _) => {
                Some(descs[*desc_idx as usize].as_int_range_exact_guard().clone())
            }
            _ => None,
        })
        .expect("a negated constant bound must still fold");
    assert_eq!(
        (guard.slot, guard.start, guard.stop, guard.step),
        (0, 100, 0, -7),
        "the guard must pin the negated step it folded"
    );

    let copies = fast_copies(&result);
    let Insn::LoadConst(1, var_slot) = copies[0] else {
        panic!("expected the loop variable's final binding: {copies:?}")
    };
    let Insn::BinOpConst(0, 0, BinaryOp::Add, delta_slot, _) = copies[1] else {
        panic!("expected the folded accumulator add: {copies:?}")
    };
    // range(100, 0, -7) yields 15 values, 100 down to 2, summing to 765.
    assert_eq!(constants[usize::from(var_slot)].as_int(), Some(2));
    assert_eq!(constants[usize::from(delta_slot)].as_int(), Some(765));
}

#[test]
fn closed_form_declines_a_negated_literal_that_leaves_i64() {
    // `-i64::MIN` promotes to `BigInt`, which the machine-int cursor the guard
    // tests for can never hold.
    let insns = vec![
        Insn::LoadGlobal(2, 0),
        Insn::LoadConst(4, 0),
        Insn::UnaryOp(4, UnaryOp::Neg, 4),
        Insn::Move(3, 4),
        Insn::Call(2, 1),
        Insn::GetIter(0, 2),
        Insn::ForIter(1, 0, 4),
        Insn::SyncModuleGlobal(1, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 1),
        Insn::Jump(-5),
    ];
    let mut constants = vec![Value::int(i64::MIN)];
    let mut num_regs = 16;

    let mut descs = Vec::new();
    let result = pass_int_loop_version(
        insns,
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &range_names(),
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );

    assert!(
        !has_closed_form_guard(&result),
        "a bound that leaves i64 under negation must not fold: {:?}",
        result.insns
    );
}

#[test]
fn closed_form_declines_a_computed_bound_in_the_call_setup() {
    // The setup whitelist is closed: an instruction it cannot interpret ends
    // the proposal instead of leaving a stale register to be read as a bound.
    let insns = vec![
        Insn::LoadGlobal(2, 0),
        Insn::LoadConst(4, 0),
        Insn::BinOpImm(3, 4, BinaryOp::Add, 1, false),
        Insn::Call(2, 1),
        Insn::GetIter(0, 2),
        Insn::ForIter(1, 0, 4),
        Insn::SyncModuleGlobal(1, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 1),
        Insn::Jump(-5),
    ];
    let mut constants = vec![Value::int(1000)];
    let mut num_regs = 16;

    let mut descs = Vec::new();
    let result = pass_int_loop_version(
        insns,
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &range_names(),
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );

    assert!(
        !has_closed_form_guard(&result),
        "a computed bound must not be traced as a constant: {:?}",
        result.insns
    );
}

fn entry_guarded_registers(insns: &[Insn]) -> Vec<u32> {
    insns
        .iter()
        .filter_map(|insn| match insn {
            Insn::JumpIfNotInt(reg, _) => Some(*reg),
            _ => None,
        })
        .collect()
}

#[test]
fn entry_guards_skip_a_body_temporary_defined_before_it_is_read() {
    // `while i < N: if i % 2 != 0: total += i; i += 1` computes its branch
    // operand into a temporary that is legitimately unset when the loop is
    // first entered.  Guarding that temporary would divert every entry to the
    // original stream and make the fast copy unreachable.
    let input = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 5),
        Insn::BinOpConst(2, 0, BinaryOp::Mod, 1, false),
        Insn::CmpJumpIfFalseConst(2, BinaryOp::Ne, 2, 1),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 0),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -5),
        Insn::Return(1),
    ];

    let output = version(input, &[Value::int(10), Value::int(2), Value::int(0)]);
    let guarded = entry_guarded_registers(&output);

    assert!(
        !guarded.is_empty(),
        "the loop must still be versioned: {output:?}"
    );
    assert!(
        !guarded.contains(&2),
        "the body temporary is defined before it is read: {output:?}"
    );
    assert!(
        guarded.contains(&0) && guarded.contains(&1),
        "loop-carried registers still need entry guards: {output:?}"
    );
    for (pc, insn) in output.iter().enumerate() {
        if let Some(target) = jump_target(pc, insn) {
            assert!(
                target <= output.len(),
                "pc {pc} has out-of-range target {target}: {insn:?}; stream={output:?}"
            );
        }
    }
}

#[test]
fn entry_guards_keep_a_register_read_before_the_region_redefines_it() {
    // `r2` is read by the header comparison and only then recomputed, so its
    // entry value is live and its guard must stay.
    let input = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 2, 3),
        Insn::BinOpConst(2, 0, BinaryOp::Add, 0, false),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 2, -3),
        Insn::Return(0),
    ];

    let output = version(input, &[Value::int(1)]);

    assert!(
        entry_guarded_registers(&output).contains(&2),
        "a register read before its in-region definition keeps its guard: {output:?}"
    );
}

#[test]
fn entry_guards_stay_when_a_branch_can_skip_the_definition() {
    // The interior branch jumps past the definition of `r2`, so a path reaches
    // the add that reads `r2` without ever running that definition.
    let input = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 6),
        Insn::CmpJumpIfFalseConst(1, BinaryOp::Ne, 2, 2),
        Insn::BinOpConst(2, 0, BinaryOp::Mod, 1, false),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -6),
        Insn::Return(1),
    ];

    let output = version(input, &[Value::int(10), Value::int(2), Value::int(0)]);
    let guarded = entry_guarded_registers(&output);

    assert!(
        guarded.is_empty() || guarded.contains(&2),
        "a definition a branch can skip does not retire its guard: {output:?}"
    );
}

#[test]
fn sync_deferral_declines_two_names_from_one_scratch_register() {
    // `a = i * 2` / `c = i + 1` at module scope both publish from the scratch
    // register the compiler reuses for each expression, so replaying them from
    // an exit stub would bind both names to the register's last value.
    let input = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 8),
        Insn::BinOpConst(5, 0, BinaryOp::Mul, 1, false),
        Insn::Move(1, 5),
        Insn::SyncModuleGlobal(5, 0),
        Insn::BinOpConst(5, 0, BinaryOp::Add, 2, false),
        Insn::Move(2, 5),
        Insn::SyncModuleGlobal(5, 1),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -8),
        Insn::Return(1),
    ];
    let names = ["a", "c"].map(pyrust_core::Symbol::intern);

    let result = versioned_with_names(
        input.clone(),
        &[Value::int(4), Value::int(2), Value::int(1)],
        &names,
    );

    assert_eq!(
        result.insns, input,
        "a region whose synced register is overwritten before the exit is not versioned"
    );
}

#[test]
fn sync_deferral_accepts_a_source_that_survives_to_the_exit() {
    // The counted shape: each synced name has its own register and the write
    // immediately reaches that name's sync, so the values the stub replays are
    // the ones the original published.
    let input = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 5),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 0),
        Insn::SyncModuleGlobal(1, 1),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -5),
        Insn::Return(1),
    ];
    let names = ["i", "total"].map(pyrust_core::Symbol::intern);

    let result = versioned_with_names(input.clone(), &[Value::int(40)], &names);

    assert!(
        result.insns.len() > input.len(),
        "the region must still be versioned: {:?}",
        result.insns
    );
}

#[test]
fn a_continue_reentered_header_exit_flushes_the_deferred_syncs() {
    // `while i < N: if i % 3 == 0: i += 1; continue; acc += i; i += 1` leaves
    // through the header whenever its last iteration took the `continue` edge,
    // so that edge must route through a deferred-sync stub rather than jump
    // straight to the original exit target.
    let input = vec![
        Insn::LoadConst(0, 2),
        Insn::SyncModuleGlobal(0, 0),
        Insn::LoadConst(1, 2),
        Insn::SyncModuleGlobal(1, 1),
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 8),
        Insn::BinOpConst(3, 0, BinaryOp::Mod, 1, false),
        Insn::CmpJumpIfFalseConst(3, BinaryOp::Eq, 2, 3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::Jump(-6),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 0),
        Insn::SyncModuleGlobal(1, 1),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -8),
        Insn::Return(1),
    ];
    let names = ["i", "acc"].map(pyrust_core::Symbol::intern);

    let result = versioned_with_names(
        input,
        &[Value::int(7), Value::int(3), Value::int(0)],
        &names,
    );
    let insns = &result.insns;
    let fast_head = result.source_prefix_len;
    assert!(
        insns.len() > fast_head,
        "the region must be versioned: {insns:?}"
    );

    let header_exit = jump_target(fast_head, &insns[fast_head])
        .expect("the copied header keeps its conditional exit");
    assert!(
        insns[header_exit..]
            .iter()
            .take_while(|insn| matches!(insn, Insn::SyncModuleGlobal(..)))
            .count()
            > 0,
        "the copied header's exit must land on a deferred-sync stub, not the \
         original exit target: header_exit={header_exit} stream={insns:?}"
    );
}

// ── `while i < len(seq):` headers ─────────────────────────────────────────

fn len_names() -> Vec<pyrust_core::Symbol> {
    ["len", "total", "i"]
        .map(pyrust_core::Symbol::intern)
        .to_vec()
}

/// The module-scope shape the compiler emits for
///
/// ```text
/// while i < len(xs):
///     total += xs[i]
///     i += 1
/// ```
///
/// R0 is the sequence, R1 the accumulator, R2 the cursor, R3 the element
/// scratch, R4 the call base and R5 its argument slot.  `pass_loop_inversion`
/// leaves this shape alone: the back-edge has to re-run the whole call, so it
/// stays an unconditional `Jump` to the `LoadGlobal`.
fn len_header_loop(body: Vec<Insn>) -> Vec<Insn> {
    let region = 3 + body.len() + 1;
    let mut insns = vec![
        Insn::LoadGlobal(4, 0),
        Insn::Move(5, 0),
        Insn::Call(4, 1),
        Insn::CmpJumpIfFalse(2, BinaryOp::Lt, 4, (region - 3) as i32),
    ];
    insns.extend(body);
    insns.push(Insn::Jump(-(region as i32 + 1)));
    insns.push(Insn::Return(1));
    insns
}

fn len_header_body() -> Vec<Insn> {
    vec![
        Insn::GetItem(3, 0, 2),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 3),
        Insn::SyncModuleGlobal(1, 1),
        Insn::BinOpImm(2, 2, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(2, 2),
    ]
}

#[test]
fn len_header_copy_hoists_the_length_read_for_a_non_mutating_body() {
    let result = versioned_with_names(
        len_header_loop(len_header_body()),
        &[Value::int(1)],
        &len_names(),
    );
    let insns = &result.insns;
    let fast = &insns[result.source_prefix_len..];

    assert!(
        insns[..result.source_prefix_len]
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfNotBuiltinLen(4, _))),
        "the entry guard must value-check the loaded callee: {insns:?}"
    );
    let len_reads = insns[..result.source_prefix_len]
        .iter()
        .filter(|insn| matches!(insn, Insn::LenSeqOrExit(4, 0, _)))
        .count();
    assert_eq!(
        len_reads, 1,
        "the guard block must read the proven-invariant length once: {insns:?}"
    );
    assert!(
        !fast.iter().any(|insn| matches!(insn, Insn::Call(..))),
        "the copy must not keep the call it specializes: {insns:?}"
    );
    assert!(
        !fast
            .iter()
            .any(|insn| matches!(insn, Insn::LenSeqOrExit(4, 0, _))),
        "the proven-non-mutating fast loop must reuse the guarded length: {insns:?}"
    );
    let back = fast
        .iter()
        .position(|insn| matches!(insn, Insn::CountCmpJumpTrue(2, BinaryOp::Lt, 4, 1, _)))
        .expect("the counter increment fuses into the rotated comparison");
    assert_eq!(
        jump_target(result.source_prefix_len + back, &fast[back]),
        Some(result.source_prefix_len + 1),
        "the latch must jump back to the body top, past the entry test: {insns:?}"
    );
}

#[test]
fn source_pipeline_hoists_only_a_proven_stable_len_header() {
    let stable = optimize(compile_fn(
        r#"values = [3, 1, 4, 1, 5]
index = 0
total = 0
while index < len(values):
    total += values[index]
    index += 1
"#,
    ));
    let (latch_pc, body_top) = stable
        .insns
        .iter()
        .enumerate()
        .find_map(|(pc, insn)| {
            matches!(
                insn,
                Insn::CountCmpJumpTrue(..) | Insn::CountCmpJumpFalse(..)
            )
            .then(|| jump_target(pc, insn).map(|target| (pc, target)))
            .flatten()
            .filter(|&(_, target)| target < pc)
        })
        .expect("the real source loop must reach the fused fast copy");
    let len_reads: Vec<usize> = stable
        .insns
        .iter()
        .enumerate()
        .filter_map(|(pc, insn)| matches!(insn, Insn::LenSeqOrExit(..)).then_some(pc))
        .collect();
    assert_eq!(
        len_reads.len(),
        1,
        "stable source must emit exactly one guarded length read: {:?}",
        stable.insns
    );
    let fast_head = body_top
        .checked_sub(1)
        .filter(|&pc| {
            matches!(
                stable.insns[pc],
                Insn::CmpJumpIfFalse(..) | Insn::CmpJumpIfTrue(..)
            )
        })
        .expect("the fast copy keeps one zero-trip comparison before its body");
    assert!(
        len_reads[0] < fast_head,
        "the only length read must precede the appended fast loop: {:?}",
        stable.insns
    );
    assert!(
        stable.insns[fast_head..=latch_pc]
            .iter()
            .all(|insn| !matches!(insn, Insn::LenSeqOrExit(..))),
        "the compiled fast loop must not re-read the cached length: {:?}",
        stable.insns
    );

    for (kind, source) in [
        (
            "mutating",
            r#"values = [1, 2]
index = 0
while index < len(values):
    values.append(index)
    index += 1
"#,
        ),
        (
            "rebinding",
            r#"values = [1, 2]
replacement = 7
index = 0
while index < len(values):
    values = replacement
    index += 1
"#,
        ),
        (
            "protocol-reaching",
            r#"class Probe:
    value = 1
probe = Probe()
values = [1, 2]
index = 0
total = 0
while index < len(values):
    total += probe.value
    index += 1
"#,
        ),
    ] {
        let declined = optimize(compile_fn(source));
        assert!(
            declined.insns.iter().all(|insn| !matches!(
                insn,
                Insn::JumpIfNotBuiltinLen(..) | Insn::LenSeqOrExit(..)
            )),
            "{kind} source body must retain the original per-iteration len call: {:?}",
            declined.insns
        );
    }
}

#[test]
fn len_header_hoisted_read_deopts_to_the_original_header() {
    let result = versioned_with_names(
        len_header_loop(len_header_body()),
        &[Value::int(1)],
        &len_names(),
    );
    let insns = &result.insns;
    let len_pc = insns[..result.source_prefix_len]
        .iter()
        .position(|insn| matches!(insn, Insn::LenSeqOrExit(4, 0, _)))
        .expect("the guard block reads the length");
    let resume = jump_target(len_pc, &insns[len_pc]).expect("the length guard deopts");

    assert!(
        matches!(insns[resume], Insn::LoadGlobal(4, 0)),
        "a rejected receiver must run the original len call: resume={resume} {insns:?}"
    );
    assert!(
        !matches!(insns[resume + 1], Insn::JumpIfNotBuiltinLen(..)),
        "the deopt must not re-enter the guard block: {insns:?}"
    );
}

#[test]
fn region_admission_policy_owns_len_hoist_safety() {
    let admitted = classify_int_loop_region_insn(&Insn::Move(0, 1))
        .expect("the region walk admits a register copy");
    assert!(matches!(
        admitted,
        IntLoopRegionInsn::Copy { dst: 0, src: 1 }
    ));
    assert_eq!(
        admitted.len_hoist_safety(9),
        LenHoistSafety::ProvenNonMutating
    );

    let sequence_write = classify_int_loop_region_insn(&Insn::Move(9, 1))
        .expect("the general region walk admits the copy before len policy");
    assert_eq!(
        sequence_write.len_hoist_safety(9),
        LenHoistSafety::SequenceRegisterWrite,
        "the same policy that admits the opcode must block a cached-bound copy"
    );

    for insn in [
        Insn::Call(0, 1),
        Insn::SetItem(0, 1, 2),
        Insn::DeleteItem(0, 1),
        Insn::ListAppend(0, 1),
    ] {
        assert!(
            classify_int_loop_region_insn(&insn).is_none(),
            "mutating or user-code-reaching bytecode must not enter the region policy: {insn:?}"
        );
    }
}

#[test]
fn len_header_declines_when_the_body_replaces_the_sequence_register() {
    let mut body = len_header_body();
    body.insert(0, Insn::Move(0, 1));
    let input = len_header_loop(body);

    assert_eq!(
        versioned_with_names(input.clone(), &[Value::int(1)], &len_names()).insns,
        input,
        "a body that rebinds the sequence must retain the per-iteration len call"
    );
}

#[test]
fn len_header_body_side_exit_resumes_the_original_operation() {
    let result = versioned_with_names(
        len_header_loop(len_header_body()),
        &[Value::int(1)],
        &len_names(),
    );
    let insns = &result.insns;
    let fast_pc = result.source_prefix_len
        + insns[result.source_prefix_len..]
            .iter()
            .position(|insn| matches!(insn, Insn::GetItemSeqIntOrExit(3, 0, 2, _)))
            .expect("the fast body guards its subscript");
    let stub = jump_target(fast_pc, &insns[fast_pc]).expect("the subscript side-exits");
    let terminal = stub
        + insns[stub..]
            .iter()
            .position(|insn| !matches!(insn, Insn::SyncModuleGlobal(..)))
            .expect("the stub ends in a jump");
    let resume = jump_target(terminal, &insns[terminal]).expect("the stub jumps");
    assert!(
        matches!(insns[resume], Insn::GetItem(3, 0, 2)),
        "the body deopt must resume at the guarded operation: resume={resume} {insns:?}"
    );
}

#[test]
fn len_header_call_base_is_not_entry_guarded() {
    // The call base is unset until the original `LoadGlobal` runs, so an entry
    // `JumpIfNotInt` on it would divert every first entry and the copy would
    // never execute — the #2922 body-temporary failure mode.
    let result = versioned_with_names(
        len_header_loop(len_header_body()),
        &[Value::int(1)],
        &len_names(),
    );
    assert!(
        !result
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfNotInt(4, _))),
        "the call base must not be entry-guarded: {:?}",
        result.insns
    );
}

#[test]
fn len_header_declines_when_the_body_touches_the_call_scratch() {
    // The copy never materialises the argument slot and rewrites the call base
    // from the sequence, so a body that reads either would observe a register
    // the copy does not maintain.
    for extra in [Insn::Move(1, 5), Insn::Move(1, 4)] {
        let mut body = len_header_body();
        body.insert(0, extra.clone());
        let input = len_header_loop(body);
        assert_eq!(
            versioned_with_names(input.clone(), &[Value::int(1)], &len_names()).insns,
            input,
            "a body reading {extra:?} must keep the original loop"
        );
    }
}

#[test]
fn len_header_declines_when_the_call_base_aliases_a_fast_local() {
    // With six fast locals the call base R4 and its argument slot R5 are named
    // module bindings, visible through the namespace mirror; the copy leaves
    // both stale, so the shape is not admitted at all.
    let input = len_header_loop(len_header_body());
    let mut constants = vec![Value::int(1)];
    let mut num_regs = 16;
    let names = len_names();
    let mut descs = Vec::new();
    let result = pass_int_loop_version(
        input.clone(),
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &names,
        6,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        result.insns, input,
        "a fast-local call base must keep the original loop"
    );
}

#[test]
fn len_header_declines_when_the_comparison_ignores_the_length() {
    // Nothing reads the call's result, so specializing the header would elide
    // a call whose only purpose is its side effects.
    let mut input = len_header_loop(len_header_body());
    input[3] = Insn::CmpJumpIfFalse(2, BinaryOp::Lt, 1, 6);
    assert_eq!(
        versioned_with_names(input.clone(), &[Value::int(1)], &len_names()).insns,
        input,
        "a header that does not compare against the length must not version"
    );
}

#[test]
fn len_header_declines_for_a_non_len_global() {
    let names = ["size", "total", "i"]
        .map(pyrust_core::Symbol::intern)
        .to_vec();
    let input = len_header_loop(len_header_body());
    assert_eq!(
        versioned_with_names(input.clone(), &[Value::int(1)], &names).insns,
        input,
        "only the built-in `len` header shape is admitted"
    );
}

/// The out-of-line copy behind the pair-cursor guard, as `(guard_pc, head)`.
fn pair_copy(insns: &[Insn]) -> Option<(usize, usize)> {
    let guard = insns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfIterNotPairCursor(..)))?;
    Some((guard, fast_copy_head(insns, guard)))
}

/// The out-of-line copy behind the enumerate-cursor guard, as `(guard_pc, head)`.
fn enumerate_copy(insns: &[Insn]) -> Option<(usize, usize)> {
    let guard = insns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfIterNotEnumerate(..)))?;
    Some((guard, fast_copy_head(insns, guard)))
}

#[test]
fn pair_loops_get_a_guarded_copy_with_unpack_side_exits() {
    for (kind, source) in [
        (
            "dict.items",
            "d = {1: 2}\ntotal = 0\nfor k, v in d.items():\n    total += k + v\n",
        ),
        (
            "enumerate",
            "xs = [1]\ntotal = 0\nfor k, v in enumerate(xs):\n    total += k + v\n",
        ),
        (
            "zip",
            "xs = [1]\nys = [2]\ntotal = 0\nfor k, v in zip(xs, ys):\n    total += k * v\n",
        ),
    ] {
        let code = optimize(compile_fn(source));
        let insns = &code.insns;
        let (enum_guard, enum_head) = enumerate_copy(insns)
            .unwrap_or_else(|| panic!("{kind} must get an enumerate copy: {insns:?}"));
        let (pair_guard, pair_head) =
            pair_copy(insns).unwrap_or_else(|| panic!("{kind} must get a pair copy: {insns:?}"));
        assert!(
            enum_guard < pair_guard,
            "{kind}: enumerate guard precedes general pair guard: {insns:?}"
        );
        assert!(
            !insns.iter().any(|insn| matches!(
                insn,
                Insn::JumpIfIterNotIntRange(..)
                    | Insn::JumpIfIterNotIndexedSeq(..)
                    | Insn::JumpIfIterNotIntRangeExact(..)
            )),
            "{kind}: a pair loop never takes a single-element copy: {insns:?}"
        );

        for (label, guard, head, expected_guards) in [
            ("enumerate", enum_guard, enum_head, 1usize),
            ("pair", pair_guard, pair_head, 2usize),
        ] {
            let Insn::ForIter(dst, slot, _) = insns[head] else {
                panic!("{kind}/{label}: the copy opens with its ForIter: {insns:?}");
            };
            if label == "enumerate" {
                assert!(matches!(insns[guard], Insn::JumpIfIterNotEnumerate(s, _) if s == slot));
            } else {
                assert!(matches!(insns[guard], Insn::JumpIfIterNotPairCursor(s, _) if s == slot));
            }
            // The unpack stays adjacent to the ForIter and writes straight into
            // the two consecutive fast-local registers (k, v) with all dead
            // MOVEs removed (#3727).
            let Insn::Unpack(base, src, 2) = insns[head + 1] else {
                panic!("{kind}/{label}: the unpack follows the copy's ForIter: {insns:?}");
            };
            assert_eq!(src, dst);
            assert!(
                base + 1 < code.num_locals,
                "{kind}/{label}: direct unpack targets fast locals (base={base}, num_locals={}): {insns:?}",
                code.num_locals
            );
            let side_exits: Vec<Reg> = insns[head + 2..]
                .iter()
                .map_while(|insn| match insn {
                    Insn::JumpIfNotInt(reg, _) => Some(*reg),
                    _ => None,
                })
                .collect();
            let expected = if expected_guards == 1 {
                vec![base + 1]
            } else {
                vec![base, base + 1]
            };
            assert_eq!(
                side_exits, expected,
                "{kind}/{label}: expected per-iteration int guards {expected:?}: {insns:?}"
            );
            // The copy defers every module sync and omits all dead MOVEs.
            let back = (head..insns.len())
                .find(|&pc| {
                    jump_target(pc, &insns[pc]) == Some(head)
                        || matches!(insns[pc], Insn::ForIterBack(..))
                })
                .expect("the copy closes its loop");
            assert!(
                insns[head..=back]
                    .iter()
                    .all(|insn| !matches!(insn, Insn::SyncModuleGlobal(..) | Insn::Move(..))),
                "{kind}/{label}: the copy body publishes nothing and drops all prefix MOVEs: {insns:?}"
            );

            // A side exit flushes the syncs from the fast locals — never from
            // stale unpack scratch registers — and resumes the original loop
            // after its prefix moves/syncs (right at the arithmetic body).
            let (syncs, resume) = stub_at(
                insns,
                jump_target(head + 2, &insns[head + 2]).expect("the side exit jumps to its stub"),
            );
            assert_eq!(
                syncs.len(),
                3,
                "{kind}/{label}: k, v and the accumulator: {insns:?}"
            );
            assert!(
                syncs.iter().all(|&(reg, _)| reg < code.num_locals),
                "{kind}/{label}: stubs publish fast locals, not unpack scratch: {insns:?}"
            );
            assert!(
                matches!(insns[resume], Insn::BinOp(..)),
                "{kind}/{label}: side exit resumes at body arithmetic after prefix moves/syncs (pc={resume}, insn={:?}): {insns:?}",
                insns[resume]
            );
            assert!(
                guard < resume && resume < head,
                "{kind}/{label}: resume in the original stream: {insns:?}"
            );
        }
    }
}

#[test]
fn pair_copy_non_consecutive_locals_falls_back_cleanly() {
    // Declaring `v` before `k` gives non-consecutive fast locals (`r_v < r_k`),
    // so direct `Unpack` into fast locals cannot apply; dead temp MOVEs and the
    // enumerate counter guard are still eliminated, and side exits still resume
    // right after the original `Unpack`.
    let code = optimize(compile_fn(
        "xs = [1]\ntotal = 0\nv = 0\nk = 0\nfor k, v in enumerate(xs):\n    total += k + v\n",
    ));
    let insns = &code.insns;
    let (enum_guard, enum_head) =
        enumerate_copy(insns).expect("non-consecutive locals still get an enumerate copy");
    let (_, pair_head) = pair_copy(insns).expect("non-consecutive locals still get a pair copy");

    let Insn::Unpack(base, _, 2) = insns[enum_head + 1] else {
        panic!("expected Unpack after ForIter: {insns:?}");
    };
    assert!(
        base >= code.num_locals,
        "non-consecutive locals must keep scratch unpack base: {insns:?}"
    );
    // Enumerate copy still omits counter guard (only guards `base + 1`).
    let enum_side_exits: Vec<Reg> = insns[enum_head + 2..]
        .iter()
        .map_while(|insn| match insn {
            Insn::JumpIfNotInt(reg, _) => Some(*reg),
            _ => None,
        })
        .collect();
    assert_eq!(enum_side_exits, vec![base + 1], "{insns:?}");
    // Pair copy guards both scratch registers.
    let pair_side_exits: Vec<Reg> = insns[pair_head + 2..]
        .iter()
        .map_while(|insn| match insn {
            Insn::JumpIfNotInt(reg, _) => Some(*reg),
            _ => None,
        })
        .collect();
    assert_eq!(pair_side_exits, vec![base, base + 1], "{insns:?}");
    // No dead temp MOVEs remain (only the two fast-local MOVEs).
    let back = (enum_head..insns.len())
        .find(|&pc| matches!(insns[pc], Insn::ForIterBack(..)))
        .expect("rotated back-edge");
    let move_dsts: Vec<Reg> = insns[enum_head..=back]
        .iter()
        .filter_map(|insn| match insn {
            Insn::Move(dst, _) => Some(*dst),
            _ => None,
        })
        .collect();
    assert!(
        move_dsts.iter().all(|&dst| dst < code.num_locals),
        "dead temp MOVEs must be dropped even when unpack stays on scratch: {move_dsts:?}"
    );
    // Side exit resumes right after original Unpack so the original MOVEs run.
    let (syncs, resume) = stub_at(
        insns,
        jump_target(enum_head + 2, &insns[enum_head + 2]).expect("side exit stub"),
    );
    assert!(syncs.iter().all(|&(reg, _)| reg < code.num_locals));
    assert!(matches!(insns[resume - 1], Insn::Unpack(b, _, 2) if b == base));
    assert!(enum_guard < resume && resume < enum_head);
}

#[test]
fn pair_copy_unused_element_skips_redundant_guards() {
    // Only `k` is consumed as an int -> enumerate copy needs ZERO per-iteration
    // `JumpIfNotInt`s, pair copy needs only 1 (on `k`).
    let code_k = optimize(compile_fn(
        "xs = ['a', 'b']\ntotal = 0\nfor k, v in enumerate(xs):\n    total += k\n",
    ));
    let (_, enum_head) = enumerate_copy(&code_k.insns).expect("enumerate copy");
    let (_, pair_head) = pair_copy(&code_k.insns).expect("pair copy");
    let Insn::Unpack(ebase, _, 2) = code_k.insns[enum_head + 1] else {
        panic!("expected direct unpack: {:?}", code_k.insns);
    };
    assert!(ebase + 1 < code_k.num_locals);
    assert!(
        !matches!(code_k.insns[enum_head + 2], Insn::JumpIfNotInt(..)),
        "enumerate copy using only counter needs zero per-iteration guards: {:?}",
        code_k.insns
    );
    assert!(
        matches!(code_k.insns[pair_head + 2], Insn::JumpIfNotInt(r, _) if r == ebase),
        "pair copy using only first element guards only first element: {:?}",
        code_k.insns
    );
    assert!(
        !matches!(code_k.insns[pair_head + 3], Insn::JumpIfNotInt(..)),
        "pair copy must not guard unused second element: {:?}",
        code_k.insns
    );

    // Only `v` is consumed as an int -> no separate enumerate copy needed; single
    // PairCursor copy guards only `v`.
    let code_v = optimize(compile_fn(
        "xs = [1, 2]\ntotal = 0\nfor k, v in enumerate(xs):\n    total += v\n",
    ));
    assert!(
        enumerate_copy(&code_v.insns).is_none(),
        "no separate enumerate copy when first element is unused: {:?}",
        code_v.insns
    );
    let (_, pair_head) = pair_copy(&code_v.insns).expect("pair copy");
    let Insn::Unpack(pbase, _, 2) = code_v.insns[pair_head + 1] else {
        panic!("expected direct unpack: {:?}", code_v.insns);
    };
    assert!(pbase + 1 < code_v.num_locals);
    assert!(
        matches!(code_v.insns[pair_head + 2], Insn::JumpIfNotInt(r, _) if r == pbase + 1),
        "pair copy using only second element guards only second element: {:?}",
        code_v.insns
    );
    assert!(!matches!(
        code_v.insns[pair_head + 3],
        Insn::JumpIfNotInt(..)
    ));
}

#[test]
fn pair_copy_declines_direct_unpack_when_scratch_is_read_after_prefix() {
    // Hand-crafted loop where the body reads unpack scratch `r8` after the
    // fast-local moves: direct unpack must decline and keep `Unpack(8, ..)`.
    let input = vec![
        Insn::ForIter(4, 0, 9),
        Insn::Unpack(8, 4, 2),
        Insn::Move(2, 8),
        Insn::SyncModuleGlobal(8, 0),
        Insn::Move(3, 9),
        Insn::SyncModuleGlobal(9, 1),
        Insn::BinOp(4, 8, BinaryOp::Add, 3),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 4),
        Insn::SyncModuleGlobal(1, 2),
        Insn::Jump(-10),
        Insn::ReturnNone,
    ];
    let mut descs = Vec::new();
    let mut consts = Vec::new();
    let mut num_regs = 10;
    let res = pass_int_loop_version(
        input,
        &mut SourceLocs::empty(),
        &mut descs,
        &mut consts,
        &[],
        4,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );
    let (_, enum_head) = enumerate_copy(&res.insns).expect("enumerate copy");
    assert!(
        matches!(res.insns[enum_head + 1], Insn::Unpack(8, 4, 2)),
        "body read of scratch r8 must keep original unpack base: {:?}",
        res.insns
    );
}

#[test]
fn pair_copy_direct_unpacks_when_post_loop_code_reuses_temp_regs() {
    // Post-loop expressions (arithmetic / print) reuse the same temporary
    // registers the loop's dead MOVEs and scratch Unpack touched, overwriting
    // them with `BinOp` / `LoadConst` / `Move` before any read. Direct unpack
    // and dead-MOVE elimination must still apply.
    let source = "\
a = 1
b = 2
xs = [i for i in range(10)]
total = 0
for k, v in enumerate(xs):
    total += k + v
c = (b - a) * 10
d = (total - c) * 10
print('%d %d' % (c, d))
";
    let code = optimize(compile_fn(source));
    let insns = &code.insns;
    let (_, enum_head) = enumerate_copy(insns).expect("enumerate copy");
    let Insn::Unpack(base, _, 2) = insns[enum_head + 1] else {
        panic!("expected Unpack after ForIter: {insns:?}");
    };
    assert!(
        base + 1 < code.num_locals,
        "direct unpack must succeed when post-loop BinOps overwrite reused temps: {insns:?}"
    );
    let back = (enum_head..insns.len())
        .find(|&pc| matches!(insns[pc], Insn::ForIterBack(..)))
        .expect("rotated back-edge");
    assert!(
        insns[enum_head..=back]
            .iter()
            .all(|insn| !matches!(insn, Insn::Move(..) | Insn::SyncModuleGlobal(..))),
        "copy body must drop all dead MOVEs and syncs: {insns:?}"
    );
}

#[test]
fn pair_copy_declines_shapes_outside_the_guarded_unpack() {
    for (kind, source) in [
        (
            "nested unpack",
            "xs = [(1, 2)]\ntotal = 0\nfor i, (a, b) in enumerate(xs):\n    total += i + a + b\n",
        ),
        (
            "branching body",
            "total = 0\nk = 0\nv = 0\nfor k, v in enumerate([1, 2]):\n    if v == 2:\n        total += k\n",
        ),
        (
            "three targets",
            "xs = [(1, 2, 3)]\ntotal = 0\nfor a, b, c in xs:\n    total += a + b + c\n",
        ),
    ] {
        let code = optimize(compile_fn(source));
        assert!(
            pair_copy(&code.insns).is_none(),
            "{kind} must keep only the original loop: {:?}",
            code.insns
        );
    }
}

#[test]
fn deferred_copy_sync_publishes_the_copy_target() {
    // `copy_target = copy_source` syncs from `copy_source` after copy
    // propagation; a zero-trip exit must not publish that value under
    // `copy_target`, so the stub republishes the target's own fast local.
    let code = optimize(compile_fn(
        "copy_source = 5\nfor i in range(3):\n    copy_target = copy_source\n",
    ));
    let insns = &code.insns;
    let (main_sync, main_copy) = insns
        .iter()
        .enumerate()
        .find_map(
            |(pc, insn)| match (insn, pc.checked_sub(1).map(|p| &insns[p])) {
                (Insn::SyncModuleGlobal(src, name), Some(Insn::Move(dst, copied)))
                    if src == copied && dst != src =>
                {
                    Some(((*src, *name), *dst))
                }
                _ => None,
            },
        )
        .expect("the original loop syncs the copy source");
    let guard = insns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfIterNotIntRange(..)))
        .expect("the range loop is versioned");
    let stub_syncs: Vec<(Reg, u16)> = insns[fast_copy_head(insns, guard)..]
        .iter()
        .filter_map(|insn| match insn {
            Insn::SyncModuleGlobal(reg, name) => Some((*reg, *name)),
            _ => None,
        })
        .collect();
    assert!(
        stub_syncs.contains(&(main_copy, main_sync.1)),
        "the stub publishes the copy target's local: {insns:?}"
    );
    assert!(
        !stub_syncs.contains(&main_sync),
        "the stub never publishes the copy source under the target's name: {insns:?}"
    );
}

#[test]
fn stub_sync_sources_decline_an_untraceable_stale_unpack_source() {
    // Unpack register 9 is synced without a preceding copy into a fast local:
    // nothing proves what it holds on a zero-trip exit.
    let syncs = [(9, 0)];
    let insns = vec![
        Insn::BinOpImm(9, 9, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(9, 0),
        Insn::Jump(-3),
    ];
    assert_eq!(stub_sync_sources(&insns, 0, 2, 4, &syncs, &[9, 10]), None);
    // A fast-local source is the binding's own register.
    let insns = vec![
        Insn::BinOpImm(1, 1, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(1, 0),
        Insn::Jump(-3),
    ];
    assert_eq!(
        stub_sync_sources(&insns, 0, 2, 4, &[(1, 0)], &[9, 10]),
        Some(vec![(1, 0)])
    );
    // A traced scratch copy publishes its target.
    let insns = vec![
        Insn::Move(2, 9),
        Insn::SyncModuleGlobal(9, 0),
        Insn::Jump(-3),
    ];
    assert_eq!(
        stub_sync_sources(&insns, 0, 2, 4, &syncs, &[9, 10]),
        Some(vec![(2, 0)])
    );
}

#[test]
fn sub_and_eq_latch_fuses_in_module_and_function_scope() {
    // Module scope (`test_while_true.py` shape):
    //   n = 100; acc = 0
    //   while True:
    //       if n == 0: break
    //       acc += n
    //       n -= 1
    //   assert acc == 5050
    let module_code = optimize(compile_fn(
        "\
n = 100
acc = 0
while True:
    if n == 0:
        break
    acc += n
    n -= 1
assert acc == 5050
",
    ));
    assert!(
        module_code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::CountCmpJumpFalse(_, BinaryOp::Eq, _, -1, _))),
        "module-scope top-break decrement loop must fuse into CountCmpJumpFalse(Eq, -1): {:?}",
        module_code.insns
    );

    // Function scope: `while True: if n == 0: break`, `while n > 0`, `while n != 0`,
    // `while limit < n` (reversed operands), and non-augmented `n = n - 1`.
    type InsnPred = fn(&Insn) -> bool;
    let fn_cases: &[(&str, InsnPred)] = &[
        (
            "def f(n):\n    acc = 0\n    while True:\n        if n == 0:\n            break\n        acc += n\n        n -= 1\n    return acc\n",
            |insn| matches!(insn, Insn::CountCmpJumpFalse(_, BinaryOp::Eq, _, -1, _)),
        ),
        (
            "def f(n):\n    acc = 0\n    while n > 0:\n        acc += n\n        n -= 1\n    return acc\n",
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Gt, _, -1, _)),
        ),
        (
            "def f(n):\n    acc = 0\n    while n != 0:\n        acc += n\n        n -= 1\n    return acc\n",
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Ne, _, -1, _)),
        ),
        (
            "def f(n, limit):\n    acc = 0\n    while limit < n:\n        acc += n\n        n -= 1\n    return acc\n",
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Gt, _, -1, _)),
        ),
        (
            "def f(n):\n    acc = 0\n    while n > 0:\n        acc += n\n        n = n - 1\n    return acc\n",
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Gt, _, -1, _)),
        ),
        (
            "def f(n):\n    acc = 0\n    while n < 10:\n        acc += n\n        n -= -1\n    return acc\n",
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1, _)),
        ),
        (
            "def f(xs):\n    i = 0\n    acc = 0\n    while len(xs) > i:\n        acc += xs[i]\n        i += 1\n    return acc\n",
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1, _)),
        ),
    ];

    for (src, pred) in fn_cases {
        let code = optimize(compile_fn(src));
        let fn_code = &code.fn_protos[0].code;
        assert!(
            fn_code.insns.iter().any(pred),
            "function-scope loop must emit fused CountCmpJump for:\n{src}\ninsns={:?}",
            fn_code.insns
        );
    }
}

#[test]
fn sub_i16_min_overflow_is_rejected_without_allocating_const_temp() {
    // `Sub(i16::MIN)` cannot negate `-32768` into an `i16`, so fusion must
    // decline cleanly and leave `num_regs` untouched.
    let input = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 2),
        Insn::BinOpImm(0, 0, BinaryOp::Sub, i16::MIN, true),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -2),
    ];
    let mut constants = vec![Value::int(100_000)];
    let mut num_regs = 2;
    let mut descs = Vec::new();
    let result = pass_int_loop_version(
        input.clone(),
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &[],
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(num_regs, 2);
    assert_eq!(result.insns, input);
    assert!(!result.insns.iter().any(|insn| matches!(
        insn,
        Insn::CountCmpJumpTrue(..) | Insn::CountCmpJumpFalse(..)
    )));

    // Same for `BinOpConst(Sub, -32768)` (`+32768` overflows `i16`), whereas
    // `BinOpConst(Sub, 32768)` fits `-32768 == i16::MIN` and fuses.
    let reject_const = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 2),
        Insn::BinOpConst(0, 0, BinaryOp::Sub, 1, false),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -2),
    ];
    let mut constants_reject = vec![Value::int(100_000), Value::int(-32_768)];
    let mut regs_reject = 2;
    let mut descs_reject = Vec::new();
    let res_reject = pass_int_loop_version(
        reject_const.clone(),
        &mut SourceLocs::empty(),
        &mut descs_reject,
        &mut constants_reject,
        &[],
        0,
        &mut regs_reject,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(regs_reject, 2);
    assert_eq!(res_reject.insns, reject_const);

    let accept_const = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Gt, 0, 2),
        Insn::BinOpConst(0, 0, BinaryOp::Sub, 1, false),
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Gt, 0, -2),
    ];
    let mut constants_accept = vec![Value::int(0), Value::int(32_768)];
    let mut regs_accept = 2;
    let mut descs_accept = Vec::new();
    let res_accept = pass_int_loop_version(
        accept_const,
        &mut SourceLocs::empty(),
        &mut descs_accept,
        &mut constants_accept,
        &[],
        0,
        &mut regs_accept,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(regs_accept, 3);
    assert!(
        res_accept.insns.iter().any(|insn| matches!(
            insn,
            Insn::CountCmpJumpTrue(0, BinaryOp::Gt, 2, i16::MIN, _)
        )),
        "BinOpConst(Sub, 32768) should fuse with i16::MIN step: {:?}",
        res_accept.insns
    );
}

#[test]
fn bottom_tested_sub_and_eq_latch_fuses_with_exact_target() {
    let input = vec![
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 0),
        Insn::BinOpImm(0, 0, BinaryOp::Sub, 1, true),
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Eq, 0, -3),
        Insn::Return(1),
    ];
    let output = version(input, &[Value::int(0)]);
    let latch_pc = output
        .iter()
        .position(|insn| matches!(insn, Insn::CountCmpJumpFalse(0, BinaryOp::Eq, _, -1, _)))
        .expect("bottom-tested Sub + Eq latch must fuse");
    assert_eq!(
        jump_target(latch_pc, &output[latch_pc]),
        Some(latch_pc - 1),
        "fused bottom-tested latch must target body top: {output:?}"
    );
}

#[test]
fn continue_latch_fuses_in_module_and_function_scope() {
    // Module scope (`bench/cases/continue_top.py` shape): both the `continue`
    // path and the primary back-edge fuse into `CountCmpJumpTrue`, and the
    // `continue` fallthrough `Jump` flushes deferred module syncs.
    let module_code = optimize(compile_fn(
        "\
i = 0
total = 0
while i < 1000:
    if i % 2 == 0:
        i += 1
        continue
    total += i
    i += 1
",
    ));
    let count_pcs: Vec<usize> = module_code
        .insns
        .iter()
        .enumerate()
        .filter_map(|(pc, insn)| {
            matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1, _)).then_some(pc)
        })
        .collect();
    assert_eq!(
        count_pcs.len(),
        2,
        "module-scope continue_top must fuse both continue and primary latches: {:?}",
        module_code.insns
    );
    let cont_pc = count_pcs[0];
    let back_pc = count_pcs[1];
    assert_eq!(
        jump_target(cont_pc, &module_code.insns[cont_pc]),
        jump_target(back_pc, &module_code.insns[back_pc]),
        "continue CountCmpJumpTrue and primary back-edge must target the same body top: {:?}",
        module_code.insns
    );
    let exit_jump = module_code
        .insns
        .get(cont_pc + 1)
        .expect("continue CountCmpJumpTrue must fall through to an exit Jump");
    assert!(
        matches!(exit_jump, Insn::Jump(_)),
        "expected fallthrough Jump after continue CountCmpJumpTrue, got {exit_jump:?}"
    );
    let stub_pc = jump_target(cont_pc + 1, exit_jump).expect("exit Jump must resolve");
    assert!(
        module_code.insns[stub_pc..]
            .iter()
            .take_while(|insn| matches!(insn, Insn::SyncModuleGlobal(..)))
            .count()
            >= 2,
        "continue exit Jump must route through the deferred-sync stub: stub_pc={stub_pc} insns={:?}",
        module_code.insns
    );

    // Function-scope shapes: reg bound, const bound, decrement, top-break `== 0`,
    // reversed operands, multiple continues, continue-only fusion (dynamic primary
    // step), and `len(xs)` header.
    type InsnPred = fn(&Insn) -> bool;
    let fn_cases: &[(&str, usize, InsnPred)] = &[
        (
            "def f(n):\n    i = 0\n    total = 0\n    while i < n:\n        if i % 2 == 0:\n            i += 1\n            continue\n        total += i\n        i += 1\n    return total\n",
            2,
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1, _)),
        ),
        (
            "def f():\n    i = 0\n    total = 0\n    while i < 1000:\n        if i % 2 == 0:\n            i += 1\n            continue\n        total += i\n        i += 1\n    return total\n",
            2,
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1, _)),
        ),
        (
            "def f(n):\n    total = 0\n    while n > 0:\n        if n % 2 == 0:\n            n -= 1\n            continue\n        total += n\n        n -= 1\n    return total\n",
            2,
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Gt, _, -1, _)),
        ),
        (
            "def f(n):\n    total = 0\n    while True:\n        if n == 0:\n            break\n        if n % 2 == 0:\n            n -= 1\n            continue\n        total += n\n        n -= 1\n    return total\n",
            2,
            |insn| matches!(insn, Insn::CountCmpJumpFalse(_, BinaryOp::Eq, _, -1, _)),
        ),
        (
            "def f(limit):\n    i = 0\n    total = 0\n    while limit > i:\n        if i % 2 == 0:\n            i += 1\n            continue\n        total += i\n        i += 1\n    return total\n",
            2,
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1, _)),
        ),
        (
            "def f(n):\n    i = 0\n    total = 0\n    while i < n:\n        if i % 3 == 0:\n            i += 1\n            continue\n        if i % 5 == 0:\n            i += 2\n            continue\n        total += i\n        i += 1\n    return total\n",
            3,
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1 | 2, _)),
        ),
        (
            "def f(n, step):\n    i = 0\n    total = 0\n    while i < 1000:\n        if i % 2 == 0:\n            i += 1\n            continue\n        total += i\n        i += step\n    return total\n",
            1,
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1, _)),
        ),
        (
            "def f(xs):\n    i = 0\n    total = 0\n    while i < len(xs):\n        if i % 2 == 0:\n            i += 1\n            continue\n        total += i\n        i += 1\n    return total\n",
            2,
            |insn| matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1, _)),
        ),
    ];

    for (src, expected_count, pred) in fn_cases {
        let code = optimize(compile_fn(src));
        let fn_code = &code.fn_protos[0].code;
        let actual = fn_code.insns.iter().filter(|insn| pred(insn)).count();
        assert_eq!(
            actual, *expected_count,
            "expected {expected_count} fused CountCmpJump* insns (got {actual}) for:\n{src}\ninsns={:?}",
            fn_code.insns
        );
    }
}

#[test]
fn continue_latch_respects_interior_landing_variable_and_exception_guards() {
    // 1. Interior jump landing directly on the `continue` `Jump` (skipping the
    //    `BinOpImm` step) must prevent continue-path fusion.
    let landing_on_jump = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 7), // 0: header -> exit 8
        Insn::CmpJumpIfTrueConst(1, BinaryOp::Eq, 1, 2),  // 1: jumps directly to 4 (the Jump!)
        Insn::CmpJumpIfFalseConst(1, BinaryOp::Eq, 2, 2), // 2: skip continue -> 5
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),     // 3: step
        Insn::Jump(-5),                                   // 4: continue -> 0
        Insn::BinOpInPlace(2, 2, BinaryOp::Add, 0),       // 5: body
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),     // 6: primary step
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -7), // 7: back-edge -> 1
        Insn::Return(2),
    ];
    let out = version(
        landing_on_jump,
        &[Value::int(100), Value::int(0), Value::int(1)],
    );
    let fused_count = out
        .iter()
        .filter(|insn| {
            matches!(
                insn,
                Insn::CountCmpJumpTrue(..) | Insn::CountCmpJumpFalse(..)
            )
        })
        .count();
    assert_eq!(
        fused_count, 1,
        "only the primary back-edge should fuse when another branch lands on the continue Jump: {out:?}"
    );

    // 2. Stepping an unrelated variable before `continue` must not fuse.
    let wrong_var = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 6), // 0: header on r0
        Insn::CmpJumpIfFalseConst(1, BinaryOp::Eq, 1, 2), // 1: branch
        Insn::BinOpImm(2, 2, BinaryOp::Add, 1, true),     // 2: steps r2, not r0
        Insn::Jump(-4),                                   // 3: continue -> 0
        Insn::BinOpInPlace(2, 2, BinaryOp::Add, 0),       // 4: body
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),     // 5: primary step on r0
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -6), // 6: back-edge -> 1
        Insn::Return(2),
    ];
    let out = version(wrong_var, &[Value::int(100), Value::int(0)]);
    let fused_count = out
        .iter()
        .filter(|insn| {
            matches!(
                insn,
                Insn::CountCmpJumpTrue(..) | Insn::CountCmpJumpFalse(..)
            )
        })
        .count();
    assert_eq!(
        fused_count, 1,
        "stepping a non-header variable before continue must not fuse: {out:?}"
    );

    // 3. `Sub(i16::MIN)` on the continue path must decline without allocating
    //    a `const_fuse` temp register when no primary latch exists.
    let overflow_continue = vec![
        Insn::CmpJumpIfFalseConst(0, BinaryOp::Lt, 0, 5), // 0: header
        Insn::CmpJumpIfFalseConst(1, BinaryOp::Eq, 1, 2), // 1: branch
        Insn::BinOpImm(0, 0, BinaryOp::Sub, i16::MIN, true), // 2: overflows i16 negation
        Insn::Jump(-4),                                   // 3: continue -> 0
        Insn::BinOpInPlace(0, 0, BinaryOp::Add, 2),       // 4: dynamic step (no primary latch)
        Insn::CmpJumpIfTrueConst(0, BinaryOp::Lt, 0, -5), // 5: back-edge -> 1
        Insn::Return(0),
    ];
    let mut constants = vec![Value::int(100), Value::int(0)];
    let mut num_regs = 3;
    let mut descs = Vec::new();
    let res = pass_int_loop_version(
        overflow_continue.clone(),
        &mut SourceLocs::empty(),
        &mut descs,
        &mut constants,
        &[],
        0,
        &mut num_regs,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(num_regs, 3);
    assert_eq!(res.insns, overflow_continue);

    // 4. Loop inside a `try/except` fuses its continue latch while preserving
    //    the enclosing exception handler across the fast copy; a `try/except`
    //    *inside* the loop prevents versioning/fusion across handler regions.
    let inside_try = optimize(compile_fn(
        "\
def f(n):
    i = 0
    total = 0
    try:
        while i < n:
            if i % 2 == 0:
                i += 1
                continue
            total += i
            i += 1
    except ValueError:
        return -1
    return total
",
    ));
    let inside_fn = &inside_try.fn_protos[0].code;
    let fused_pcs: Vec<usize> = inside_fn
        .insns
        .iter()
        .enumerate()
        .filter_map(|(pc, insn)| {
            matches!(insn, Insn::CountCmpJumpTrue(_, BinaryOp::Lt, _, 1, _)).then_some(pc)
        })
        .collect();
    assert_eq!(
        fused_pcs.len(),
        2,
        "loop enclosed in try/except should fuse both latches: {:?}",
        inside_fn.insns
    );
    assert!(
        !inside_fn.exc_table.is_empty(),
        "enclosed loop must keep its zero-cost exception table"
    );
    let cont_pc = fused_pcs[0];
    assert_ne!(
        inside_fn.exc_table[cont_pc], EXC_NO_HANDLER,
        "continue CountCmpJumpTrue must inherit the enclosing handler"
    );
    assert_eq!(
        inside_fn.exc_table[cont_pc],
        inside_fn.exc_table[cont_pc + 1],
        "continue exit Jump must share the same enclosing handler"
    );

    let try_in_loop = optimize(compile_fn(
        "\
def f(n):
    i = 0
    total = 0
    while i < n:
        try:
            if i % 2 == 0:
                i += 1
                continue
            total += i
        except ValueError:
            pass
        i += 1
    return total
",
    ));
    let try_in_loop_fn = &try_in_loop.fn_protos[0].code;
    assert!(
        !try_in_loop_fn.insns.iter().any(|insn| matches!(
            insn,
            Insn::CountCmpJumpTrue(..) | Insn::CountCmpJumpFalse(..)
        )),
        "continue crossing a try/except boundary must not fuse: {:?}",
        try_in_loop_fn.insns
    );
}

#[test]
fn subscript_loop_emits_entry_jump_if_not_seq_guard_ahead_of_variants() {
    // Module-scope `for i in range(n): total += d[i]` must check the subscript
    // base once at entry with `JumpIfNotSeq` ahead of the variant chain so
    // non-sequence containers (dicts, custom mappings, subclasses) jump
    // straight to the unversioned `ForIter` without side-exit ping-pong (#3729).
    let code = optimize(compile_fn(
        "d = {0: 1, 1: 2, 2: 3}\ntotal = 0\nfor i in range(3):\n    total += d[i]\n",
    ));
    let insns = &code.insns;

    let fast_sub = insns
        .iter()
        .position(|insn| matches!(insn, Insn::GetItemSeqIntOrExit(..)))
        .expect("fast copy must emit GetItemSeqIntOrExit");
    let Insn::GetItemSeqIntOrExit(_, obj, _, _) = insns[fast_sub] else {
        unreachable!()
    };

    let seq_guards: Vec<(usize, Reg)> = insns
        .iter()
        .enumerate()
        .filter_map(|(pc, insn)| match *insn {
            Insn::JumpIfNotSeq(reg, _) => Some((pc, reg)),
            _ => None,
        })
        .collect();
    assert_eq!(
        seq_guards.len(),
        1,
        "shared JumpIfNotSeq must be emitted once ahead of all variants: {insns:?}"
    );
    let (seq_pc, guarded_reg) = seq_guards[0];
    assert_eq!(
        guarded_reg, obj,
        "JumpIfNotSeq must guard the subscript base register: {insns:?}"
    );

    let range_guard = insns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfIterNotIntRange(..)))
        .expect("range variant guard must follow JumpIfNotSeq");
    assert!(
        seq_pc < range_guard,
        "JumpIfNotSeq must precede the per-variant guard chain so dicts bail in one check: {insns:?}"
    );

    let fail_target =
        jump_target(seq_pc, &insns[seq_pc]).expect("JumpIfNotSeq must have a valid fail target");
    assert!(
        matches!(insns[fail_target], Insn::ForIter(..)),
        "failing JumpIfNotSeq must jump directly to the original ForIter: target={fail_target} {insns:?}"
    );
}

#[test]
fn subscript_loop_deduplicates_and_guards_multiple_bases() {
    let code = optimize(compile_fn(
        "a = [1, 2, 3]\nb = (4, 5, 6)\ntotal = 0\nfor i in range(3):\n    total += a[i] + b[i]\n",
    ));
    let insns = &code.insns;

    let seq_regs: Vec<Reg> = insns
        .iter()
        .filter_map(|insn| match *insn {
            Insn::JumpIfNotSeq(reg, _) => Some(reg),
            _ => None,
        })
        .collect();
    assert_eq!(
        seq_regs.len(),
        2,
        "two distinct subscript bases must yield two JumpIfNotSeq guards: {insns:?}"
    );
    assert_ne!(
        seq_regs[0], seq_regs[1],
        "each distinct base must be guarded once: {seq_regs:?}"
    );

    // Repeated subscripts on the same base register (`r0`) alongside a second
    // base (`r1`) must emit only two deduplicated `JumpIfNotSeq` guards.
    let repeated = version(
        vec![
            Insn::ForIter(3, 0, 8),
            Insn::GetItem(4, 0, 3),
            Insn::GetItem(5, 1, 3),
            Insn::GetItem(6, 0, 3),
            Insn::BinOp(7, 4, BinaryOp::Add, 5),
            Insn::BinOp(8, 7, BinaryOp::Add, 6),
            Insn::BinOpInPlace(2, 2, BinaryOp::Add, 8),
            Insn::SyncModuleGlobal(2, 0),
            Insn::Jump(-9),
        ],
        &[],
    );
    let dedup_regs: Vec<Reg> = repeated
        .iter()
        .filter_map(|insn| match *insn {
            Insn::JumpIfNotSeq(reg, _) => Some(reg),
            _ => None,
        })
        .collect();
    assert_eq!(
        dedup_regs,
        vec![0, 1],
        "repeated subscript bases must be deduplicated in discovery order: {repeated:?}"
    );
}

#[test]
fn insn_size_unchanged_with_jump_if_not_seq() {
    assert_eq!(
        std::mem::size_of::<Insn>(),
        16,
        "Insn must stay within the 16-byte enum size budget"
    );
}

#[test]
fn subscript_loop_declines_when_base_register_is_written_in_region() {
    // Rebinding the subscript base inside the loop body must reject versioning
    // so `JumpIfNotSeq` never guards a non-invariant register (#3729).
    let body_rebind = vec![
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 5),
        Insn::GetItem(3, 2, 0),
        Insn::Move(2, 4),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -5),
    ];
    assert_eq!(
        version(body_rebind.clone(), &[]),
        body_rebind,
        "writing the subscript base in the loop body must decline versioning"
    );

    // A `ForIter` whose loop variable IS the subscript base (`for row in rows:
    // total += row[0]`) writes the base on every header step and must decline.
    let for_header_rebind = vec![
        Insn::ForIter(2, 0, 5),
        Insn::GetItem(3, 2, 0),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 3),
        Insn::SyncModuleGlobal(1, 0),
        Insn::Jump(-5),
    ];
    assert_eq!(
        version(for_header_rebind.clone(), &[]),
        for_header_rebind,
        "ForIter writing the subscript base must decline versioning"
    );

    // Contradictory int + sequence requirement on the same entry register
    // (`total += x + x[i]`) can never pass both guards and must decline.
    let contradictory = vec![
        Insn::ForIter(0, 0, 5),
        Insn::GetItem(3, 2, 0),
        Insn::BinOp(4, 2, BinaryOp::Add, 3),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 4),
        Insn::SyncModuleGlobal(1, 0),
        Insn::Jump(-6),
    ];
    assert_eq!(
        version(contradictory.clone(), &[]),
        contradictory,
        "requiring both JumpIfNotInt and JumpIfNotSeq on the same register must decline"
    );
}

#[test]
fn len_header_and_while_subscript_loops_emit_jump_if_not_seq() {
    let while_code = optimize(compile_fn(
        "d = [1, 2, 3]\nn = 3\ni = 0\ntotal = 0\nwhile i < n:\n    total += d[i]\n    i += 1\n",
    ));
    assert!(
        while_code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::JumpIfNotSeq(..))),
        "inverted while loop with subscript must emit JumpIfNotSeq: {:?}",
        while_code.insns
    );
    assert!(
        while_code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::GetItemSeqIntOrExit(..))),
        "inverted while loop with subscript must still emit GetItemSeqIntOrExit: {:?}",
        while_code.insns
    );

    let len_code = optimize(compile_fn(
        "xs = [1, 2, 3]\ni = 0\ntotal = 0\nwhile i < len(xs):\n    total += xs[i]\n    i += 1\n",
    ));
    let seq_pc = len_code
        .insns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfNotSeq(..)))
        .expect("len-header loop with subscript must emit JumpIfNotSeq");
    let len_pc = len_code
        .insns
        .iter()
        .position(|insn| matches!(insn, Insn::LenSeqOrExit(..)))
        .expect("len-header loop must still hoist LenSeqOrExit");
    assert!(
        seq_pc < len_pc,
        "JumpIfNotSeq must run before LenSeqOrExit so bytes/dict bail immediately: {:?}",
        len_code.insns
    );
}

#[test]
fn unversioned_for_loop_backedge_bypasses_guard_chain_and_rotates() {
    // Raw versioning pass: the unversioned `ForIter` loop's back-edge must
    // jump directly to `placement[head]` (`ForIter`), not back to `0`
    // (the entry guard chain) (#3732).
    let input = vec![
        Insn::ForIter(0, 0, 4),
        Insn::SyncModuleGlobal(0, 0),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 0),
        Insn::SyncModuleGlobal(1, 1),
        Insn::Jump(-5),
        Insn::ReturnNone,
    ];
    let res = versioned(input, &[]);
    let main = &res.insns[..res.source_prefix_len];
    let slow_for_pc = main
        .iter()
        .position(|insn| matches!(insn, Insn::ForIter(..)))
        .expect("main stream must retain the unversioned ForIter");
    assert!(
        slow_for_pc > 0,
        "entry guard block must precede the unversioned ForIter: {main:?}"
    );
    let slow_back_pc = slow_for_pc + 4;
    assert_eq!(
        jump_target(slow_back_pc, &main[slow_back_pc]),
        Some(slow_for_pc),
        "slow ForIter back-edge must jump directly to ForIter, bypassing guards: {main:?}"
    );

    // Full optimization pipeline (including `pass_rotate_for_loops`): once the
    // back-edge targets `ForIter`, the unversioned fallback loop rotates to
    // `ForIterBack` and never re-enters the guard chain.
    let code = optimize(compile_fn(
        "xs = [1.0, 2.0, 3.0]\ntotal = 0.0\nfor x in xs:\n    total += x\n",
    ));
    let insns = &code.insns;
    let first_guard = insns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfIterNotIntRange(..)))
        .expect("module float sum loop must still emit versioning guards");
    let slow_for = insns[first_guard..]
        .iter()
        .position(|insn| matches!(insn, Insn::ForIter(..)))
        .map(|rel| first_guard + rel)
        .expect("unversioned ForIter must follow the guard chain");
    let slow_exit = jump_target(slow_for, &insns[slow_for]).expect("slow ForIter exit");
    let slow_back = slow_exit - 1;
    assert!(
        matches!(insns[slow_back], Insn::ForIterBack(_, _, _)),
        "unversioned fallback back-edge must rotate to ForIterBack (pc={slow_back}): {insns:?}"
    );
    assert_eq!(
        jump_target(slow_back, &insns[slow_back]),
        Some(slow_for + 1),
        "rotated fallback ForIterBack must jump to slow body start, not guard chain: {insns:?}"
    );
}

#[test]
fn unversioned_for_continue_and_dict_subscript_bypass_guard_chain() {
    // Module-scope `for` loop with `continue`: neither the `continue` edge nor
    // the back-edge may jump back into the guard block (#3732).  Pre-bind `x`
    // so sync-deferral accepts the branching body.
    let cont_code = optimize(compile_fn(
        "xs = [0.0, 1.0, 2.0]\nx = 0\ntotal = 0.0\nfor x in xs:\n    if x == 0:\n        continue\n    total += x\n",
    ));
    let insns = &cont_code.insns;
    let first_guard = insns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfIterNotIntRange(..)))
        .expect("branching for loop must emit range entry guard");
    let slow_for = insns[first_guard..]
        .iter()
        .position(|insn| matches!(insn, Insn::ForIter(..)))
        .map(|rel| first_guard + rel)
        .expect("unversioned ForIter must follow guard block");
    let slow_exit = jump_target(slow_for, &insns[slow_for]).expect("slow ForIter exit");
    for pc in slow_for..slow_exit {
        if let Some(target) = jump_target(pc, &insns[pc]) {
            assert!(
                target >= slow_for,
                "slow-loop pc {pc} ({:?}) must not re-enter guard block [{}..{}): target={target}, insns={insns:?}",
                insns[pc],
                first_guard,
                slow_for
            );
        }
    }
    assert!(
        matches!(insns[slow_exit - 1], Insn::ForIterBack(..)),
        "slow loop back-edge with continue must still rotate to ForIterBack: {insns:?}"
    );

    // Module-scope dict subscript loop (#3729 + #3732): failing `JumpIfNotSeq`
    // enters the slow `ForIter` once, and its rotated `ForIterBack` never
    // re-executes `JumpIfNotSeq`.
    let dict_code = optimize(compile_fn(
        "d = {0: 1, 1: 2, 2: 3}\ntotal = 0\nfor i in range(3):\n    total += d[i]\n",
    ));
    let dinsns = &dict_code.insns;
    let seq_guard = dinsns
        .iter()
        .position(|insn| matches!(insn, Insn::JumpIfNotSeq(..)))
        .expect("dict subscript loop must emit JumpIfNotSeq");
    let slow_for = jump_target(seq_guard, &dinsns[seq_guard]).expect("JumpIfNotSeq fail target");
    assert!(matches!(dinsns[slow_for], Insn::ForIter(..)));
    let slow_exit = jump_target(slow_for, &dinsns[slow_for]).expect("slow ForIter exit");
    let slow_back = slow_exit - 1;
    assert!(
        matches!(dinsns[slow_back], Insn::ForIterBack(..)),
        "dict-subscript fallback loop must rotate to ForIterBack: {dinsns:?}"
    );
    assert_eq!(
        jump_target(slow_back, &dinsns[slow_back]),
        Some(slow_for + 1),
        "dict-subscript fallback ForIterBack must bypass JumpIfNotSeq: {dinsns:?}"
    );
}

#[test]
fn unversioned_bottom_tested_len_header_and_inverted_continue_bypass_guard_chain() {
    // 1. Bottom-tested loop (`while True: body; if c: break`): slow conditional
    // back-edge must target `placement[head]`, not the entry guard block.
    let bt_input = vec![
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 0),
        Insn::SyncModuleGlobal(1, 0),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 1),
        Insn::CmpJumpIfFalse(0, BinaryOp::Eq, 2, -5),
        Insn::ReturnNone,
    ];
    let bt_res = versioned(bt_input, &[]);
    let bt_main = &bt_res.insns[..bt_res.source_prefix_len];
    let bt_slow_head = bt_main
        .iter()
        .position(|insn| matches!(insn, Insn::BinOpInPlace(..)))
        .expect("slow bottom-tested head");
    assert!(
        bt_slow_head > 0,
        "entry guards must precede slow head: {bt_main:?}"
    );
    let bt_slow_back = bt_slow_head + 4;
    assert_eq!(
        jump_target(bt_slow_back, &bt_main[bt_slow_back]),
        Some(bt_slow_head),
        "bottom-tested slow back-edge must bypass entry guards: {bt_main:?}"
    );

    // 2. `while i < len(xs):` (`LenHeaderWhile`): slow back-edge must jump to
    // the original `LoadGlobal len`, not back into the hoisted `JumpIfNotSeq` /
    // `JumpIfNotInt` / `JumpIfNotBuiltinLen` / `LenSeqOrExit` guard chain.
    let len_code = optimize(compile_fn(
        "xs = [1.0, 2.0, 3.0]\ni = 0\ntotal = 0.0\nwhile i < len(xs):\n    total += xs[i]\n    i += 1\n",
    ));
    let linsns = &len_code.insns;
    let len_guard_pc = linsns
        .iter()
        .position(|insn| matches!(insn, Insn::LenSeqOrExit(..)))
        .expect("len-header loop must emit LenSeqOrExit guard");
    let slow_head =
        jump_target(len_guard_pc, &linsns[len_guard_pc]).expect("LenSeqOrExit fail target");
    assert!(
        matches!(linsns[slow_head], Insn::LoadGlobal(..)),
        "LenSeqOrExit must deopt to slow LoadGlobal len: {linsns:?}"
    );
    let slow_cmp = slow_head + INT_LOOP_LEN_HEADER_TRIPLE;
    let slow_exit = jump_target(slow_cmp, &linsns[slow_cmp]).expect("slow header exit");
    let slow_back = slow_exit - 1;
    assert_eq!(
        jump_target(slow_back, &linsns[slow_back]),
        Some(slow_head),
        "len-header slow back-edge must jump directly to slow LoadGlobal len: {linsns:?}"
    );

    // 3. Inverted `while` loop with `continue`: slow `continue` must target
    // `placement[head]` (the slow header test), not the entry guard block.
    // Pre-bind `r0` ahead of the loop so sync-deferral accepts interior control flow.
    let inv_input = vec![
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, 7),
        Insn::CmpJumpIfFalse(0, BinaryOp::Eq, 2, 3),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::Jump(-5),
        Insn::BinOpImm(0, 0, BinaryOp::Add, 1, true),
        Insn::SyncModuleGlobal(0, 0),
        Insn::CmpJumpIfTrue(0, BinaryOp::Lt, 1, -7),
        Insn::ReturnNone,
    ];
    let inv_res = versioned(inv_input, &[]);
    let inv_main = &inv_res.insns[..inv_res.source_prefix_len];
    let inv_slow_head = inv_main
        .iter()
        .position(|insn| matches!(insn, Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 1, _)))
        .expect("slow inverted header");
    assert!(
        inv_slow_head > 1,
        "entry guards must precede slow header after pre-binding sync: {inv_main:?}"
    );
    let inv_slow_continue = inv_slow_head + 4;
    assert_eq!(
        jump_target(inv_slow_continue, &inv_main[inv_slow_continue]),
        Some(inv_slow_head),
        "inverted slow continue must jump to slow header, bypassing guards: {inv_main:?}"
    );
}

#[test]
fn external_entries_and_adjacent_candidates_still_route_through_guard_blocks() {
    // Layout:
    //   0: JumpIfFalse(r9 -> 2)         (external jump into candidate 1 head)
    //   1: LoadConst(r1, 0)
    //   2..=6: Candidate 1 (`ForIter` loop, exits to candidate 2 head at pc 7)
    //   7..=11: Candidate 2 (`ForIter` loop, exits to pc 12)
    //  12: JumpIfTrue(r9 -> 2)          (outer-loop back-edge to candidate 1 head)
    //  13: ReturnNone
    let input = vec![
        Insn::JumpIfFalse(9, 1),
        Insn::LoadConst(1, 0),
        Insn::ForIter(0, 0, 4),
        Insn::SyncModuleGlobal(0, 0),
        Insn::BinOpInPlace(1, 1, BinaryOp::Add, 0),
        Insn::SyncModuleGlobal(1, 1),
        Insn::Jump(-5),
        Insn::ForIter(2, 1, 4),
        Insn::SyncModuleGlobal(2, 2),
        Insn::BinOpInPlace(3, 3, BinaryOp::Add, 2),
        Insn::SyncModuleGlobal(3, 3),
        Insn::Jump(-5),
        Insn::JumpIfTrue(9, -11),
        Insn::ReturnNone,
    ];
    let res = versioned(input, &[Value::int(0)]);
    let main = &res.insns[..res.source_prefix_len];

    // Candidate 1's guard block starts immediately after pc 1, i.e., at pc 2.
    let cand1_guard_start = 2;
    assert!(
        matches!(main[cand1_guard_start], Insn::JumpIfIterNotIntRange(0, _)),
        "cand1 guard block must start at pc 2: {main:?}"
    );
    let cand1_slow_for = main[cand1_guard_start..]
        .iter()
        .position(|insn| matches!(insn, Insn::ForIter(0, 0, _)))
        .map(|rel| cand1_guard_start + rel)
        .expect("cand1 slow ForIter");
    let cand1_slow_back = cand1_slow_for + 4;
    let cand2_guard_start = cand1_slow_back + 1;
    assert!(
        matches!(main[cand2_guard_start], Insn::JumpIfIterNotIntRange(1, _)),
        "cand2 guard block must start right after cand1: {main:?}"
    );
    let cand2_slow_for = main[cand2_guard_start..]
        .iter()
        .position(|insn| matches!(insn, Insn::ForIter(2, 1, _)))
        .map(|rel| cand2_guard_start + rel)
        .expect("cand2 slow ForIter");
    let cand2_slow_back = cand2_slow_for + 4;
    let outer_back = cand2_slow_back + 1;

    // External forward jump enters candidate 1 through its guard block.
    assert_eq!(jump_target(0, &main[0]), Some(cand1_guard_start));
    // Outer-loop backward jump re-enters candidate 1 through its guard block.
    assert_eq!(
        jump_target(outer_back, &main[outer_back]),
        Some(cand1_guard_start)
    );
    // Candidate 1's exit into adjacent Candidate 2 enters through Candidate 2's guard block.
    assert_eq!(
        jump_target(cand1_slow_for, &main[cand1_slow_for]),
        Some(cand2_guard_start)
    );
    // Both candidates' internal back-edges bypass their own guard blocks.
    assert_eq!(
        jump_target(cand1_slow_back, &main[cand1_slow_back]),
        Some(cand1_slow_for)
    );
    assert_eq!(
        jump_target(cand2_slow_back, &main[cand2_slow_back]),
        Some(cand2_slow_for)
    );
}
