// ─── Int-loop region eligibility, guard discovery, and subscript checks ───────

use crate::bytecode::{Insn, InsnDesc, Reg};
use crate::optimizer::register_analysis::insn_reads_reg;
use crate::value::Value;

use super::super::types::{
    INT_LOOP_MAX_GUARDS, IntLoopCandidateKind, IntLoopRegionInsn, LenHoistSafety,
    classify_int_loop_region_insn, int_loop_arith_op, int_loop_cmp_op, int_loop_const_arith_op,
    int_loop_const_is_int, int_loop_imm_arith_op, int_loop_target, int_loop_writes_reg,
};
use super::detect::DetectedLoop;

/// Proven body-eligibility facts gathered from scanning a detected loop region.
pub(super) struct RegionEligibility {
    pub(super) walk_start: usize,
    pub(super) guards: Vec<Reg>,
    pub(super) seq_guards: Vec<Reg>,
    pub(super) syncs: Vec<(Reg, u16)>,
    pub(super) has_interior_control_flow: bool,
    pub(super) body_int_reads: Option<Vec<Reg>>,
}

struct WalkOutcome {
    guards: Vec<Reg>,
    syncs: Vec<(Reg, u16)>,
    subscripts: Vec<usize>,
    has_interior_control_flow: bool,
    len_header_is_non_mutating: bool,
}

fn push_unique_reg(regs: &mut Vec<Reg>, r: Reg) {
    if !regs.contains(&r) {
        regs.push(r);
    }
}

