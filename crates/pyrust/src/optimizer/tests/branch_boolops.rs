// ── Branch-context and/or/not lowering (#3730) ──────────────────────────────

use super::*;

fn optimized_fn(src: &str) -> FnCode {
    let optimized = optimize(compile_fn(src));
    (*optimized.fn_protos[0].code).clone()
}

fn count(code: &FnCode, pred: impl Fn(&Insn) -> bool) -> usize {
    code.insns.iter().filter(|insn| pred(insn)).count()
}

fn is_plain_cond_jump(insn: &Insn) -> bool {
    matches!(insn, Insn::JumpIfFalse(..) | Insn::JumpIfTrue(..))
}

fn is_cmp_cond_jump(insn: &Insn) -> bool {
    matches!(
        insn,
        Insn::CmpJumpIfFalse(..)
            | Insn::CmpJumpIfTrue(..)
            | Insn::CmpJumpIfFalseConst(..)
            | Insn::CmpJumpIfTrueConst(..)
    )
}

#[test]
fn while_and_of_comparisons_fuses_each_operand_into_a_cmp_jump() {
    // The insertion-sort inner loop: both comparisons branch straight to the
    // loop exit, so no merged truth value is materialized and both fuse.
    let code = optimized_fn(
        "def f(xs, key, j):\n    while j >= 0 and xs[j] > key:\n        xs[j + 1] = xs[j]\n        j -= 1\n    return j\n",
    );
    assert_eq!(
        count(&code, is_plain_cond_jump),
        0,
        "no materialized truth value may be tested: {:?}",
        code.insns
    );
    assert!(
        count(&code, is_cmp_cond_jump) >= 2,
        "both comparisons must fuse into CmpJump*: {:?}",
        code.insns
    );
    assert_eq!(
        count(&code, |insn| matches!(insn, Insn::Move(..))),
        0,
        "the condition must not copy an operand into a merged result: {:?}",
        code.insns
    );
}

#[test]
fn if_or_of_names_tests_each_operand_once() {
    // `if a or b:` → `JumpIfTrue(a) → body; JumpIfFalse(b) → skip`: each
    // operand's truth is tested exactly once and nothing is copied.
    let code = optimized_fn("def f(a, b):\n    if a or b:\n        return 1\n    return 2\n");
    assert_eq!(
        count(&code, is_plain_cond_jump),
        2,
        "one truth test per operand: {:?}",
        code.insns
    );
    assert_eq!(
        count(&code, |insn| matches!(insn, Insn::Move(..))),
        0,
        "no merged result register: {:?}",
        code.insns
    );
}

#[test]
fn not_flips_the_branch_sense_instead_of_negating_a_value() {
    for src in [
        "def f(a, b):\n    if not (a and b):\n        return 1\n    return 2\n",
        "def f(a, b):\n    assert not a or b\n    return 2\n",
        "def f(a, b):\n    return 1 if not a and not b else 2\n",
    ] {
        let code = optimized_fn(src);
        assert_eq!(
            count(&code, |insn| matches!(insn, Insn::UnaryOp(..))),
            0,
            "`not` must be folded into the jumps for {src:?}: {:?}",
            code.insns
        );
        assert_eq!(
            count(&code, is_plain_cond_jump),
            2,
            "one truth test per operand for {src:?}: {:?}",
            code.insns
        );
    }
}

#[test]
fn chained_comparison_in_a_branch_tests_each_link_once() {
    // `if a < b < c:` tests each link once; the first link no longer flows
    // through a merged register that the `if` would test a second time.
    let code = optimized_fn("def f(a, b, c):\n    if a < b < c:\n        return 1\n    return 2\n");
    assert_eq!(
        count(&code, is_plain_cond_jump),
        0,
        "every link must fuse into a CmpJump*: {:?}",
        code.insns
    );
    assert_eq!(
        count(&code, is_cmp_cond_jump),
        2,
        "one fused jump per link: {:?}",
        code.insns
    );
}

#[test]
fn rotated_compound_while_closes_with_one_conditional_back_edge() {
    // The compiler re-tests a compound `while` condition at the bottom, so the
    // optimized loop has no unconditional back-edge and every test is fused.
    let code = optimized_fn(
        "def f(xs, n):\n    i = 0\n    while i < n and xs[i] >= 0:\n        i += 1\n    return i\n",
    );
    assert!(
        !code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::Jump(off) if *off < 0)),
        "no unconditional back-edge: {:?}",
        code.insns
    );
    assert_eq!(
        count(&code, |insn| is_cmp_cond_jump(insn)
            && insn_jump_off(insn).is_some_and(|off| off < 0)),
        1,
        "exactly one fused conditional back-edge: {:?}",
        code.insns
    );
    assert_eq!(
        count(&code, is_plain_cond_jump),
        0,
        "every test must fuse: {:?}",
        code.insns
    );
}
