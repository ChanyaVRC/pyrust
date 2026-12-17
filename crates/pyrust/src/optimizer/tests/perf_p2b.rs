use super::*;

#[test]
fn const_branch_elim_folds_str_method_assert_after_cmpjump_fusion() {
    let code = optimize(compile_fn(
        "def f():\n    assert 'Hi'.casefold() == 'hi'\n    return 1\n",
    ));
    assert_eq!(code.fn_protos.len(), 1);
    let f_insns = &code.fn_protos[0].code.insns;
    assert!(
        !f_insns.iter().any(|i| matches!(
            i,
            Insn::CallMethod { .. }
                | Insn::CmpJumpIfFalseConst(..)
                | Insn::CmpJumpIfTrueConst(..)
                | Insn::JumpIfFalse(..)
                | Insn::JumpIfTrue(..)
                | Insn::RaiseAssert(_)
        )),
        "expected constant str-method assert to fold completely, got: {f_insns:?}"
    );
}

#[test]
fn const_branch_elim_folds_negated_str_method_assert() {
    let code = optimize(compile_fn(
        "def f():\n    assert not ('Hi'.casefold() != 'hi')\n    return 42\n",
    ));
    assert_eq!(code.fn_protos.len(), 1);
    let f_insns = &code.fn_protos[0].code.insns;
    assert!(
        !f_insns.iter().any(|i| matches!(
            i,
            Insn::CallMethod { .. }
                | Insn::CmpJumpIfFalseConst(..)
                | Insn::CmpJumpIfTrueConst(..)
                | Insn::JumpIfFalse(..)
                | Insn::JumpIfTrue(..)
                | Insn::RaiseAssert(_)
        )),
        "expected negated constant str-method assert to fold completely, got: {f_insns:?}"
    );
}

#[test]
fn const_branch_elim_keeps_failing_str_method_assert_raise() {
    let code = optimize(compile_fn(
        "def f():\n    assert 'Hi'.casefold() == 'no'\n    return 1\n",
    ));
    assert_eq!(code.fn_protos.len(), 1);
    let f_insns = &code.fn_protos[0].code.insns;
    assert!(
        f_insns.iter().any(|i| matches!(i, Insn::RaiseAssert(_))),
        "failing constant assert must still raise AssertionError: {f_insns:?}"
    );
    assert!(
        !f_insns.iter().any(|i| matches!(
            i,
            Insn::CmpJumpIfFalseConst(..) | Insn::CmpJumpIfTrueConst(..)
        )),
        "failing constant assert branch should be folded away: {f_insns:?}"
    );
}

#[test]
fn compact_all_true_fast_path_preserves_stream_identically() {
    let insns = vec![
        Insn::LoadConst(0, 0),
        Insn::JumpIfFalse(0, 1),
        Insn::Return(0),
        Insn::ReturnNone,
    ];
    let keep = vec![true; insns.len()];
    assert_eq!(compact(insns.clone(), &keep), insns);
}

#[test]
fn jump_threading_handles_long_forward_chains_lazily() {
    // 5-hop forward Jump chain (> 2 hops triggers lazy visited HashSet).
    let insns = vec![
        Insn::JumpIfFalse(0, 0), // 0 -> 1 -> 2 -> 3 -> 4 -> 5 -> 6 (ReturnNone)
        Insn::Jump(0),           // 1 -> 2
        Insn::Jump(0),           // 2 -> 3
        Insn::Jump(0),           // 3 -> 4
        Insn::Jump(0),           // 4 -> 5
        Insn::Jump(0),           // 5 -> 6
        Insn::ReturnNone,        // 6
    ];
    let out = pass_thread_jumps(insns);
    assert_eq!(out[0], Insn::JumpIfFalse(0, 5));
    assert_eq!(out[1], Insn::Jump(4));
    assert_eq!(out[5], Insn::Jump(0));
}