/// Walk `walk_start..=back` against the region instruction whitelist, collecting
/// int-guard candidates, deferred sync sites, subscript sites, and interior
/// control-flow / `len`-hoist flags.
fn walk_region_insns(
    insns: &[Insn],
    consts: &[Value],
    detected: &DetectedLoop,
    walk_start: usize,
) -> Option<WalkOutcome> {
    let h = detected.head;
    let back = detected.back;
    let len_seq = match detected.kind {
        IntLoopCandidateKind::LenHeaderWhile { seq, .. } => Some(seq),
        IntLoopCandidateKind::Inverted
        | IntLoopCandidateKind::BottomTested
        | IntLoopCandidateKind::ForIter { .. } => None,
    };
    // The index whose conditional is the loop's entry test.  A bottom-tested
    // loop has none: its first instruction is ordinary body code, so any
    // branch there is interior control flow.
    let header_test = if matches!(detected.kind, IntLoopCandidateKind::BottomTested) {
        usize::MAX
    } else {
        detected.hdr
    };

    let mut guards: Vec<Reg> = Vec::new();
    let mut syncs: Vec<(Reg, u16)> = Vec::new();
    // Old indices of `GetItem`s the fast copy may run as the deopting
    // `GetItemSeqIntOrExit`.
    let mut subscripts: Vec<usize> = Vec::new();
    let mut has_interior_control_flow = false;
    let mut len_header_is_non_mutating = true;

    for (i, insn) in insns.iter().enumerate().take(back + 1).skip(walk_start) {
        let policy = classify_int_loop_region_insn(insn)?;
        if let Some(seq) = len_seq
            && policy.len_hoist_safety(seq) != LenHoistSafety::ProvenNonMutating
        {
            len_header_is_non_mutating = false;
        }
        match policy {
            IntLoopRegionInsn::Copy { src, .. } => push_unique_reg(&mut guards, src),
            IntLoopRegionInsn::LoadConst { idx, .. } => {
                if !int_loop_const_is_int(consts, idx) {
                    return None;
                }
            }
            IntLoopRegionInsn::Binary { lhs, op, rhs, .. } => {
                if !int_loop_arith_op(&op) {
                    return None;
                }
                push_unique_reg(&mut guards, lhs);
                push_unique_reg(&mut guards, rhs);
            }
            IntLoopRegionInsn::BinaryImm { src, op, imm, .. } => {
                if !int_loop_imm_arith_op(&op, imm) {
                    return None;
                }
                push_unique_reg(&mut guards, src);
            }
            IntLoopRegionInsn::BinaryConst { src, op, idx, .. } => {
                if !int_loop_const_arith_op(consts, &op, idx) || !int_loop_const_is_int(consts, idx)
                {
                    return None;
                }
                push_unique_reg(&mut guards, src);
            }
            IntLoopRegionInsn::Compare {
                lhs,
                op,
                rhs,
                offset,
            } => {
                let continue_edge = offset < 0 && (i as i64 + 1 + i64::from(offset)) == h as i64;
                if !int_loop_cmp_op(&op)
                    || (i != header_test && i != back && offset < 0 && !continue_edge)
                {
                    return None;
                }
                has_interior_control_flow |= i != header_test && i != back;
                push_unique_reg(&mut guards, lhs);
                push_unique_reg(&mut guards, rhs);
            }
            IntLoopRegionInsn::CompareConst {
                lhs,
                op,
                idx,
                offset,
            } => {
                let continue_edge = offset < 0 && (i as i64 + 1 + i64::from(offset)) == h as i64;
                if !int_loop_cmp_op(&op)
                    || !int_loop_const_is_int(consts, idx)
                    || (i != header_test && i != back && offset < 0 && !continue_edge)
                {
                    return None;
                }
                has_interior_control_flow |= i != header_test && i != back;
                push_unique_reg(&mut guards, lhs);
            }
            IntLoopRegionInsn::Truthiness { reg, offset } => {
                let continue_edge = offset < 0 && (i as i64 + 1 + i64::from(offset)) == h as i64;
                if i != header_test && i != back && offset < 0 && !continue_edge {
                    return None;
                }
                has_interior_control_flow |= i != header_test && i != back;
                push_unique_reg(&mut guards, reg);
            }
            IntLoopRegionInsn::Jump { offset } => {
                let is_forrange_backedge =
                    i == back && matches!(detected.kind, IntLoopCandidateKind::ForIter { .. });
                // A backward jump to the region head is a `continue`; any
                // other backward jump is a nested loop's back-edge and only
                // innermost regions are versioned.
                let continue_edge = offset < 0 && (i as i64 + 1 + i64::from(offset)) == h as i64;
                if offset < 0 && !is_forrange_backedge && !continue_edge {
                    return None;
                }
                has_interior_control_flow |= i != header_test && i != back;
            }
            IntLoopRegionInsn::Subscript { dst, obj, idx } => {
                // Admitted through a mid-loop side exit: the fast copy runs
                // the deopting `GetItemSeqIntOrExit` and guards its result.
                if dst == obj || dst == idx {
                    return None;
                }
                subscripts.push(i);
            }
            IntLoopRegionInsn::Sync { reg, name_idx } => {
                if !syncs.contains(&(reg, name_idx)) {
                    syncs.push((reg, name_idx));
                }
            }
            IntLoopRegionInsn::PairUnpack { base } => {
                // Only the unpack the pair cursor fills: anywhere else an
                // `Unpack` iterates an arbitrary object.
                if i != h + 1 || detected.pair_base != Some(base) {
                    return None;
                }
            }
        }
    }

    Some(WalkOutcome {
        guards,
        syncs,
        subscripts,
        has_interior_control_flow,
        len_header_is_non_mutating,
    })
}

/// Validate `GetItem` subscripts inside the region, collecting invariant base
/// sequence guards and stripping subscript results from entry int guards.
fn collect_subscript_seq_guards(
    insns: &[Insn],
    descs: &[InsnDesc],
    detected: &DetectedLoop,
    walk_start: usize,
    subscripts: &[usize],
    guards: &mut Vec<Reg>,
) -> Option<Vec<Reg>> {
    let mut seq_guards: Vec<Reg> = Vec::new();
    for &si in subscripts {
        let Insn::GetItem(dst, obj, _) = insns[si] else {
            unreachable!("only GetItem sites are recorded as subscripts");
        };
        if insns[detected.head..si]
            .iter()
            .any(|insn| insn_reads_reg(insn, descs, dst))
        {
            return None;
        }
        // Entry-guarding the subscript base with `JumpIfNotSeq(obj)` is
        // valid only when `obj` is invariant across the loop region (#3729):
        // reject if the header (`ForIter`) or any body instruction writes it.
        let header_writes_obj = matches!(detected.kind, IntLoopCandidateKind::ForIter { .. })
            && int_loop_writes_reg(&insns[detected.head], obj);
        let region_writes_obj =
            (walk_start..=detected.back).any(|j| int_loop_writes_reg(&insns[j], obj));
        if header_writes_obj || region_writes_obj {
            return None;
        }
        push_unique_reg(&mut seq_guards, obj);
        guards.retain(|g| *g != dst);
    }
    Some(seq_guards)
}

