// ─── Counted back-edge and continue-path latch fusion analysis ──────────────

use crate::ast::BinaryOp;
use crate::bytecode::{Insn, MAX_FRAME_REGS, Reg};
use crate::value::Value;

use super::super::types::{
    IntLoopCandidateKind, IntLoopContinueLatch, IntLoopCountedLatch, flip_int_cmp_op,
    int_loop_latch_step, int_loop_target,
};
use super::detect::DetectedLoop;

/// Planned counted-latch and continue-path fusions for a candidate region,
/// plus any constant-bound temporary register reserved for `CountCmpJump*`.
pub(super) struct LatchFusionPlan {
    pub(super) const_fuse: Option<(Reg, u16)>,
    pub(super) counted_latch: Option<IntLoopCountedLatch>,
    pub(super) continue_latches: Vec<IntLoopContinueLatch>,
}

impl LatchFusionPlan {
    pub(super) fn has_fusion(&self) -> bool {
        self.counted_latch.is_some() || !self.continue_latches.is_empty()
    }
}

fn prev_non_sync_pc(insns: &[Insn], start: usize, end: usize) -> Option<usize> {
    (start..end)
        .rev()
        .find(|&i| !matches!(insns[i], Insn::SyncModuleGlobal(..)))
}

fn has_interior_landing(
    insns: &[Insn],
    head: usize,
    back: usize,
    step_pc: usize,
    end_pc: usize,
) -> bool {
    insns[head..=back]
        .iter()
        .enumerate()
        .filter_map(|(rel, region_insn)| int_loop_target(head + rel, region_insn))
        .any(|t| t > step_pc && t <= end_pc)
}

fn orient_cmp(var: Reg, a: Reg, op: BinaryOp, b: Reg) -> Option<(BinaryOp, Reg)> {
    if a == var {
        Some((op, b))
    } else if b == var {
        flip_int_cmp_op(op).map(|flipped| (flipped, a))
    } else {
        None
    }
}

fn orient_len_cmp(var: Reg, callee: Reg, a: Reg, op: BinaryOp, b: Reg) -> Option<BinaryOp> {
    if a == var && b == callee {
        Some(op)
    } else if b == var && a == callee {
        flip_int_cmp_op(op)
    } else {
        None
    }
}

/// Detect back-edge fusion: the last non-sync instruction before `back` is a
/// self-updating `Add`/`Sub` immediate/constant step paired with a comparison
/// back-edge (or a `len`-header comparison).
fn find_counted_latch(
    insns: &[Insn],
    consts: &[Value],
    detected: &DetectedLoop,
    num_regs: u32,
    const_fuse: &mut Option<(Reg, u16)>,
) -> Option<IntLoopCountedLatch> {
    let step_pc = prev_non_sync_pc(insns, detected.head, detected.back)?;
    if has_interior_landing(insns, detected.head, detected.back, step_pc, detected.back) {
        return None;
    }
    let (var, imm) = int_loop_latch_step(&insns[step_pc], consts)?;
    match detected.kind {
        IntLoopCandidateKind::Inverted | IntLoopCandidateKind::BottomTested => {
            match insns[detected.back] {
                Insn::CmpJumpIfTrue(a, op, b, off) | Insn::CmpJumpIfFalse(a, op, b, off) => {
                    let (op, stop) = orient_cmp(var, a, op, b)?;
                    Some(IntLoopCountedLatch {
                        step_pc,
                        var,
                        op,
                        stop,
                        imm,
                        jump_when_true: matches!(insns[detected.back], Insn::CmpJumpIfTrue(..)),
                        orig_off: off,
                    })
                }
                Insn::CmpJumpIfTrueConst(a, op, cidx, off)
                | Insn::CmpJumpIfFalseConst(a, op, cidx, off)
                    if a == var && num_regs < MAX_FRAME_REGS =>
                {
                    let tmp = num_regs as Reg;
                    *const_fuse = Some((tmp, cidx));
                    Some(IntLoopCountedLatch {
                        step_pc,
                        var,
                        op,
                        stop: tmp,
                        imm,
                        jump_when_true: matches!(
                            insns[detected.back],
                            Insn::CmpJumpIfTrueConst(..)
                        ),
                        orig_off: off,
                    })
                }
                _ => None,
            }
        }
        IntLoopCandidateKind::LenHeaderWhile { callee, seq, .. }
            if step_pc > detected.hdr && var != seq =>
        {
            match insns[detected.hdr] {
                Insn::CmpJumpIfFalse(a, op, b, _) | Insn::CmpJumpIfTrue(a, op, b, _) => {
                    let op = orient_len_cmp(var, callee, a, op, b)?;
                    Some(IntLoopCountedLatch {
                        step_pc,
                        var,
                        op,
                        stop: callee,
                        imm,
                        jump_when_true: matches!(insns[detected.hdr], Insn::CmpJumpIfFalse(..)),
                        orig_off: (detected.hdr as i64 - detected.back as i64) as i32,
                    })
                }
                _ => None,
            }
        }
        IntLoopCandidateKind::ForIter { .. } | IntLoopCandidateKind::LenHeaderWhile { .. } => None,
    }
}

