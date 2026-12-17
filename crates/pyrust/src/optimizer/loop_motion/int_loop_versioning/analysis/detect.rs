// ─── Int-loop header, back-edge, and exterior-entry detection ─────────────────

use std::collections::HashMap;

use crate::bytecode::{Insn, Reg};
use crate::optimizer::control_flow::insn_jump_off;

use super::super::types::{
    INT_LOOP_LEN_HEADER_TRIPLE, INT_LOOP_MAX_REGION, IntLoopCandidateKind, int_loop_target,
};

/// A detected candidate loop region before body eligibility and fusion checks.
pub(super) struct DetectedLoop {
    pub(super) kind: IntLoopCandidateKind,
    pub(super) head: usize,
    pub(super) hdr: usize,
    pub(super) back: usize,
    pub(super) pair_base: Option<Reg>,
}

/// Collect conditional back-edges keyed by loop head: the last conditional jump
/// that returns to each index. A head with no separate header test is a
/// bottom-tested loop candidate.
pub(super) fn collect_bottom_tested_backs(insns: &[Insn]) -> HashMap<usize, usize> {
    let mut bottom_tested_backs: HashMap<usize, usize> = HashMap::new();
    for (b, insn) in insns.iter().enumerate() {
        if matches!(
            insn,
            Insn::CmpJumpIfFalse(..)
                | Insn::CmpJumpIfTrue(..)
                | Insn::CmpJumpIfFalseConst(..)
                | Insn::CmpJumpIfTrueConst(..)
                | Insn::JumpIfFalse(..)
                | Insn::JumpIfTrue(..)
        ) && let Some(off) = insn_jump_off(insn)
            && off < 0
        {
            let target = b as i64 + 1 + i64::from(off);
            if target >= 0 {
                bottom_tested_backs.insert(target as usize, b);
            }
        }
    }
    bottom_tested_backs
}

/// Detect the `LoadGlobal len` + `Move` + `Call` triple a `while … len(seq)`
/// header opens with, returning `(callee, seq, name_idx)`.
///
/// This only *proposes* that the call computes a built-in length: the name is
/// matched textually and the value it resolves to is checked at runtime by
/// `JumpIfNotBuiltinLen`.
fn detect_len_header(
    insns: &[Insn],
    names: &[pyrust_core::Symbol],
    num_locals: u32,
    h: usize,
) -> Option<(Reg, Reg, u16)> {
    let Insn::LoadGlobal(callee, name_idx) = insns[h] else {
        return None;
    };
    if names.get(usize::from(name_idx)).map(|s| s.as_str()) != Some("len") {
        return None;
    }
    // The call convention places the sole argument at `callee + 1`.  Both
    // registers must be call scratch: the copy never materialises the
    // argument slot and leaves `callee` holding the native length, which
    // would be visible through the namespace mirror if either aliased a
    // module fast-local.
    if callee < num_locals {
        return None;
    }
    let seq = match insns.get(h + 1)? {
        Insn::Move(dst, src) if *dst == callee + 1 => *src,
        _ => return None,
    };
    if seq == callee || seq == callee + 1 {
        return None;
    }
    match insns.get(h + 2)? {
        Insn::Call(base, 1) | Insn::CallMemo(base, 1) if *base == callee => {
            Some((callee, seq, name_idx))
        }
        _ => None,
    }
}

/// Check whether the instruction at `hdr + k` is a matching back-edge for the
/// candidate loop shape rooted at `h`.
///
/// An inverted while re-checks its condition at the body end (the shape
/// produced by `pass_loop_inversion`); a for-range returns to its `ForIter`,
/// and a `len` header to its `LoadGlobal`, with an unconditional `Jump`. A
/// bottom-tested loop closes with a conditional jump straight back to its first
/// instruction.
fn back_targets_body(
    insns: &[Insn],
    h: usize,
    kind: &IntLoopCandidateKind,
    hdr: usize,
    k: usize,
) -> bool {
    let back = hdr + k;
    match (kind, insns.get(back)) {
        (
            IntLoopCandidateKind::Inverted,
            Some(
                Insn::CmpJumpIfFalse(_, _, _, kb)
                | Insn::CmpJumpIfTrue(_, _, _, kb)
                | Insn::CmpJumpIfFalseConst(_, _, _, kb)
                | Insn::CmpJumpIfTrueConst(_, _, _, kb)
                | Insn::JumpIfFalse(_, kb)
                | Insn::JumpIfTrue(_, kb),
            ),
        ) => *kb == -(k as i32),
        (
            IntLoopCandidateKind::BottomTested,
            Some(
                Insn::CmpJumpIfFalse(_, _, _, kb)
                | Insn::CmpJumpIfTrue(_, _, _, kb)
                | Insn::CmpJumpIfFalseConst(_, _, _, kb)
                | Insn::CmpJumpIfTrueConst(_, _, _, kb)
                | Insn::JumpIfFalse(_, kb)
                | Insn::JumpIfTrue(_, kb),
            ),
        ) => *kb == -(k as i32 + 1),
        (IntLoopCandidateKind::ForIter { .. }, Some(Insn::Jump(kb))) => *kb == -(k as i32 + 1),
        (IntLoopCandidateKind::LenHeaderWhile { .. }, Some(Insn::Jump(kb))) => {
            (back as i64 + 1 + i64::from(*kb)) == h as i64
        }
        _ => false,
    }
}

