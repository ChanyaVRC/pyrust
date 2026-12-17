// ─── String concat chain merging ──────────────────────────────────────────────

use std::collections::{HashMap, HashSet};

use crate::bytecode::{Insn, InsnDesc, MAX_FRAME_REGS};
use crate::optimizer::effects::may_invalidate_named_locals;
use crate::optimizer::register_analysis::{for_each_read, for_each_write};
use crate::value::{Value, ValueKind};

use super::compaction::{SourceLocs, SourceLocsBuilder, rewrite_offsets};
use super::ctx::BytecodeCtx;

/// Apply the per-instruction transfer function for the `str_regs` dataflow used
/// by [`pass_concat_merge`].  Updates `str_regs` (the set of registers known to
/// hold a `str`) to reflect the effect of executing `insn`.
///
/// Conservative: a register is only *added* when the instruction provably yields
/// a string; every other write to a register *removes* it from the set.  This is
/// intentionally one-directional (no fixpoint over back-edges) — the caller
/// clears the set at every basic-block boundary, so a register staying in the
/// set always means "definitely a str on this straight-line path".
pub(in crate::optimizer) fn apply_str_regs_transfer(
    insn: &Insn,
    descs: &[InsnDesc],
    consts: &[Value],
    num_locals: u32,
    str_regs: &mut HashSet<u32>,
) {
    use crate::ast::BinaryOp;
    match insn {
        // Only temporary registers are tracked. Named locals remain reachable
        // through live namespace aliases, so even an earlier exact-str store is
        // not a stable fact for a later instruction.
        Insn::LoadConst(dst, c) => {
            if *dst >= num_locals && matches!(consts[*c as usize].kind(), ValueKind::Str(_)) {
                str_regs.insert(*dst);
            } else {
                str_regs.remove(dst);
            }
        }
        // Compiler moves propagate string-ness from source to destination.
        Insn::Move(dst, src) => {
            if *dst >= num_locals && str_regs.contains(src) {
                str_regs.insert(*dst);
            } else {
                str_regs.remove(dst);
            }
        }
        // `str + str` is a `str`; otherwise the op may not yield a string.
        Insn::BinOp(dst, lhs, BinaryOp::Add, rhs) => {
            if *dst >= num_locals && str_regs.contains(lhs) && str_regs.contains(rhs) {
                str_regs.insert(*dst);
            } else {
                str_regs.remove(dst);
            }
        }
        // `str + const`: a string result iff both sides are strings.
        Insn::BinOpConst(dst, lhs, BinaryOp::Add, c, _) => {
            if *dst >= num_locals
                && str_regs.contains(lhs)
                && matches!(consts[*c as usize].kind(), ValueKind::Str(_))
            {
                str_regs.insert(*dst);
            } else {
                str_regs.remove(dst);
            }
        }
        // These always produce a `str`: f-string lowering / format / a prior
        // Concat fusion / str-typed builtin string methods are not modelled here,
        // but the always-string opcodes are.
        Insn::Concat { dst, .. }
        | Insn::BuildString(dst, _, _)
        | Insn::FormatValue(dst, _)
        | Insn::FormatValueSpec(dst, _, _) => {
            if *dst >= num_locals {
                str_regs.insert(*dst);
            } else {
                str_regs.remove(dst);
            }
        }
        // Any other instruction that writes one or more registers clears their
        // string-ness (covers multi-write instructions like `Unpack`,
        // `UnpackEx`, `MatchClassPositional`, `YieldFrom.sent_reg`,
        // `MatchExceptStar`, `LoadSuperMethod`, `LoadSpecialForWith`, etc.).
        other => {
            for_each_write(other, descs, |dst| {
                str_regs.remove(&dst);
            });
        }
    }

    // Keep this analysis aligned with the shared re-entry policy. The result of
    // the current instruction may be a stable temp, but no named-local fact may
    // survive an instruction capable of invoking Python code or namespace
    // synchronization.
    if may_invalidate_named_locals(insn) {
        str_regs.retain(|reg| *reg >= num_locals);
    }
}

