// ─── Exit-block inlining ───────────────────────────────────────────────────────

use crate::bytecode::{Insn, InsnDesc};
use crate::optimizer::control_flow::{
    BytecodeCtx, EMPTY_CARET_SPAN, SourceLocs, compact_with_locs,
};
use crate::optimizer::register_analysis::{for_each_write, temp_reg_live_from_cfg};

/// Replace an unconditional `Jump(k)` with the instruction it targets when that
/// target is a single-instruction terminal (`Return(r)` or `ReturnNone`).
///
/// ## Rationale
///
/// Compiled `if/else` branches often look like:
///
/// ```text
/// // true branch
/// LoadConst(r, 1)
/// Jump(k)           ← points to epilogue Return
/// // false branch
/// LoadConst(r, 0)
/// Jump(k)           ← same epilogue Return
/// // epilogue
/// Return(r)
/// ```
///
/// Replacing both Jumps with `Return(r)` directly — a 1-for-1 substitution that
/// leaves all other offsets intact — eliminates two taken branches.  The now-dead
/// epilogue `Return` is removed in the subsequent `pass_dead_code`.
///
/// Only single-instruction terminals are inlined to avoid shifting instruction
/// offsets (which would require a separate offset-fixup pass).
pub(in crate::optimizer) fn pass_exit_inline(
    mut insns: Vec<Insn>,
    locs: &mut SourceLocs,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    let n = insns.len();
    let mut changed = false;
    for i in 0..n {
        if let Insn::Jump(k) = insns[i] {
            let target = (i as i64 + 1 + k as i64) as usize;
            if target < n && target != i {
                match &insns[target] {
                    Insn::Return(r) => {
                        insns[i] = Insn::Return(*r);
                        locs.copy_slot(i, target);
                        changed = true;
                    }
                    Insn::ReturnNone => {
                        insns[i] = Insn::ReturnNone;
                        locs.copy_slot(i, target);
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
    }
    if changed {
        ctx.invalidate_cfg();
    }
    insns
}

// ─── NOT-inversion ─────────────────────────────────────────────────────────────

/// Absorb `UnaryOp(r, Not, src)` into the following conditional jump by
/// inverting the branch sense, eliminating the boolean intermediate register.
///
/// ## Patterns
///
/// ```text
/// UnaryOp(r, Not, src) + JumpIfFalse(r, k)  →  JumpIfTrue(src, k)
/// UnaryOp(r, Not, src) + JumpIfTrue(r, k)   →  JumpIfFalse(src, k)
/// ```
///
/// ## Guards
/// - `r >= num_locals`: only fuse temp registers (named locals could be inspected
///   after the branch, e.g. in closures).
/// - `r` is dead along every CFG path (including backward branches / loops and
///   active exception handlers) leaving the conditional jump (`i + 2` and the
///   branch target).
/// - the conditional is not an incoming jump target: fallthrough from the
///   UnaryOp must be its only predecessor.
///
/// ## Correctness
/// `not x` returns `bool`; the branch only tests truthiness.  Because
/// `bool(not x)` has the same truthiness as `not x`, inverting the branch
/// and removing the `UnaryOp` is semantically equivalent.
///
/// Reference: Lua `lcode.c` `jumponcond()`.
pub(in crate::optimizer) fn pass_not_invert(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &[InsnDesc],
    num_locals: u32,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    use crate::ast::UnaryOp;

    let n = insns.len();
    if n < 2 {
        return insns;
    }
    let has_candidate = insns.windows(2).any(|w| {
        matches!(
            (&w[0], &w[1]),
            (
                Insn::UnaryOp(r, UnaryOp::Not, _),
                Insn::JumpIfFalse(cond, _) | Insn::JumpIfTrue(cond, _),
            ) if *r == *cond && *r >= num_locals
        )
    });
    if !has_candidate {
        return insns;
    }

    let mut transformed = insns;
    let mut keep = vec![true; n];
    // The trailing conditional may be a merge point reached from another
    // predecessor that did not execute this UnaryOp (notably the shared truth
    // test after a ternary).  Replacing that test with one of the UnaryOp's
    // source register would change the incoming path's condition.  Only fuse
    // when fallthrough from the UnaryOp is the conditional's sole entry.
    let (is_jump_target, _, handler_stacks) = ctx.jump_targets_and_except_stacks(&transformed);
    let mut inverted_any = false;

    let mut i = 0;
    while i + 1 < n {
        if is_jump_target[i + 1] {
            i += 1;
            continue;
        }
        let candidate: Option<(u32, u32, i32, Insn)> = match (&transformed[i], &transformed[i + 1])
        {
            (Insn::UnaryOp(r, UnaryOp::Not, src), Insn::JumpIfFalse(cond, k))
                if *r == *cond && *r >= num_locals =>
            {
                Some((*r, *src, *k, Insn::JumpIfTrue(*src, *k)))
            }
            (Insn::UnaryOp(r, UnaryOp::Not, src), Insn::JumpIfTrue(cond, k))
                if *r == *cond && *r >= num_locals =>
            {
                Some((*r, *src, *k, Insn::JumpIfFalse(*src, *k)))
            }
            _ => None,
        };
        if let Some((reg, src, k, new_insn)) = candidate {
            // Soundness check: fusing drops the write to `reg`.  Verify `reg`
            // is dead along both outgoing CFG edges (fallthrough `i + 2` and
            // branch target, including backward edges / loops).
            let target = i as i64 + 2 + i64::from(k);
            let live_fallthrough = temp_reg_live_from_cfg(
                &transformed,
                descs,
                Some(&keep),
                handler_stacks,
                i + 2,
                reg,
            );
            let live_target = target >= 0
                && (target as usize) < n
                && temp_reg_live_from_cfg(
                    &transformed,
                    descs,
                    Some(&keep),
                    handler_stacks,
                    target as usize,
                    reg,
                );
            if !live_fallthrough && !live_target {
                keep[i] = false;
                transformed[i + 1] = new_insn;
                inverted_any = true;
                if locs.line_at(i + 1) == 0 {
                    locs.set_line(i + 1, locs.line_at(i));
                }
                // Issue #2588: CPython anchors a fused `not expr` boolean jump
                // at the operand's span when the preceding instruction produced
                // `src` on the same source line (e.g. `if not B():`).
                if i > 0 && locs.line_at(i - 1) == locs.line_at(i + 1) {
                    let mut prev_writes_src = false;
                    for_each_write(&transformed[i - 1], descs, |w| {
                        if w == src {
                            prev_writes_src = true;
                        }
                    });
                    if prev_writes_src {
                        let operand_col = locs.col_at(i - 1);
                        if operand_col != EMPTY_CARET_SPAN {
                            locs.set_col(i + 1, operand_col);
                        }
                    }
                }
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    if !inverted_any {
        return transformed;
    }
    let out = compact_with_locs(transformed, locs, &keep);
    ctx.invalidate_cfg();
    out
}
