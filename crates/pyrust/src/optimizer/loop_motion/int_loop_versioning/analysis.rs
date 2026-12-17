// ─── Int-loop candidate discovery, eligibility, and soundness checks ──────────

mod detect;
mod eligibility;
mod latch_fusion;
mod pair_unpack;
mod sync;

use std::collections::HashMap;

use crate::bytecode::{Insn, InsnDesc, Reg};
use crate::value::Value;

use super::closed_form::closed_form_for;
use super::types::{
    ClosedForm, IntLoopCandidate, IntLoopCandidateKind, IntLoopFastVariant, IntLoopPairUnpack,
};
use detect::{
    DetectedLoop, collect_bottom_tested_backs, detect_loop_at, has_external_interior_entry,
};
use eligibility::check_region_eligibility;
use latch_fusion::analyze_latch_fusion;
use pair_unpack::analyze_pair_unpack;
use sync::resolve_deferred_syncs;

#[cfg(test)]
pub(in crate::optimizer) use sync::stub_sync_sources;

/// Choose the ordered fast-path variants (and optional closed form) to emit for
/// an eligible int-loop candidate.
fn select_fast_variants(
    insns: &[Insn],
    consts: &[Value],
    names: &[pyrust_core::Symbol],
    reaching_const_reads: &HashMap<(usize, Reg), u16>,
    detected: &DetectedLoop,
    has_interior_control_flow: bool,
    pair: Option<&IntLoopPairUnpack>,
) -> (Vec<IntLoopFastVariant>, Option<ClosedForm>) {
    let mut variants = match detected.kind {
        IntLoopCandidateKind::Inverted
        | IntLoopCandidateKind::BottomTested
        | IntLoopCandidateKind::LenHeaderWhile { .. } => {
            vec![IntLoopFastVariant::Plain]
        }
        IntLoopCandidateKind::ForIter { .. } => match pair {
            Some(p) if p.first_needs_int => vec![
                IntLoopFastVariant::EnumerateCursor,
                IntLoopFastVariant::PairCursor,
            ],
            Some(_) => vec![IntLoopFastVariant::PairCursor],
            None if has_interior_control_flow => vec![IntLoopFastVariant::IntRange],
            None => vec![IntLoopFastVariant::IntRange, IntLoopFastVariant::IndexedSeq],
        },
    };
    let closed_form = match detected.kind {
        IntLoopCandidateKind::ForIter { .. } if pair.is_some() => None,
        IntLoopCandidateKind::ForIter { slot } => closed_form_for(
            insns,
            consts,
            names,
            reaching_const_reads,
            detected.head,
            detected.back,
            slot,
        ),
        IntLoopCandidateKind::Inverted
        | IntLoopCandidateKind::BottomTested
        | IntLoopCandidateKind::LenHeaderWhile { .. } => None,
    };
    if closed_form.is_some() {
        variants.insert(0, IntLoopFastVariant::ClosedForm);
    }
    (variants, closed_form)
}

/// Scan `insns` for eligible innermost int-loop versioning candidates.
pub(super) fn find_int_loop_candidates(
    insns: &[Insn],
    descs: &[InsnDesc],
    consts: &[Value],
    names: &[pyrust_core::Symbol],
    num_locals: u32,
    num_regs: &mut u32,
    reaching_const_reads: &HashMap<(usize, Reg), u16>,
) -> Vec<IntLoopCandidate> {
    let n = insns.len();
    let mut candidates: Vec<IntLoopCandidate> = Vec::new();
    let bottom_tested_backs = collect_bottom_tested_backs(insns);
    let mut h = 0usize;

    while h < n {
        let Some(detected) = detect_loop_at(insns, names, num_locals, h, &bottom_tested_backs)
        else {
            h += 1;
            continue;
        };
        let Some(elig) = check_region_eligibility(insns, descs, consts, &detected) else {
            h += 1;
            continue;
        };
        let Some(syncs) = resolve_deferred_syncs(
            insns,
            &detected,
            elig.walk_start,
            num_locals,
            elig.has_interior_control_flow,
            &elig.syncs,
        ) else {
            h += 1;
            continue;
        };
        let pair = analyze_pair_unpack(
            insns,
            descs,
            num_locals,
            &detected,
            elig.body_int_reads.as_deref(),
            &syncs,
        );
        let fusion = analyze_latch_fusion(insns, consts, &detected, *num_regs);
        if syncs.is_empty() && !fusion.has_fusion() {
            h += 1;
            continue;
        }
        if has_external_interior_entry(insns, detected.head, detected.back) {
            h += 1;
            continue;
        }

        if fusion.const_fuse.is_some() {
            *num_regs += 1;
        }
        let (variants, closed_form) = select_fast_variants(
            insns,
            consts,
            names,
            reaching_const_reads,
            &detected,
            elig.has_interior_control_flow,
            pair.as_ref(),
        );
        candidates.push(IntLoopCandidate {
            kind: detected.kind,
            head: detected.head,
            back: detected.back,
            guards: elig.guards,
            seq_guards: elig.seq_guards,
            syncs,
            pair,
            const_fuse: fusion.const_fuse,
            variants,
            closed_form,
            counted_latch: fusion.counted_latch,
            continue_latches: fusion.continue_latches,
        });
        h = detected.back + 1;
    }

    candidates
}
