// ─── Pair-unpack direct fast-local planning and post-exit liveness ──────────

use crate::bytecode::{Insn, InsnDesc, Reg};
use crate::optimizer::effects::is_terminator;
use crate::optimizer::register_analysis::{insn_reads_reg, insn_writes_reg};

use super::super::types::{IntLoopPairUnpack, int_loop_target};
use super::detect::DetectedLoop;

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
pub(super) fn analyze_pair_unpack(
    insns: &[Insn],
    descs: &[InsnDesc],
    num_locals: u32,
    detected: &DetectedLoop,
    body_int_reads: Option<&[Reg]>,
    syncs: &[(Reg, u16)],
) -> Option<IntLoopPairUnpack> {
    let orig_base = detected.pair_base?;
    let h = detected.head;
    let back = detected.back;
    let Insn::ForIter(for_dst, _, _) = insns[h] else {
        unreachable!("pair_base is only set for ForIter headers");
    };
    let body_int_reads = body_int_reads.expect("pair_base captured body_int_reads");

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

    Some(IntLoopPairUnpack {
        fast_base,
        side_exit_resume,
        first_needs_int,
        second_needs_int,
        dead_moves,
    })
}