/// Returns `true` when register `g`'s entry value is dead because it is
/// defined by a whitelisted int-family instruction before any read and before
/// any branch could skip past that definition.
fn entry_state_is_dead(
    insns: &[Insn],
    descs: &[InsnDesc],
    walk_start: usize,
    back: usize,
    g: Reg,
) -> bool {
    let defines_int_family = |insn: &Insn| {
        matches!(
            insn,
            Insn::LoadConst(dst, _)
                | Insn::Move(dst, _)
                | Insn::BinOp(dst, ..)
                | Insn::BinOpInPlace(dst, ..)
                | Insn::BinOpImm(dst, ..)
                | Insn::BinOpConst(dst, ..)
            if *dst == g
        )
    };
    for d in walk_start..=back {
        if insn_reads_reg(&insns[d], descs, g) {
            return false;
        }
        if defines_int_family(&insns[d]) {
            return (walk_start..d)
                .all(|b| int_loop_target(b, &insns[b]).is_none_or(|t| t <= d || t > back));
        }
    }
    false
}

/// Run the region instruction walk and post-walk guard/subscript/budget checks
/// for `detected`.
pub(super) fn check_region_eligibility(
    insns: &[Insn],
    descs: &[InsnDesc],
    consts: &[Value],
    detected: &DetectedLoop,
) -> Option<RegionEligibility> {
    let walk_start = match detected.kind {
        // The ForIter header is not in the body whitelist; the runtime
        // iterator-slot guard owns its semantics.
        IntLoopCandidateKind::ForIter { .. } => detected.head + 1,
        IntLoopCandidateKind::Inverted
        | IntLoopCandidateKind::BottomTested
        | IntLoopCandidateKind::LenHeaderWhile { .. } => detected.hdr,
    };

    let WalkOutcome {
        mut guards,
        syncs,
        subscripts,
        has_interior_control_flow,
        len_header_is_non_mutating,
    } = walk_region_insns(insns, consts, detected, walk_start)?;

    if let IntLoopCandidateKind::ForIter { .. } = detected.kind
        && let Insn::ForIter(dst, _, _) = &insns[detected.head]
    {
        guards.retain(|g| g != dst);
    }
    // Snapshot the registers read by int-guarded region instructions before
    // stripping pair scratch regs and dead-on-entry locals so pair
    // direct-unpack analysis knows which fast locals need per-iteration
    // `JumpIfNotInt` side exits.
    let body_int_reads = detected.pair_base.map(|_| guards.clone());
    if let Some(base) = detected.pair_base {
        let elements = [base, base + 1];
        guards.retain(|g| !elements.contains(g));
        if has_interior_control_flow {
            return None;
        }
    }
    if let IntLoopCandidateKind::LenHeaderWhile { callee, .. } = detected.kind {
        let touches = |i: usize, r: Reg| {
            insn_reads_reg(&insns[i], descs, r) || int_loop_writes_reg(&insns[i], r)
        };
        if (detected.hdr + 1..=detected.back).any(|i| touches(i, callee) || touches(i, callee + 1))
            || insn_reads_reg(&insns[detected.hdr], descs, callee + 1)
            || syncs.iter().any(|&(r, _)| r == callee || r == callee + 1)
        {
            return None;
        }
        guards.retain(|g| *g != callee);
    }

    let seq_guards =
        collect_subscript_seq_guards(insns, descs, detected, walk_start, &subscripts, &mut guards)?;
    if has_interior_control_flow && !subscripts.is_empty() {
        return None;
    }

    // Any body temporary defined before it is read via a whitelisted
    // int-family operation needs no entry guard.
    guards.retain(|g| !entry_state_is_dead(insns, descs, walk_start, detected.back, *g));
    // A register cannot be both an exact `int` and an exact `list`/`tuple`,
    // so decline candidates that would require contradictory entry guards.
    if seq_guards.iter().any(|r| guards.contains(r))
        || !len_header_is_non_mutating
        || guards.len() + seq_guards.len() > INT_LOOP_MAX_GUARDS
    {
        return None;
    }

    Some(RegionEligibility {
        walk_start,
        guards,
        seq_guards,
        syncs,
        has_interior_control_flow,
        body_int_reads,
    })
}
