// ─── Int-loop candidate discovery, eligibility, and soundness checks ──────────

use std::collections::HashMap;

use crate::bytecode::{Insn, InsnDesc, MAX_FRAME_REGS, Reg};
use crate::optimizer::control_flow::insn_jump_off;
use crate::optimizer::effects::is_terminator;
use crate::optimizer::register_analysis::{insn_reads_reg, insn_writes_reg};
use crate::value::Value;

use super::closed_form::closed_form_for;
use super::types::{
    INT_LOOP_LEN_HEADER_TRIPLE, INT_LOOP_MAX_GUARDS, INT_LOOP_MAX_REGION, IntLoopCandidate,
    IntLoopCandidateKind, IntLoopContinueLatch, IntLoopCountedLatch, IntLoopFastVariant,
    IntLoopPairUnpack, IntLoopRegionInsn, LenHoistSafety, classify_int_loop_region_insn,
    flip_int_cmp_op, int_loop_arith_op, int_loop_cmp_op, int_loop_const_arith_op,
    int_loop_const_is_int, int_loop_imm_arith_op, int_loop_latch_step, int_loop_target,
    int_loop_writes_reg,
};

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
    let mut h = 0usize;

    // Conditional back-edges by loop head: the last conditional jump that
    // returns to each index.  A head with no separate header test is a
    // bottom-tested loop candidate.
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

    while h < n {
        // Header: forward conditional jump (inverted while), ForIter
        // (for-range), or the `len(seq)` call triple that precedes a
        // never-inverted `while i < len(seq)` comparison.
        let (kind, hdr, k) = match &insns[h] {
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
                // otherwise the call's result is used for something the copy
                // does not model and eliding the call would be wrong.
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
                    _ => {
                        h += 1;
                        continue;
                    }
                }
            }
            _ => match bottom_tested_backs.get(&h) {
                Some(&b) if b > h => (IntLoopCandidateKind::BottomTested, h, b - h),
                _ => {
                    h += 1;
                    continue;
                }
            },
        };
        let (mut kind, mut hdr, mut k) = (kind, hdr, k);
        // Back-edge: an inverted while re-checks its condition at the body
        // end (the shape produced by `pass_loop_inversion`); a for-range
        // returns to its ForIter, and a `len` header to its `LoadGlobal`, with
        // an unconditional Jump.  A bottom-tested loop closes with a
        // conditional jump straight back to its first instruction.
        let back_targets_body = |kind: &IntLoopCandidateKind, hdr: usize, k: usize| {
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
                (IntLoopCandidateKind::ForIter { .. }, Some(Insn::Jump(kb))) => {
                    *kb == -(k as i32 + 1)
                }
                (IntLoopCandidateKind::LenHeaderWhile { .. }, Some(Insn::Jump(kb))) => {
                    (back as i64 + 1 + i64::from(*kb)) == h as i64
                }
                _ => false,
            }
        };
        // A head whose first instruction merely looks like a loop header (a
        // forward conditional inside the body) may still close a
        // bottom-tested loop.
        if !back_targets_body(&kind, hdr, k)
            && !matches!(kind, IntLoopCandidateKind::BottomTested)
            && let Some(&b) = bottom_tested_backs.get(&h)
            && b > h
        {
            kind = IntLoopCandidateKind::BottomTested;
            hdr = h;
            k = b - h;
        }
        let back = hdr + k;
        if back >= n || back - h > INT_LOOP_MAX_REGION || !back_targets_body(&kind, hdr, k) {
            h += 1;
            continue;
        }

        // `for a, b in …`: the header's `ForIter` is immediately followed by a
        // two-target `Unpack` of its destination.  The pair guard's cursors
        // store the elements straight into the unpack registers.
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

        // Eligibility walk.
        let mut guards: Vec<Reg> = Vec::new();
        let mut seq_guards: Vec<Reg> = Vec::new();
        let mut syncs: Vec<(Reg, u16)> = Vec::new();
        let mut has_interior_control_flow = false;
        let guard = |r: Reg, guards: &mut Vec<Reg>| {
            if !guards.contains(&r) {
                guards.push(r);
            }
        };
        let mut eligible = true;
        let len_seq = match kind {
            IntLoopCandidateKind::LenHeaderWhile { seq, .. } => Some(seq),
            IntLoopCandidateKind::Inverted
            | IntLoopCandidateKind::BottomTested
            | IntLoopCandidateKind::ForIter { .. } => None,
        };
        let mut len_header_is_non_mutating = true;
        // Old indices of `GetItem`s the fast copy may run as the deopting
        // `GetItemSeqIntOrExit`.
        let mut subscripts: Vec<usize> = Vec::new();
        let walk_start = match kind {
            // The ForIter header is not in the body whitelist; the runtime
            // iterator-slot guard owns its semantics.
            IntLoopCandidateKind::ForIter { .. } => h + 1,
            IntLoopCandidateKind::Inverted
            | IntLoopCandidateKind::BottomTested
            | IntLoopCandidateKind::LenHeaderWhile { .. } => hdr,
        };
        // The index whose conditional is the loop's entry test.  A bottom-tested
        // loop has none: its first instruction is ordinary body code, so any
        // branch there is interior control flow.
        let header_test = if matches!(kind, IntLoopCandidateKind::BottomTested) {
            usize::MAX
        } else {
            hdr
        };
        for i in walk_start..=back {
            let Some(policy) = classify_int_loop_region_insn(&insns[i]) else {
                eligible = false;
                break;
            };
            if let Some(seq) = len_seq
                && policy.len_hoist_safety(seq) != LenHoistSafety::ProvenNonMutating
            {
                len_header_is_non_mutating = false;
            }
            match policy {
                IntLoopRegionInsn::Copy { src, .. } => guard(src, &mut guards),
                IntLoopRegionInsn::LoadConst { idx, .. } => {
                    if !int_loop_const_is_int(consts, idx) {
                        eligible = false;
                        break;
                    }
                }
                IntLoopRegionInsn::Binary { lhs, op, rhs, .. } => {
                    if !int_loop_arith_op(&op) {
                        eligible = false;
                        break;
                    }
                    guard(lhs, &mut guards);
                    guard(rhs, &mut guards);
                }
                IntLoopRegionInsn::BinaryImm { src, op, imm, .. } => {
                    if !int_loop_imm_arith_op(&op, imm) {
                        eligible = false;
                        break;
                    }
                    guard(src, &mut guards);
                }
                IntLoopRegionInsn::BinaryConst { src, op, idx, .. } => {
                    if !int_loop_const_arith_op(consts, &op, idx)
                        || !int_loop_const_is_int(consts, idx)
                    {
                        eligible = false;
                        break;
                    }
                    guard(src, &mut guards);
                }
                IntLoopRegionInsn::Compare {
                    lhs,
                    op,
                    rhs,
                    offset,
                } => {
                    let continue_edge =
                        offset < 0 && (i as i64 + 1 + i64::from(offset)) == h as i64;
                    if !int_loop_cmp_op(&op)
                        || (i != header_test && i != back && offset < 0 && !continue_edge)
                    {
                        eligible = false;
                        break;
                    }
                    has_interior_control_flow |= i != header_test && i != back;
                    guard(lhs, &mut guards);
                    guard(rhs, &mut guards);
                }
                IntLoopRegionInsn::CompareConst {
                    lhs,
                    op,
                    idx,
                    offset,
                } => {
                    let continue_edge =
                        offset < 0 && (i as i64 + 1 + i64::from(offset)) == h as i64;
                    if !int_loop_cmp_op(&op)
                        || !int_loop_const_is_int(consts, idx)
                        || (i != header_test && i != back && offset < 0 && !continue_edge)
                    {
                        eligible = false;
                        break;
                    }
                    has_interior_control_flow |= i != header_test && i != back;
                    guard(lhs, &mut guards);
                }
                IntLoopRegionInsn::Truthiness { reg, offset } => {
                    let continue_edge =
                        offset < 0 && (i as i64 + 1 + i64::from(offset)) == h as i64;
                    if i != header_test && i != back && offset < 0 && !continue_edge {
                        eligible = false;
                        break;
                    }
                    has_interior_control_flow |= i != header_test && i != back;
                    guard(reg, &mut guards);
                }
                IntLoopRegionInsn::Jump { offset } => {
                    let is_forrange_backedge =
                        i == back && matches!(kind, IntLoopCandidateKind::ForIter { .. });
                    // A backward jump to the region head is a `continue`; any
                    // other backward jump is a nested loop's back-edge and only
                    // innermost regions are versioned.
                    let continue_edge =
                        offset < 0 && (i as i64 + 1 + i64::from(offset)) == h as i64;
                    if offset < 0 && !is_forrange_backedge && !continue_edge {
                        eligible = false;
                        break;
                    }
                    has_interior_control_flow |= i != header_test && i != back;
                }
                IntLoopRegionInsn::Subscript { dst, obj, idx } => {
                    // Admitted through a mid-loop side exit: the fast copy runs
                    // the deopting `GetItemSeqIntOrExit` and guards its result.
                    if dst == obj || dst == idx {
                        eligible = false;
                        break;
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
                    if i != h + 1 || pair_base != Some(base) {
                        eligible = false;
                        break;
                    }
                }
            }
        }
        if let IntLoopCandidateKind::ForIter { .. } = kind
            && let Insn::ForIter(dst, _, _) = &insns[h]
        {
            guards.retain(|g| g != dst);
        }
        // Snapshot the registers read by int-guarded region instructions
        // before stripping pair scratch regs and dead-on-entry locals so pair
        // direct-unpack analysis knows which fast locals need per-iteration
        // `JumpIfNotInt` side exits.
        let body_int_reads = pair_base.map(|_| guards.clone());
        if let Some(base) = pair_base {
            let elements = [base, base + 1];
            guards.retain(|g| !elements.contains(g));
            if has_interior_control_flow {
                eligible = false;
            }
        }
        if let IntLoopCandidateKind::LenHeaderWhile { callee, .. } = kind {
            let touches = |i: usize, r: Reg| {
                insn_reads_reg(&insns[i], descs, r) || int_loop_writes_reg(&insns[i], r)
            };
            if (hdr + 1..=back).any(|i| touches(i, callee) || touches(i, callee + 1))
                || insn_reads_reg(&insns[hdr], descs, callee + 1)
                || syncs.iter().any(|&(r, _)| r == callee || r == callee + 1)
            {
                eligible = false;
            }
            guards.retain(|g| *g != callee);
        }
        for &si in &subscripts {
            let Insn::GetItem(dst, obj, _) = insns[si] else {
                unreachable!("only GetItem sites are recorded as subscripts");
            };
            if insns[h..si]
                .iter()
                .any(|insn| insn_reads_reg(insn, descs, dst))
            {
                eligible = false;
                break;
            }
            // Entry-guarding the subscript base with `JumpIfNotSeq(obj)` is
            // valid only when `obj` is invariant across the loop region (#3729):
            // reject if the header (`ForIter`) or any body instruction writes it.
            let header_writes_obj = matches!(kind, IntLoopCandidateKind::ForIter { .. })
                && int_loop_writes_reg(&insns[h], obj);
            let region_writes_obj =
                (walk_start..=back).any(|j| int_loop_writes_reg(&insns[j], obj));
            if header_writes_obj || region_writes_obj {
                eligible = false;
                break;
            }
            if !seq_guards.contains(&obj) {
                seq_guards.push(obj);
            }
            guards.retain(|g| *g != dst);
        }
        if has_interior_control_flow && !subscripts.is_empty() {
            eligible = false;
        }
        // Any body temporary defined before it is read via a whitelisted
        // int-family operation needs no entry guard.
        let defines_int_family = |insn: &Insn, g: Reg| {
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
        let entry_state_is_dead = |g: Reg| {
            for d in walk_start..=back {
                if insn_reads_reg(&insns[d], descs, g) {
                    return false;
                }
                if defines_int_family(&insns[d], g) {
                    return (walk_start..d)
                        .all(|b| int_loop_target(b, &insns[b]).is_none_or(|t| t <= d || t > back));
                }
            }
            false
        };
        guards.retain(|g| !entry_state_is_dead(*g));
        // A register cannot be both an exact `int` and an exact `list`/`tuple`,
        // so decline candidates that would require contradictory entry guards.
        if seq_guards.iter().any(|r| guards.contains(r)) {
            eligible = false;
        }

        // Sync-deferral soundness checks: preserve insertion order and ensure
        // every deferred sync source still holds its published value at exit.
        let function_deletes_bindings = || {
            insns.iter().any(|insn| {
                matches!(
                    insn,
                    Insn::DeleteModuleGlobal(_)
                        | Insn::DeleteName(_)
                        | Insn::DeleteCell(..)
                        | Insn::DeleteLocal(..)
                )
            })
        };
        let syncs_pre_bound = || {
            syncs.iter().all(|&(r, name_idx)| {
                insns[..h]
                    .iter()
                    .any(|insn| matches!(insn, Insn::SyncModuleGlobal(r2, n2) if *r2 == r && *n2 == name_idx))
            })
        };
        let write_reaches_its_sync = |r: Reg, k: usize| {
            for s in k + 1..=back {
                if matches!(insns[s], Insn::SyncModuleGlobal(r2, _) if r2 == r) {
                    return true;
                }
                if int_loop_writes_reg(&insns[s], r) || int_loop_target(s, &insns[s]).is_some() {
                    return false;
                }
            }
            false
        };
        let sync_sources_republish_exactly = || {
            syncs.iter().all(|&(r, name_idx)| {
                (hdr..=back).all(|s| {
                    !matches!(insns[s], Insn::SyncModuleGlobal(r2, n2) if r2 == r && n2 != name_idx)
                }) && (hdr..=back)
                    .all(|k| !int_loop_writes_reg(&insns[k], r) || write_reaches_its_sync(r, k))
            })
        };
        if !eligible
            || !len_header_is_non_mutating
            || guards.len() + seq_guards.len() > INT_LOOP_MAX_GUARDS
            || (!syncs.is_empty()
                && (!sync_sources_republish_exactly()
                    || (has_interior_control_flow
                        && (function_deletes_bindings() || !syncs_pre_bound()))))
        {
            h += 1;
            continue;
        }
        let stale_on_entry: Vec<Reg> = pair_base.map_or_else(Vec::new, |base| vec![base, base + 1]);
        let Some(syncs) =
            stub_sync_sources(insns, walk_start, back, num_locals, &syncs, &stale_on_entry)
        else {
            h += 1;
            continue;
        };
        let pair = pair_base.map(|orig_base| {
            let Insn::ForIter(for_dst, _, _) = insns[h] else {
                unreachable!("pair_base is only set for ForIter headers");
            };
            analyze_pair_unpack(
                insns,
                descs,
                num_locals,
                h,
                back,
                for_dst,
                orig_base,
                body_int_reads
                    .as_deref()
                    .expect("pair_base captured body_int_reads"),
                &syncs,
            )
        });

        // Fusion opportunity: the last non-sync instruction before `back` is a
        // self-updating `Add`/`Sub` immediate/constant step paired with a
        // comparison back-edge (or a `len`-header comparison).
        let mut prev_non_sync = None;
        for i in (h..back).rev() {
            if !matches!(insns[i], Insn::SyncModuleGlobal(..)) {
                prev_non_sync = Some(i);
                break;
            }
        }
        let has_fusion_interior_landing = prev_non_sync.is_some_and(|p| {
            insns[h..=back]
                .iter()
                .enumerate()
                .filter_map(|(rel, region_insn)| int_loop_target(h + rel, region_insn))
                .any(|t| t > p && t <= back)
        });
        let mut const_fuse: Option<(Reg, u16)> = None;
        let counted_latch = if !has_fusion_interior_landing
            && let Some(step_pc) = prev_non_sync
            && let Some((var, imm)) = int_loop_latch_step(&insns[step_pc], consts)
        {
            match kind {
                IntLoopCandidateKind::Inverted | IntLoopCandidateKind::BottomTested => {
                    match insns[back] {
                        Insn::CmpJumpIfTrue(a, op, b, off)
                        | Insn::CmpJumpIfFalse(a, op, b, off) => {
                            let oriented = if a == var {
                                Some((op, b))
                            } else if b == var {
                                flip_int_cmp_op(op).map(|flipped| (flipped, a))
                            } else {
                                None
                            };
                            oriented.map(|(op, stop)| IntLoopCountedLatch {
                                step_pc,
                                var,
                                op,
                                stop,
                                imm,
                                jump_when_true: matches!(insns[back], Insn::CmpJumpIfTrue(..)),
                                orig_off: off,
                            })
                        }
                        Insn::CmpJumpIfTrueConst(a, op, cidx, off)
                        | Insn::CmpJumpIfFalseConst(a, op, cidx, off)
                            if a == var && *num_regs < MAX_FRAME_REGS =>
                        {
                            let tmp = *num_regs as Reg;
                            const_fuse = Some((tmp, cidx));
                            Some(IntLoopCountedLatch {
                                step_pc,
                                var,
                                op,
                                stop: tmp,
                                imm,
                                jump_when_true: matches!(insns[back], Insn::CmpJumpIfTrueConst(..)),
                                orig_off: off,
                            })
                        }
                        _ => None,
                    }
                }
                IntLoopCandidateKind::LenHeaderWhile { callee, seq, .. }
                    if step_pc > hdr && var != seq =>
                {
                    match insns[hdr] {
                        Insn::CmpJumpIfFalse(a, op, b, _) | Insn::CmpJumpIfTrue(a, op, b, _) => {
                            let latched_op = if a == var && b == callee {
                                Some(op)
                            } else if b == var && a == callee {
                                flip_int_cmp_op(op)
                            } else {
                                None
                            };
                            latched_op.map(|op| IntLoopCountedLatch {
                                step_pc,
                                var,
                                op,
                                stop: callee,
                                imm,
                                jump_when_true: matches!(insns[hdr], Insn::CmpJumpIfFalse(..)),
                                orig_off: (hdr as i64 - back as i64) as i32,
                            })
                        }
                        _ => None,
                    }
                }
                IntLoopCandidateKind::ForIter { .. }
                | IntLoopCandidateKind::LenHeaderWhile { .. } => None,
            }
        } else {
            None
        };
        // Continue-path fusion (#3725): interior `BinOpImm`/`BinOpConst` +
        // optional `SyncModuleGlobal`s + `Jump -> h` threaded through the loop
        // header's comparison into `CountCmpJump{True,False} -> body` +
        // `Jump -> exit`.
        let mut continue_latches: Vec<IntLoopContinueLatch> = Vec::new();
        if matches!(
            kind,
            IntLoopCandidateKind::Inverted | IntLoopCandidateKind::LenHeaderWhile { .. }
        ) && let Some(exit_target) = int_loop_target(hdr, &insns[hdr])
            && exit_target > back
        {
            for jump_pc in (hdr + 1)..back {
                let Insn::Jump(off) = insns[jump_pc] else {
                    continue;
                };
                if off >= 0 || (jump_pc as i64 + 1 + i64::from(off)) != h as i64 {
                    continue;
                }
                let mut prev_non_sync = None;
                for i in (hdr + 1..jump_pc).rev() {
                    if !matches!(insns[i], Insn::SyncModuleGlobal(..)) {
                        prev_non_sync = Some(i);
                        break;
                    }
                }
                let Some(step_pc) = prev_non_sync else {
                    continue;
                };
                if continue_latches
                    .last()
                    .is_some_and(|prev| step_pc <= prev.jump_pc)
                {
                    continue;
                }
                let has_continue_interior_landing = insns[h..=back]
                    .iter()
                    .enumerate()
                    .filter_map(|(rel, region_insn)| int_loop_target(h + rel, region_insn))
                    .any(|t| t > step_pc && t <= jump_pc);
                if has_continue_interior_landing {
                    continue;
                }
                let Some((var, imm)) = int_loop_latch_step(&insns[step_pc], consts) else {
                    continue;
                };
                let matched = match kind {
                    IntLoopCandidateKind::Inverted => match insns[hdr] {
                        Insn::CmpJumpIfFalse(a, op, b, _) | Insn::CmpJumpIfTrue(a, op, b, _) => {
                            let oriented = if a == var {
                                Some((op, b))
                            } else if b == var {
                                flip_int_cmp_op(op).map(|flipped| (flipped, a))
                            } else {
                                None
                            };
                            oriented.map(|(op, stop)| {
                                (op, stop, matches!(insns[hdr], Insn::CmpJumpIfFalse(..)))
                            })
                        }
                        Insn::CmpJumpIfFalseConst(a, op, cidx, _)
                        | Insn::CmpJumpIfTrueConst(a, op, cidx, _)
                            if a == var =>
                        {
                            let stop_reg = match const_fuse {
                                Some((tmp, existing_cidx)) if existing_cidx == cidx => Some(tmp),
                                None if *num_regs < MAX_FRAME_REGS => {
                                    let tmp = *num_regs as Reg;
                                    const_fuse = Some((tmp, cidx));
                                    Some(tmp)
                                }
                                _ => None,
                            };
                            stop_reg.map(|stop| {
                                (
                                    op,
                                    stop,
                                    matches!(insns[hdr], Insn::CmpJumpIfFalseConst(..)),
                                )
                            })
                        }
                        _ => None,
                    },
                    IntLoopCandidateKind::LenHeaderWhile { callee, seq, .. } if var != seq => {
                        match insns[hdr] {
                            Insn::CmpJumpIfFalse(a, op, b, _)
                            | Insn::CmpJumpIfTrue(a, op, b, _) => {
                                let latched_op = if a == var && b == callee {
                                    Some(op)
                                } else if b == var && a == callee {
                                    flip_int_cmp_op(op)
                                } else {
                                    None
                                };
                                latched_op.map(|op| {
                                    (op, callee, matches!(insns[hdr], Insn::CmpJumpIfFalse(..)))
                                })
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some((op, stop, jump_when_true)) = matched {
                    continue_latches.push(IntLoopContinueLatch {
                        step_pc,
                        jump_pc,
                        var,
                        op,
                        stop,
                        imm,
                        jump_when_true,
                        exit_target,
                    });
                }
            }
        }
        let has_fusion = counted_latch.is_some() || !continue_latches.is_empty();
        if syncs.is_empty() && !has_fusion {
            h += 1;
            continue;
        }
        // External jumps into the region interior disqualify it.
        let mut externally_entered = false;
        for (i, insn) in insns.iter().enumerate() {
            if (h..=back).contains(&i) {
                continue;
            }
            if let Some(t) = int_loop_target(i, insn)
                && t > h
                && t <= back
            {
                externally_entered = true;
                break;
            }
        }
        if externally_entered {
            h += 1;
            continue;
        }

        if const_fuse.is_some() {
            *num_regs += 1;
        }
        let mut variants = match kind {
            IntLoopCandidateKind::Inverted
            | IntLoopCandidateKind::BottomTested
            | IntLoopCandidateKind::LenHeaderWhile { .. } => {
                vec![IntLoopFastVariant::Plain]
            }
            IntLoopCandidateKind::ForIter { .. } => match &pair {
                Some(p) if p.first_needs_int => vec![
                    IntLoopFastVariant::EnumerateCursor,
                    IntLoopFastVariant::PairCursor,
                ],
                Some(_) => vec![IntLoopFastVariant::PairCursor],
                None if has_interior_control_flow => vec![IntLoopFastVariant::IntRange],
                None => vec![IntLoopFastVariant::IntRange, IntLoopFastVariant::IndexedSeq],
            },
        };
        let closed_form = match kind {
            IntLoopCandidateKind::ForIter { .. } if pair.is_some() => None,
            IntLoopCandidateKind::ForIter { slot } => {
                closed_form_for(insns, consts, names, reaching_const_reads, h, back, slot)
            }
            IntLoopCandidateKind::Inverted
            | IntLoopCandidateKind::BottomTested
            | IntLoopCandidateKind::LenHeaderWhile { .. } => None,
        };
        if closed_form.is_some() {
            variants.insert(0, IntLoopFastVariant::ClosedForm);
        }
        candidates.push(IntLoopCandidate {
            kind,
            head: h,
            back,
            guards,
            seq_guards,
            syncs,
            pair,
            const_fuse,
            variants,
            closed_form,
            counted_latch,
            continue_latches,
        });
        h = back + 1;
    }

    candidates
}

/// The registers the exit stubs publish each deferred sync from.
///
/// A module store compiles to `Move(local, src); SyncModuleGlobal(local, name)`,
/// and copy propagation may rewrite the sync to read `src` directly.  A stub
/// reached before the region's first copy — a zero-trip loop, or a side exit
/// ahead of the copy — must not publish `src`: a scratch register (the two
/// `Unpack` registers of a `for a, b in …` loop) holds an unrelated stale
/// value, and another fast local (`x = total`) holds a value `name` was never
/// bound to.  The fast local the copy targets is the binding itself: it equals
/// `src` from the copy until the end of the iteration, and before the copy it
/// still holds the value last published for `name` (or is unset, which a sync
/// skips), so republishing it is exact on every exit.
///
/// Returns `None` when a source in `stale_on_entry` — a register the region
/// overwrites before its first copy but whose entry value is unrelated to the
/// binding — cannot be traced to such a copy, so the candidate is declined.
/// Any other untraced source is published as is, as before.
pub(in crate::optimizer) fn stub_sync_sources(
    insns: &[Insn],
    walk_start: usize,
    back: usize,
    num_locals: u32,
    syncs: &[(Reg, u16)],
    stale_on_entry: &[Reg],
) -> Option<Vec<(Reg, u16)>> {
    let region = walk_start..=back;
    let traced_copy_target = |src: Reg, name_idx: u16| -> Option<Reg> {
        let site = region.clone().find(
            |&s| matches!(insns[s], Insn::SyncModuleGlobal(r, n) if r == src && n == name_idx),
        )?;
        let copy = site.checked_sub(1).filter(|c| region.contains(c))?;
        let Insn::Move(local, copied) = insns[copy] else {
            return None;
        };
        let sole_local_write = region
            .clone()
            .all(|k| k == copy || !int_loop_writes_reg(&insns[k], local));
        let src_stable_after_copy = (copy + 1..=back).all(|k| !int_loop_writes_reg(&insns[k], src));
        (copied == src
            && local != src
            && local < num_locals
            && sole_local_write
            && src_stable_after_copy)
            .then_some(local)
    };
    let rewritten: Vec<(Reg, u16)> = syncs
        .iter()
        .map(|&(src, name_idx)| match traced_copy_target(src, name_idx) {
            Some(local) => Some((local, name_idx)),
            None if !stale_on_entry.contains(&src) => Some((src, name_idx)),
            None => None,
        })
        .collect::<Option<_>>()?;
    // Each published register must still map to exactly one name.
    let unique = rewritten.iter().all(|&(reg, name_idx)| {
        rewritten
            .iter()
            .all(|&(other, other_name)| other != reg || other_name == name_idx)
    });
    unique.then_some(rewritten)
}

/// Returns `true` when register `r` is never read along any control-flow path
/// starting at `start` (or any exception handler in `insns`) before being
/// unconditionally overwritten or leaving the function.
fn reg_dead_from(insns: &[Insn], descs: &[InsnDesc], start: usize, r: Reg) -> bool {
    let n = insns.len();
    let mut visited = vec![false; n];
    let mut stack: Vec<usize> = Vec::with_capacity(8);
    if start < n {
        stack.push(start);
    }
    // Conservatively include every exception-handler entry in the function so
    // an exception raised after `start` cannot observe `r` in a handler.
    for (pc, insn) in insns.iter().enumerate() {
        if let Insn::SetupExcept(_) = insn
            && let Some(handler) = int_loop_target(pc, insn)
            && handler < n
        {
            stack.push(handler);
        }
    }
    while let Some(mut pc) = stack.pop() {
        while pc < n && !visited[pc] {
            visited[pc] = true;
            let insn = &insns[pc];
            if insn_reads_reg(insn, descs, r) {
                return false;
            }
            // Any fallthrough-unconditional write kills `r` along the normal
            // path (raising paths jump to exception handlers, all of which are
            // already seeded in `stack` above; conditional/deopting writers are
            // excluded because they skip the write on their exit edge).
            let kills = !matches!(
                insn,
                Insn::ForIter(..)
                    | Insn::ForIterBack(..)
                    | Insn::ForIterBackInt(..)
                    | Insn::MatchExceptStar(..)
                    | Insn::MatchClassPositional(_)
                    | Insn::GetItemSeqIntOrExit(..)
                    | Insn::LenSeqOrExit(..)
                    | Insn::CallInlineBinOp(..)
            ) && insn_writes_reg(insn, descs, r);
            if kills {
                break;
            }
            if let Some(target) = int_loop_target(pc, insn)
                && target < n
                && !visited[target]
            {
                stack.push(target);
            }
            if matches!(insn, Insn::Jump(..)) || is_terminator(insn) {
                break;
            }
            pc += 1;
        }
    }
    true
}

/// Plan direct fast-local unpack and dead-`Move` elimination for a versioned
/// `for a, b in …` pair loop (#3727).
///
/// When `Unpack(orig_base, for_dst, 2)` is immediately followed by a prefix of
/// `Move(local_0, orig_base)`, `Move(local_1, orig_base + 1)` (with consecutive
/// fast locals `local_1 == local_0 + 1`), dead temp `Move`s, and deferred
/// `SyncModuleGlobal`s — and neither scratch register is read after the prefix
/// or live at loop exit — the fast copy rewrites `Unpack` to target
/// `(local_0, local_1)` directly and drops the prefix.  Side exits from
/// per-iteration `JumpIfNotInt` still publish the fast locals via the stub and
/// resume at `prefix_end` (after the original prefix moves/syncs).
#[allow(clippy::too_many_arguments)]
fn analyze_pair_unpack(
    insns: &[Insn],
    descs: &[InsnDesc],
    num_locals: u32,
    h: usize,
    back: usize,
    for_dst: Reg,
    orig_base: Reg,
    body_int_reads: &[Reg],
    syncs: &[(Reg, u16)],
) -> IntLoopPairUnpack {
    let mut local_0: Option<Reg> = None;
    let mut local_1: Option<Reg> = None;
    let mut prefix_dead_temps: Vec<Reg> = Vec::new();
    let mut prefix_syncs: Vec<(Reg, u16)> = Vec::new();
    let mut prefix_end = h + 2;
    while prefix_end < back {
        match insns[prefix_end] {
            Insn::Move(dst, src) if src == orig_base => {
                if dst < num_locals {
                    if local_0.is_some() {
                        break;
                    }
                    local_0 = Some(dst);
                } else if dst != orig_base && dst != orig_base + 1 && dst != for_dst {
                    prefix_dead_temps.push(dst);
                } else {
                    break;
                }
            }
            Insn::Move(dst, src) if src == orig_base + 1 => {
                if dst < num_locals {
                    if local_1.is_some() {
                        break;
                    }
                    local_1 = Some(dst);
                } else if dst != orig_base && dst != orig_base + 1 && dst != for_dst {
                    prefix_dead_temps.push(dst);
                } else {
                    break;
                }
            }
            Insn::SyncModuleGlobal(r, name_idx) => {
                prefix_syncs.push((r, name_idx));
            }
            _ => break,
        }
        prefix_end += 1;
    }

    let direct_target = if orig_base >= num_locals
        && let (Some(l0), Some(l1)) = (local_0, local_1)
        && l1 == l0 + 1
        && l0 != for_dst
        && l1 != for_dst
    {
        let scratch_unused_in_body = (prefix_end..=back).all(|j| {
            !insn_reads_reg(&insns[j], descs, orig_base)
                && !insn_reads_reg(&insns[j], descs, orig_base + 1)
        });
        let scratch_dead_on_exit = reg_dead_from(insns, descs, back + 1, orig_base)
            && reg_dead_from(insns, descs, back + 1, orig_base + 1);
        let temps_dead = prefix_dead_temps.iter().all(|&t| {
            (h..=back).all(|j| !insn_reads_reg(&insns[j], descs, t))
                && reg_dead_from(insns, descs, back + 1, t)
        });
        let prefix_syncs_covered = prefix_syncs.iter().all(|&(r, name_idx)| {
            if r == orig_base || r == l0 {
                syncs.contains(&(l0, name_idx))
            } else if r == orig_base + 1 || r == l1 {
                syncs.contains(&(l1, name_idx))
            } else {
                false
            }
        });
        (scratch_unused_in_body && scratch_dead_on_exit && temps_dead && prefix_syncs_covered)
            .then_some(l0)
    } else {
        None
    };

    let (fast_base, side_exit_resume, first_needs_int, second_needs_int) = match direct_target {
        Some(l0) => (
            l0,
            prefix_end,
            body_int_reads.contains(&l0),
            body_int_reads.contains(&(l0 + 1)),
        ),
        None => (
            orig_base,
            h + 2,
            body_int_reads.contains(&orig_base),
            body_int_reads.contains(&(orig_base + 1)),
        ),
    };

    let dead_moves: Vec<usize> = (side_exit_resume..back)
        .filter(|&i| {
            let Insn::Move(dst, _) = insns[i] else {
                return false;
            };
            dst >= num_locals
                && (h..=back).all(|j| !insn_reads_reg(&insns[j], descs, dst))
                && reg_dead_from(insns, descs, back + 1, dst)
        })
        .collect();

    IntLoopPairUnpack {
        fast_base,
        side_exit_resume,
        first_needs_int,
        second_needs_int,
        dead_moves,
    }
}
