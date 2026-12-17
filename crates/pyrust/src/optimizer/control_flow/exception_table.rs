// ─── Zero-cost exception table ─────────────────────────────────────────────────

use crate::bytecode::Insn;

use super::compaction::{SourceLocs, compact_with_locs};
use super::ctx::BytecodeCtx;

/// Sentinel in an exception table meaning "no handler covers this pc".
pub(crate) const EXC_NO_HANDLER: u32 = u32::MAX;

/// Build a per-pc exception-handler table from the (PC-balanced)
/// `SetupExcept`/`PopExcept` structure, then strip those two instructions from
/// the stream (CPython 3.11 "zero-cost" model).
///
/// Returns `(new_insns, exc_table)` where `exc_table[pc]` is the absolute target
/// PC (in the *new*, post-strip instruction space) of the innermost exception
/// handler active when an exception is raised at `pc`, or [`EXC_NO_HANDLER`] if
/// none.  `SetupExcept`/`PopExcept` are removed entirely, so entering/leaving a
/// `try` costs nothing at runtime — the cost moves to the rare raise/unwind,
/// which does a single O(1) table lookup instead of a per-frame block push/pop.
///
/// On the bail path (handler stack not statically consistent at every PC) the
/// stream is returned unchanged with an **empty** table; the VM then keeps the
/// dynamic `SetupExcept`/`PopExcept` handler stack.  The compiler emits balanced,
/// properly-nested `SetupExcept`/`PopExcept`, so in practice this never bails;
/// the check is a safety net that guarantees we never produce an incorrect table.
#[cfg(test)]
pub(in crate::optimizer) fn build_exc_table(insns: Vec<Insn>) -> (Vec<Insn>, Vec<u32>) {
    build_exc_table_with_locs(insns, &mut SourceLocs::empty(), &mut BytecodeCtx::new())
}

/// [`build_exc_table`] updating parallel [`SourceLocs`] in lockstep when
/// `SetupExcept`/`PopExcept` instructions are stripped.
pub(in crate::optimizer) fn build_exc_table_with_locs(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    ctx: &mut BytecodeCtx,
) -> (Vec<Insn>, Vec<u32>) {
    let n = insns.len();
    locs.debug_assert_aligned(n);

    // Fast out: no exception handlers at all → zero-allocation empty table,
    // nothing to strip.  The VM treats an empty `exc_table` with no
    // `SetupExcept` instructions identically to all-`EXC_NO_HANDLER`.
    if !ctx.has_setup_except(&insns) {
        return (insns, Vec::new());
    }

    // Safety net: a statically inconsistent handler stack means the per-pc table
    // would be ambiguous.  Hand the (unstripped) stream back with an empty table
    // and let the VM keep the dynamic SetupExcept/PopExcept handler stack.
    //
    // `handler_at[pc]` (original PC space) = innermost active handler at `pc`,
    // or `usize::MAX` for none / unreachable.
    let mut handler_at: Vec<usize> = vec![usize::MAX; n];
    {
        let Some(stack_in) = ctx.handler_stacks(&insns) else {
            return (insns, Vec::new());
        };
        for pc in 0..n {
            if let Some(stack) = &stack_in[pc]
                && let Some(&h) = stack.last()
            {
                handler_at[pc] = h;
            }
        }
    }

    // Strip SetupExcept/PopExcept and retarget all jumps via the shared compact
    // machinery, then remap `handler_at` into the new PC space.
    let keep: Vec<bool> = insns
        .iter()
        .map(|i| !matches!(i, Insn::SetupExcept(_) | Insn::PopExcept))
        .collect();

    // Replicate compact's old→new index map so we can remap handler targets.
    let mut to_new = vec![0usize; n + 1];
    let mut cnt = 0usize;
    for i in 0..n {
        to_new[i] = cnt;
        if keep[i] {
            cnt += 1;
        }
    }
    to_new[n] = cnt;

    let new_insns = compact_with_locs(insns, locs, &keep);
    let new_len = new_insns.len();
    debug_assert_eq!(new_len, cnt);
    ctx.invalidate_cfg();

    let mut exc_table = vec![EXC_NO_HANDLER; new_len];
    let mut has_any_handler = false;
    for old_pc in 0..n {
        if !keep[old_pc] {
            continue;
        }
        let new_pc = to_new[old_pc];
        let h = handler_at[old_pc];
        exc_table[new_pc] = if h == usize::MAX {
            EXC_NO_HANDLER
        } else {
            has_any_handler = true;
            // A handler target is always a SetupExcept jump target, i.e. the
            // first kept instruction at-or-after the removed SetupExcept's
            // destination — exactly compact's redirect rule.
            to_new[h] as u32
        };
    }

    if !has_any_handler {
        exc_table = Vec::new();
    }

    (new_insns, exc_table)
}

/// True for either a populated zero-cost table or a conservative dynamic-stack
/// fallback stream.  On the latter path `build_exc_table` intentionally returns
/// an empty table while retaining `SetupExcept`; treating that code as
/// handler-free would incorrectly admit it to call/generator trampolines.
#[cfg(test)]
pub(in crate::optimizer) fn has_exception_handlers(insns: &[Insn], exc_table: &[u32]) -> bool {
    exc_table.iter().any(|&target| target != EXC_NO_HANDLER)
        || insns
            .iter()
            .any(|insn| matches!(insn, Insn::SetupExcept(_)))
}