/// Detect continue-path fusion (#3725): interior `BinOpImm`/`BinOpConst` +
/// optional `SyncModuleGlobal`s + `Jump -> head` threaded through the loop
/// header's comparison into `CountCmpJump{True,False} -> body` +
/// `Jump -> exit`.
fn find_continue_latches(
    insns: &[Insn],
    consts: &[Value],
    detected: &DetectedLoop,
    num_regs: u32,
    const_fuse: &mut Option<(Reg, u16)>,
) -> Vec<IntLoopContinueLatch> {
    let mut continue_latches: Vec<IntLoopContinueLatch> = Vec::new();
    if !matches!(
        detected.kind,
        IntLoopCandidateKind::Inverted | IntLoopCandidateKind::LenHeaderWhile { .. }
    ) {
        return continue_latches;
    }
    let Some(exit_target) = int_loop_target(detected.hdr, &insns[detected.hdr]) else {
        return continue_latches;
    };
    if exit_target <= detected.back {
        return continue_latches;
    }

    for jump_pc in (detected.hdr + 1)..detected.back {
        let Insn::Jump(off) = insns[jump_pc] else {
            continue;
        };
        if off >= 0 || (jump_pc as i64 + 1 + i64::from(off)) != detected.head as i64 {
            continue;
        }
        let Some(step_pc) = prev_non_sync_pc(insns, detected.hdr + 1, jump_pc) else {
            continue;
        };
        if continue_latches
            .last()
            .is_some_and(|prev| step_pc <= prev.jump_pc)
        {
            continue;
        }
        if has_interior_landing(insns, detected.head, detected.back, step_pc, jump_pc) {
            continue;
        }
        let Some((var, imm)) = int_loop_latch_step(&insns[step_pc], consts) else {
            continue;
        };
        let matched = match detected.kind {
            IntLoopCandidateKind::Inverted => match insns[detected.hdr] {
                Insn::CmpJumpIfFalse(a, op, b, _) | Insn::CmpJumpIfTrue(a, op, b, _) => {
                    orient_cmp(var, a, op, b).map(|(op, stop)| {
                        (
                            op,
                            stop,
                            matches!(insns[detected.hdr], Insn::CmpJumpIfFalse(..)),
                        )
                    })
                }
                Insn::CmpJumpIfFalseConst(a, op, cidx, _)
                | Insn::CmpJumpIfTrueConst(a, op, cidx, _)
                    if a == var =>
                {
                    let stop_reg = match *const_fuse {
                        Some((tmp, existing_cidx)) if existing_cidx == cidx => Some(tmp),
                        None if num_regs < MAX_FRAME_REGS => {
                            let tmp = num_regs as Reg;
                            *const_fuse = Some((tmp, cidx));
                            Some(tmp)
                        }
                        _ => None,
                    };
                    stop_reg.map(|stop| {
                        (
                            op,
                            stop,
                            matches!(insns[detected.hdr], Insn::CmpJumpIfFalseConst(..)),
                        )
                    })
                }
                _ => None,
            },
            IntLoopCandidateKind::LenHeaderWhile { callee, seq, .. } if var != seq => {
                match insns[detected.hdr] {
                    Insn::CmpJumpIfFalse(a, op, b, _) | Insn::CmpJumpIfTrue(a, op, b, _) => {
                        orient_len_cmp(var, callee, a, op, b).map(|op| {
                            (
                                op,
                                callee,
                                matches!(insns[detected.hdr], Insn::CmpJumpIfFalse(..)),
                            )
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

    continue_latches
}

/// Analyze back-edge and interior continue-path latch fusion opportunities for
/// `detected` without committing the frame-register increment yet.
pub(super) fn analyze_latch_fusion(
    insns: &[Insn],
    consts: &[Value],
    detected: &DetectedLoop,
    num_regs: u32,
) -> LatchFusionPlan {
    let mut const_fuse: Option<(Reg, u16)> = None;
    let counted_latch = find_counted_latch(insns, consts, detected, num_regs, &mut const_fuse);
    let continue_latches =
        find_continue_latches(insns, consts, detected, num_regs, &mut const_fuse);
    LatchFusionPlan {
        const_fuse,
        counted_latch,
        continue_latches,
    }
}