/// Merge a chain of `BinOp(Add)` instructions into a single `Concat` instruction
/// that performs the concatenation in one allocation.
///
/// ## Pattern detected (minimum 3 operands, i.e. 2 BinOps in chain)
///
/// ```text
/// BinOp(t1, r0, Add, r1)          ← t1 is a temp; used only once (next BinOp)
/// BinOp(t2, t1, Add, r2)          ← t2 is a temp; used only once (next BinOp)
/// ...
/// BinOp(dst, t_{n-2}, Add, r_{n-1})
/// ```
///
/// is replaced by:
///
/// ```text
/// Move(base+0, r0)
/// Move(base+1, r1)
/// ...
/// Move(base+n-1, r_{n-1})
/// Concat { dst, base, count: n }
/// ```
///
/// The intermediate `BinOp` instructions are removed.  `pass_dead_store_elim`
/// (which runs after this pass in a second pipeline run, or directly afterward)
/// cleans up any now-unused Move instructions.
///
/// ## Guards
///
/// - Chain must be ≥ 2 BinOps (≥ 3 operands): a 2-operand Concat saves no
///   allocation over a plain `BinOp`.
/// - Every leaf operand must be a temp that is statically proven to hold an
///   exact built-in `str`; named operands are never read ahead of Python's
///   normal left-to-right evaluation.
/// - Each intermediate result register must be a temp (`>= num_locals`).
/// - The intermediate result register must be read exactly once (by the
///   immediately following BinOp).
/// - No BB boundary (jump target) between any two BinOps in the chain.
/// - `count ≤ u8::MAX`.
///
/// ## Register window
///
/// Fresh consecutive registers `[num_regs, num_regs+count)` are allocated for
/// the operand window.  The instruction vector is rebuilt with jump-offset
/// rewriting, growing by 2 for the first chain found.
///
/// ## String-only gate (issue #2383)
///
/// The fusion is only profitable for **string** chains, where it collapses N-1
/// allocations into one.  For int (and other primitive) chains the operand
/// window `Move`s are pure overhead — ~19% slower than the equivalent plain
/// `BinOp` chain.  More importantly, preloading later operands is only
/// semantically valid when no earlier `+` can invoke Python and mutate a live
/// namespace.  We therefore fuse only when every leaf operand is a temporary
/// register statically proven to contain an exact built-in `str`.  Named-local
/// facts are deliberately never tracked.  The runtime Concat handler's own
/// string/non-string check is retained as a correctness backstop.
///
/// Run [`pass_concat_merge_once`] to fixed-point: keep merging until no new
/// chain can be fused.  A single pass handles only the first eligible chain;
/// iterating ensures all chains in a function are folded.
pub(in crate::optimizer) fn pass_concat_merge(
    mut insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &[InsnDesc],
    num_locals: u32,
    num_regs: &mut u32,
    consts: &[Value],
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    loop {
        let (next, changed) =
            pass_concat_merge_once(insns, locs, descs, num_locals, num_regs, consts, ctx);
        insns = next;
        if !changed {
            return insns;
        }
        ctx.invalidate_cfg();
    }
}