#[test]
fn cmpjump_fusion_handles_many_assertions_and_over_64_multi_read_temps() {
    use crate::ast::BinaryOp;
    // Construct 80 distinct multi-read temp registers (> 64 to exercise chunking),
    // each used in two sequential `BinOp(t, a, Eq, b) + JumpIfFalse(t, 1); RaiseAssert`
    // assertions so every temp has read_count == 2 and enters the chunked-u64
    // backward CFG liveness pass.
    let num_locals = 2u32;
    let num_temps = 80u32;
    let mut insns = Vec::new();
    for pass_round in 0..2 {
        for k in 0..num_temps {
            let t = num_locals + k;
            insns.push(Insn::BinOp(t, 0, BinaryOp::Eq, 1));
            insns.push(Insn::JumpIfFalse(t, 1));
            insns.push(Insn::Jump(1));
            insns.push(Insn::RaiseAssert(NO_ASSERT_MSG));
            // On the last temp of round 1, leave a live read on the fallthrough
            // path to verify liveness still blocks fusion accurately across chunks.
            if pass_round == 1 && k == num_temps - 1 {
                insns.push(Insn::Return(t));
            }
        }
    }
    insns.push(Insn::ReturnNone);

    let out = pass_cmpjump_fusion(
        insns,
        &mut SourceLocs::empty(),
        &[],
        num_locals,
        &mut BytecodeCtx::new(),
    );
    let fused_count = out
        .iter()
        .filter(|i| matches!(i, Insn::CmpJumpIfFalse(..)))
        .count();
    // 2 * 80 = 160 candidates total; all except the final live-temp one fuse (159).
    assert_eq!(
        fused_count,
        (2 * num_temps - 1) as usize,
        "expected 159 fused comparisons and 1 preserved live temp"
    );
}

#[test]
fn licm_still_hoists_second_round_when_header_load_const_is_hoisted() {
    use crate::ast::BinaryOp;
    // Loop header (pc 0) is itself a hoistable temp LoadConst followed by a
    // CmpJumpIfFalse and a second hoistable temp LoadConst in the body:
    //   0: LoadConst(5, 0)         <- hoisted in round 1 (advances header to pc 1)
    //   1: CmpJumpIfFalse(0, Lt, 5, 3)
    //   2: LoadConst(6, 1)         <- hoisted in round 2 (newly in post-header prefix)
    //   3: BinOp(0, 0, Add, 6)
    //   4: Jump(-5)                <- back-edge to pc 0
    //   5: Return(0)
    let insns = vec![
        Insn::LoadConst(5, 0),
        Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 5, 3),
        Insn::LoadConst(6, 1),
        Insn::BinOp(0, 0, BinaryOp::Add, 6),
        Insn::Jump(-5),
        Insn::Return(0),
    ];
    let out = pass_licm(
        insns,
        &mut SourceLocs::empty(),
        &[],
        2,
        &mut BytecodeCtx::new(),
    );
    assert!(
        matches!(out[0], Insn::LoadConst(5, 0)),
        "first LoadConst must be hoisted to pre-header: {out:?}"
    );
    assert!(
        matches!(out[1], Insn::LoadConst(6, 1)),
        "second LoadConst must be hoisted in round 2 after header LoadConst moved: {out:?}"
    );
    assert!(
        matches!(out[2], Insn::CmpJumpIfFalse(0, BinaryOp::Lt, 5, _)),
        "CmpJumpIfFalse becomes the new loop header at pc 2: {out:?}"
    );
}

#[test]
fn int_loop_version_gating_preserves_non_range_loops() {
    // 1. `while` loop (no ForIter, no "range" in names) must still be versioned.
    let while_code = optimize(compile_fn(
        "def f(n):\n    i = 0\n    s = 0\n    while i < n:\n        s += i\n        i += 1\n    return s\n",
    ));
    let w_insns = &while_code.fn_protos[0].code.insns;
    assert!(
        w_insns.iter().any(|i| matches!(i, Insn::JumpIfNotInt(..))),
        "while loop must still be versioned without ForIter/range: {w_insns:?}"
    );

    // 2. `for x in xs` at module scope (ForIter without "range" in names) must
    // still be versioned (its deferred `SyncModuleGlobal` makes it profitable).
    let seq_code = optimize(compile_fn(
        "xs = [1, 2, 3]\ntotal = 0\nfor x in xs:\n    total += x\n",
    ));
    let s_insns = &seq_code.insns;
    assert!(
        s_insns
            .iter()
            .any(|i| matches!(i, Insn::JumpIfIterNotIndexedSeq(..))),
        "for-seq loop must still be versioned without 'range' in names: {s_insns:?}"
    );
}
