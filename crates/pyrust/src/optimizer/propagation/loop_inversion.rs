// ─── Loop inversion ────────────────────────────────────────────────────────────

use crate::bytecode::Insn;
use crate::optimizer::control_flow::{BytecodeCtx, SourceLocs, compact_with_locs};

/// Eliminate the unconditional back-edge `Jump` from `while COND: body` loops.
///
/// ## Pattern (VM offset semantics: `jump_pc!(k) = current_pc + 1 + k`)
///
/// A while-loop compiled to:
/// ```text
/// [j]   CmpJumpIfFalse*(r, op, b_or_c, k)   ; exit to [j+k+1] if cond false
/// [j+1] body_insn_1
/// …
/// [j+k] Jump(-(k+1))                         ; back-edge to [j]
/// ```
///
/// is transformed to:
/// ```text
/// [j]   CmpJumpIfFalse*(r, op, b_or_c, k)   ; initial guard — unchanged
/// [j+1] body_insn_1
/// …
/// [j+k] CmpJumpIfTrue*(r, op, b_or_c, -k)   ; re-check; if true, jump to [j+1]
/// ```
///
/// The back-edge `Jump` is replaced by a conditional jump that re-checks the
/// loop condition and either loops back to `[j+1]` (body start) or falls through
/// to `[j+k+1]` (exit).  This saves one full VM dispatch per iteration on the
/// hot path.
///
/// ## Correctness notes
///
/// - **`continue`**: generates `Jump(-(m+1))` targeting `[j]` (the initial guard).
///   After inversion the initial guard at `[j]` still exists, so `continue` works
///   correctly — the guard re-checks the condition and falls through to `[j+1]`.
/// - **`break`**: generates a forward jump to `[j+k+1]`.  Unchanged.
/// - **0-iteration loops**: the initial guard at `[j]` exits to `[j+k+1]` immediately.
/// - **Nested loops**: each is handled independently, innermost first.
///
/// ## Guards
///
/// - `k >= 2`: at least one real body instruction before the back-edge Jump.
///   (`k == 1` would mean the body is just the Jump itself, which pass_dead_code
///   would already have removed or which is a degenerate loop with no real body.)
/// - `j + k < n`: the back-edge index must be in bounds.
pub(in crate::optimizer) fn pass_loop_inversion(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    if !ctx.has_uncond_back_edge(&insns) {
        return insns;
    }
    let mut out = insns;
    let n = out.len();
    let mut changed = false;
    for j in 0..n {
        // Match the loop header: CmpJumpIfFalseConst, CmpJumpIfFalse,
        // CmpJumpIfTrueConst, or CmpJumpIfTrue.
        // Extract (register, op, rhs-operand, forward-offset k) without cloning `Insn`.
        match out[j] {
            Insn::CmpJumpIfFalseConst(r, op, c, k) => {
                if k < 2 {
                    continue;
                }
                let back = j + k as usize;
                if back >= n {
                    continue;
                }
                // Verify the back-edge: Jump(-(k+1)) at [j+k] targets [j].
                // Proof: (j+k) + 1 + (-(k+1)) = j. ✓
                match out[back] {
                    Insn::Jump(bk) if bk == -(k + 1) => {}
                    _ => continue,
                }
                // Replace unconditional back-edge with CmpJumpIfTrueConst targeting [j+1].
                // new_offset = -k  because  (j+k) + 1 + (-k) = j+1. ✓
                out[back] = Insn::CmpJumpIfTrueConst(r, op, c, -k);
                // The inverted back-edge re-runs the header test at `j` and must
                // inherit its source line and PEP 657 caret span.
                locs.copy_slot(back, j);
                changed = true;
            }
            Insn::CmpJumpIfFalse(r, op, b, k) => {
                if k < 2 {
                    continue;
                }
                let back = j + k as usize;
                if back >= n {
                    continue;
                }
                match out[back] {
                    Insn::Jump(bk) if bk == -(k + 1) => {}
                    _ => continue,
                }
                out[back] = Insn::CmpJumpIfTrue(r, op, b, -k);
                locs.copy_slot(back, j);
                changed = true;
            }
            // Case: `while True: if cond: break; body` shape.
            //
            // The header CmpJumpIfTrueConst(r, op, c, k) exits to [j+k+1] when
            // the break condition is TRUE.  The back-edge Jump(-(k+1)) at [j+k]
            // unconditionally returns to [j].  We replace the Jump with
            // CmpJumpIfFalseConst(r, op, c, -k): when the condition is FALSE
            // (not yet time to break), jump to (j+k+1)+(-k) = j+1 (body start);
            // when the condition is TRUE (time to break), fall through to [j+k+1]
            // (the exit).  No operator negation needed — just swap True↔False
            // variant with the same (r, op, c).
            Insn::CmpJumpIfTrueConst(r, op, c, k) => {
                if k < 2 {
                    continue;
                }
                let back = j + k as usize;
                if back >= n {
                    continue;
                }
                // Verify the back-edge: Jump(-(k+1)) at [j+k] targets [j].
                match out[back] {
                    Insn::Jump(bk) if bk == -(k + 1) => {}
                    _ => continue,
                }
                // Replace with CmpJumpIfFalseConst targeting [j+1].
                // new_offset = -k  because  (j+k) + 1 + (-k) = j+1. ✓
                out[back] = Insn::CmpJumpIfFalseConst(r, op, c, -k);
                locs.copy_slot(back, j);
                changed = true;
            }
            Insn::CmpJumpIfTrue(r, op, b, k) => {
                if k < 2 {
                    continue;
                }
                let back = j + k as usize;
                if back >= n {
                    continue;
                }
                match out[back] {
                    Insn::Jump(bk) if bk == -(k + 1) => {}
                    _ => continue,
                }
                out[back] = Insn::CmpJumpIfFalse(r, op, b, -k);
                locs.copy_slot(back, j);
                changed = true;
            }
            _ => {}
        }
    }
    if changed {
        ctx.invalidate_cfg();
    }
    out
}

#[inline]
fn is_trivial_nop(insn: &Insn) -> bool {
    match insn {
        Insn::Jump(0) => true,
        Insn::Move(dst, src) => dst == src,
        _ => false,
    }
}

pub(in crate::optimizer) fn pass_trivial_nop(insns: Vec<Insn>, locs: &mut SourceLocs) -> Vec<Insn> {
    if !insns.iter().any(is_trivial_nop) {
        return insns;
    }
    let keep: Vec<bool> = insns.iter().map(|insn| !is_trivial_nop(insn)).collect();
    compact_with_locs(insns, locs, &keep)
}