/// Single-pass helper for [`pass_concat_merge`].  Finds the first eligible
/// `BinOp(Add)` chain and fuses it into a `Concat` instruction, then returns
/// `(new_insns, true)`.  Returns `(insns, false)` when no chain exists.
fn pass_concat_merge_once(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &[InsnDesc],
    num_locals: u32,
    num_regs: &mut u32,
    consts: &[Value],
    ctx: &mut BytecodeCtx,
) -> (Vec<Insn>, bool) {
    use crate::ast::BinaryOp;

    let n = insns.len();
    if n < 2 {
        return (insns, false);
    }

    // Cheap gate before allocating CFG/use-count/str-reg state: a mergeable
    // chain requires at least two consecutive `BinOp(Add)` instructions feeding
    // a temp destination into the next `BinOp`'s LHS.
    let has_add_pair = insns.windows(2).any(|w| {
        matches!(
            (&w[0], &w[1]),
            (
                Insn::BinOp(t0, _, BinaryOp::Add, _),
                Insn::BinOp(t1, lhs1, BinaryOp::Add, _),
            ) if *t0 >= num_locals && *t1 >= num_locals && *lhs1 == *t0
        )
    });
    if !has_add_pair {
        return (insns, false);
    }

    // Reuse cached jump targets from BytecodeCtx: we must not merge across them.
    let is_bb_start = ctx.is_jump_target(&insns);

    // Compute use-count per register (number of instruction sites that read it).
    let mut use_count: HashMap<u32, usize> = HashMap::new();
    for insn in &insns {
        for_each_read(insn, descs, |r| {
            *use_count.entry(r).or_insert(0) += 1;
        });
    }

    // Forward dataflow maintained incrementally as `i` advances 0..n (avoiding
    // O(N * |str_regs|) per-PC HashSet clones): just before testing `insns[i]`
    // as a chain head, `str_regs` holds the exact set of temp registers known
    // to be `str` before `insns[i]` executes, cleared at every BB boundary.
    let mut str_regs: HashSet<u32> = HashSet::new();

    // Scan for the first mergeable chain.
    for i in 0..n {
        if is_bb_start[i] {
            str_regs.clear();
        }

        // First BinOp(Add) with a temp destination.
        if let Insn::BinOp(dst0, lhs0, BinaryOp::Add, rhs0) = &insns[i]
            && *dst0 >= num_locals
        {
            let (t0, lhs0, rhs0) = (*dst0, *lhs0, *rhs0);

            // Extend the chain: BinOp(t_{k+1}, t_k, Add, rhs_{k+1}).
            let mut chain_positions: Vec<usize> = vec![i];
            let mut leaf_operands: Vec<u32> = vec![lhs0, rhs0];
            let mut intermediate_dsts: Vec<u32> = vec![t0];

            let mut j = i + 1;
            loop {
                if j >= n || is_bb_start[j] {
                    break;
                }
                let prev_dst = *intermediate_dsts.last().unwrap();
                match &insns[j] {
                    Insn::BinOp(dst, lhs, BinaryOp::Add, rhs)
                        if *lhs == prev_dst && *dst >= num_locals =>
                    {
                        // Guard: the intermediate `prev_dst` must not be read outside
                        // the chain.  Two sub-cases:
                        //
                        // (A) Fresh-dst (prev_dst != dst): `prev_dst` is a distinct
                        //     temp used exactly once — as this BinOp's LHS.  Check
                        //     use_count == 1 to rule out external reads.
                        //
                        // (B) In-place accumulation (prev_dst == dst): the compiler
                        //     reuses the same temp register (`t = t + x`).  Here
                        //     use_count > 1 because the same register is the LHS of
                        //     multiple chain BinOps, but all those reads happen within
                        //     the chain itself and are being removed by the merge.
                        //     Skip the use_count check; correctness is guaranteed by
                        //     the consecutive-chain structure.
                        let safe = if *dst != prev_dst {
                            // Pattern A: distinct fresh temp — must be single-use.
                            use_count.get(&prev_dst).copied().unwrap_or(0) == 1
                        } else {
                            // Pattern B: in-place accumulation — always safe structurally.
                            true
                        };
                        if !safe {
                            break;
                        }
                        chain_positions.push(j);
                        leaf_operands.push(*rhs);
                        intermediate_dsts.push(*dst);
                        j += 1;
                    }
                    _ => break,
                }
            }

            // Need at least 2 BinOps (3 operands), all leaves proven exact `str`,
            // count fitting in u8, no leaf aliasing an intermediate dst, and
            // frame register headroom for the operand window.
            let count = leaf_operands.len();
            if chain_positions.len() >= 2
                && leaf_operands.iter().all(|reg| str_regs.contains(reg))
                && let Ok(encoded_count) = u8::try_from(count)
            {
                let final_dst = *intermediate_dsts.last().unwrap();
                let intermediates = &intermediate_dsts[..intermediate_dsts.len() - 1];
                let leaf_aliases_intermediate =
                    leaf_operands.iter().any(|r| intermediates.contains(r));
                if !leaf_aliases_intermediate
                    && let Some(next_num_regs) = num_regs.checked_add(u32::from(encoded_count))
                    && next_num_regs <= MAX_FRAME_REGS
                {
                    // Allocate fresh consecutive registers for the operand window.
                    let base = *num_regs;
                    *num_regs = next_num_regs;

                    // Rebuild the instruction list, inserting count Moves + 1 Concat in
                    // place of the chain, growing the vector by 2.
                    let first_pos = chain_positions[0];
                    let last_pos = *chain_positions.last().unwrap();
                    let chain_len = chain_positions.len(); // count - 1
                    let new_insn_count = count + 1; // count Moves + 1 Concat
                    // delta = new_insn_count - chain_len = (count+1) - (count-1) = +2
                    let delta: i64 = new_insn_count as i64 - chain_len as i64;

                    let mut old_to_new = vec![0usize; n + 1];
                    for k in 0..=first_pos {
                        old_to_new[k] = k;
                    }
                    // Chain positions [first_pos, last_pos] all redirect to first_pos
                    // (jump targets that aimed at any chain instruction land at the first Move).
                    for k in first_pos..=last_pos {
                        old_to_new[k] = first_pos;
                    }
                    for k in (last_pos + 1)..=n {
                        old_to_new[k] = (k as i64 + delta) as usize;
                    }

                    let mut new_vec: Vec<Insn> = Vec::with_capacity(n + 2);
                    let mut new_locs = SourceLocsBuilder::like(locs, n + 2);
                    for (k, insn) in insns.into_iter().enumerate() {
                        if k == first_pos {
                            // Emit count Moves into the fresh register window.
                            for (m, &operand_reg) in leaf_operands.iter().enumerate() {
                                new_vec.push(Insn::Move(base + m as u32, operand_reg));
                                new_locs.push_line_only(locs, first_pos);
                            }
                            // Emit the Concat.
                            new_vec.push(Insn::Concat {
                                dst: final_dst,
                                base,
                                count: encoded_count,
                            });
                            new_locs.push_from(locs, last_pos);
                        } else if k > first_pos && k <= last_pos {
                            // Skip the remaining chain BinOps (already replaced above).
                        } else {
                            // Rewrite jump offsets for non-chain instructions.
                            new_vec.push(rewrite_offsets(insn, k, &old_to_new));
                            new_locs.push_from(locs, k);
                        }
                    }

                    *locs = new_locs.finish();
                    return (new_vec, true);
                }
            }
        }

        apply_str_regs_transfer(&insns[i], descs, consts, num_locals, &mut str_regs);
    }

    (insns, false)
}