/// Try to match an int-loop candidate header and matching back-edge starting at
/// instruction `h`.
pub(super) fn detect_loop_at(
    insns: &[Insn],
    names: &[pyrust_core::Symbol],
    num_locals: u32,
    h: usize,
    bottom_tested_backs: &HashMap<usize, usize>,
) -> Option<DetectedLoop> {
    let n = insns.len();
    // Header: forward conditional jump (inverted while), ForIter (for-range),
    // or the `len(seq)` call triple that precedes a never-inverted
    // `while i < len(seq)` comparison.
    let (mut kind, mut hdr, mut k) = match &insns[h] {
        Insn::CmpJumpIfFalse(_, _, _, k)
        | Insn::CmpJumpIfTrue(_, _, _, k)
        | Insn::CmpJumpIfFalseConst(_, _, _, k)
        | Insn::CmpJumpIfTrueConst(_, _, _, k)
        | Insn::JumpIfFalse(_, k)
        | Insn::JumpIfTrue(_, k)
            if *k > 1 =>
        {
            (IntLoopCandidateKind::Inverted, h, *k as usize)
        }
        Insn::ForIter(_, slot, k) if *k > 1 => (
            IntLoopCandidateKind::ForIter { slot: *slot },
            h,
            *k as usize,
        ),
        Insn::LoadGlobal(..) => {
            let hdr = h + INT_LOOP_LEN_HEADER_TRIPLE;
            // The comparison must read the length the triple produced;
            // otherwise the call's result is used for something the copy does
            // not model and eliding the call would be wrong.
            match (
                detect_len_header(insns, names, num_locals, h),
                insns.get(hdr),
            ) {
                (
                    Some((callee, seq, name_idx)),
                    Some(Insn::CmpJumpIfFalse(a, _, b, k) | Insn::CmpJumpIfTrue(a, _, b, k)),
                ) if *k > 1 && (*a == callee || *b == callee) => (
                    IntLoopCandidateKind::LenHeaderWhile {
                        callee,
                        seq,
                        name_idx,
                    },
                    hdr,
                    *k as usize,
                ),
                _ => return None,
            }
        }
        _ => match bottom_tested_backs.get(&h) {
            Some(&b) if b > h => (IntLoopCandidateKind::BottomTested, h, b - h),
            _ => return None,
        },
    };

    // A head whose first instruction merely looks like a loop header (a
    // forward conditional inside the body) may still close a bottom-tested
    // loop.
    if !back_targets_body(insns, h, &kind, hdr, k)
        && !matches!(kind, IntLoopCandidateKind::BottomTested)
        && let Some(&b) = bottom_tested_backs.get(&h)
        && b > h
    {
        kind = IntLoopCandidateKind::BottomTested;
        hdr = h;
        k = b - h;
    }
    let back = hdr + k;
    if back >= n || back - h > INT_LOOP_MAX_REGION || !back_targets_body(insns, h, &kind, hdr, k) {
        return None;
    }

    // `for a, b in …`: the header's `ForIter` is immediately followed by a
    // two-target `Unpack` of its destination.  The pair guard's cursors store
    // the elements straight into the unpack registers.
    let pair_base = match (&kind, &insns[h], insns.get(h + 1)) {
        (
            IntLoopCandidateKind::ForIter { .. },
            Insn::ForIter(dst, _, _),
            Some(Insn::Unpack(base, src, 2)),
        ) if src == dst
            && h + 1 < back
            && base.checked_add(1).is_some_and(|second| second != *dst)
            && base != dst =>
        {
            Some(*base)
        }
        _ => None,
    };

    Some(DetectedLoop {
        kind,
        head: h,
        hdr,
        back,
        pair_base,
    })
}

/// Returns `true` when any jump outside `head..=back` targets an interior
/// instruction `(head + 1)..=back`, disqualifying the loop region.
pub(super) fn has_external_interior_entry(insns: &[Insn], head: usize, back: usize) -> bool {
    for (i, insn) in insns.iter().enumerate() {
        if (head..=back).contains(&i) {
            continue;
        }
        if let Some(t) = int_loop_target(i, insn)
            && t > head
            && t <= back
        {
            return true;
        }
    }
    false
}
