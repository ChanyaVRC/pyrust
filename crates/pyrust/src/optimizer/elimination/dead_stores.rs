use std::collections::HashSet;

use crate::bytecode::{Insn, InsnDesc};
use crate::optimizer::control_flow::{BytecodeCtx, SourceLocs, compact_with_locs};
use crate::optimizer::effects::{
    debug_assert_no_late_stage_insns, is_control_flow, is_terminator, may_invalidate_named_locals,
};
use crate::optimizer::register_analysis::{
    InlineBoolBuf, TempBitset, for_each_read, for_each_write, insn_is_back_edge,
};

/// Remove writes to temp registers whose stored value is never read before
/// the next write to the same register.
///
/// ## Safety restrictions
///
/// - Only temp registers (`>= num_locals`) are considered; named locals may
///   escape via closures.
/// - Only *unconditionally pure* instructions are removed: `LoadConst`,
///   `LoadNone`, `Move`, and `CopyReg`.  Instructions that can raise exceptions
///   (`LoadGlobal` → NameError; `BinOp`/`BinOpConst` → ValueError /
///   ZeroDivisionError / etc.; `UnaryOp` → TypeError) are always preserved so
///   that expression statements like `a << b` or `undefined_name` still
///   propagate their errors instead of being silently dropped.
/// - Calls are never removed. Even a compiler-classified pure name can be
///   rebound through an explicit/shared namespace mirror without a bytecode
///   write to the named register. A dead-result call must therefore remain
///   observable unless a future optimizer carries a runtime binding-identity
///   guard.
/// - A back-edge guard (`slice_has_back_edge`) prevents removing a store that
///   is the initial value consumed by a later loop iteration.
pub(in crate::optimizer) fn pass_dead_store_elim(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    descs: &[InsnDesc],
    num_locals: u32,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    debug_assert_no_late_stage_insns(&insns, "pass_dead_store_elim");
    let n = insns.len();
    let has_removable_store = insns.iter().any(|insn| {
        matches!(
            insn,
            Insn::LoadConst(r, _) | Insn::LoadNone(r) | Insn::Move(r, _) if *r >= num_locals
        )
    });
    if !has_removable_store {
        return insns;
    }
    let mut keep = vec![true; n];

    // Pre-scan: record every temp register (>= num_locals) that is read at least
    // once anywhere in the function, and the highest register index seen (used to
    // size the per-register liveness arrays below).  A temp that is read nowhere
    // is provably dead everywhere — it cannot be live on a loop back-edge because
    // temps are single-assignment (by the compiler) and are never shared across
    // iterations or external frames. This lets us remove dead temp stores even
    // when a later, unrelated loop leaves a back-edge visible after them.
    let mut read_anywhere: HashSet<u32> = HashSet::new();
    let mut max_reg: u32 = num_locals;
    for insn in &insns {
        for_each_read(insn, descs, |r| {
            max_reg = max_reg.max(r);
            if r >= num_locals {
                read_anywhere.insert(r);
            }
        });
        for_each_write(insn, descs, |w| {
            max_reg = max_reg.max(w);
        });
    }
    let has_back_edges = ctx.has_back_edges(&insns);
    let is_jump_target = ctx.is_jump_target(&insns);

    // Forward block-local pass (#4154):
    // 1. Identify which temp registers (>= num_locals) are strictly block-local
    //    (every read is dominated by an unconditional write in the same
    //    straight-line run with no intervening jump/handler target).  A
    //    block-local temp is never live across a control-flow edge — including
    //    loop back-edges and exception edges — so a dead write to it inside a
    //    loop (such as a leftover `Move` from `pass_copy_prop`) can be removed
    //    even when the same temp slot was reused in another block.
    // 2. For `Move(dst, src)` with `dst >= num_locals`, record whether `src` is
    //    proven initialized in the same basic block so removing the `Move`
    //    cannot suppress an `UnboundLocalError`.
    let reg_slots = (max_reg as usize) + 1;
    let mut defined_temps = TempBitset::new();
    let mut escaping_temps = TempBitset::new();
    let mut init_regs = vec![false; reg_slots];
    let mut init_list: Vec<u32> = Vec::new();
    let mut move_src_initialized = vec![false; n];
    for (idx, insn) in insns.iter().enumerate() {
        if idx == 0 || is_jump_target[idx] {
            defined_temps.clear();
            for r in init_list.drain(..) {
                init_regs[r as usize] = false;
            }
        }
        if let Insn::Move(dst, src) = insn
            && *dst >= num_locals
        {
            move_src_initialized[idx] = init_regs[*src as usize];
        }
        for_each_read(insn, descs, |r| {
            if r >= num_locals && !defined_temps.contains((r - num_locals) as usize) {
                escaping_temps.insert((r - num_locals) as usize);
            }
        });
        if may_invalidate_named_locals(insn) {
            init_list.retain(|&r| {
                if r < num_locals {
                    init_regs[r as usize] = false;
                    false
                } else {
                    true
                }
            });
        }
        match insn {
            Insn::DeleteLocal(r, _, _) => {
                init_regs[*r as usize] = false;
            }
            // `MatchClassPositional` writes its extracted slots conditionally
            // on match failure; treat only unconditional writes as killing or
            // initializing.
            Insn::MatchClassPositional(_) => {}
            _ => {
                for_each_write(insn, descs, |w| {
                    if w >= num_locals {
                        defined_temps.insert((w - num_locals) as usize);
                    }
                    if !init_regs[w as usize] {
                        init_regs[w as usize] = true;
                        init_list.push(w);
                    }
                });
            }
        }
        if is_terminator(insn) || matches!(insn, Insn::Jump(_)) {
            defined_temps.clear();
            for r in init_list.drain(..) {
                init_regs[r as usize] = false;
            }
        }
    }

    // Suffix back-edge map: `back_edge_after[i]` is true iff any instruction at
    // index `> i` is a backward branch.  Computing this once turns the per-store
    // `slice_has_back_edge(&insns[i + 1..])` lookup (an O(n) tail scan) into an
    // O(1) array read, so this pass stays linear instead of O(n²) on long
    // single-block instruction streams (issue #2002).  Skipped completely when
    // `ctx.has_back_edges` is false.
    let back_edge_after_buf = if has_back_edges {
        let mut buf = InlineBoolBuf::new(n + 1, false);
        let slice = &mut buf.as_mut_slice()[..=n];
        for i in (0..n).rev() {
            slice[i] = slice[i + 1] || insn_is_back_edge(&insns[i]);
        }
        Some(buf)
    } else {
        None
    };

    // The dead-store decision for a store at index `i` to register `r` mirrors
    // `reg_is_read_before_next_write(&insns[i + 1..], r)`, which returns at the
    // first instruction `j > i` matching, in priority order: (1) reads r → true,
    // (2) terminator → false, (3) control-flow → true, (4) kills r → false; with
    // a read taking priority over a kill/control-flow at the same instruction.
    //
    // A single reverse pass computes everything needed in O(1) per store: the
    // nearest control-flow/terminator at-or-after each index (register-
    // independent) plus, per register, the nearest upcoming read and kill.  This
    // replaces the original per-store O(n) tail scan that made the pass O(n²) on
    // long single blocks (a large literal whose elements are all read once by a
    // single trailing `BuildList`/`BuildDict` — issue #2004).
    // `n` sentinel = "no such position".
    let mut next_read = vec![n; reg_slots];
    let mut next_kill = vec![n; reg_slots];
    // Nearest control-flow/terminator strictly after the current scan position,
    // updated as we walk backwards; `cf_pos == n` means none.
    let mut cf_pos = n;
    let mut cf_is_cf = false;
    // Nearest jump/handler target strictly after the current scan position.
    let mut next_target = n;

    for i in (0..n).rev() {
        // At index `i`, `next_read`/`next_kill`/`cf_*`/`next_target` describe
        // positions `> i`.
        let dst = match &insns[i] {
            Insn::LoadConst(r, _) | Insn::LoadNone(r) if *r >= num_locals => Some(*r),
            // VM `Insn::Move` reads `src` via `vm_read`, which raises
            // `UnboundLocalError` if the slot is unset.  Enforce
            // `move_src_initialized[i]` uniformly across all deletion branches
            // so removing a dead `Move` can never elide `UnboundLocalError`.
            Insn::Move(r, _) if *r >= num_locals && move_src_initialized[i] => Some(*r),
            _ => None,
        };
        if let Some(r) = dst {
            // Fast path: register read nowhere in the function ⇒ provably dead.
            if !read_anywhere.contains(&r) {
                keep[i] = false;
            } else if !escaping_temps.contains((r - num_locals) as usize)
                && !(next_read[r as usize] < next_target
                    && next_read[r as usize] <= next_kill[r as usize])
            {
                // Block-local temp never read before the next jump target or
                // unconditional overwrite ⇒ provably dead even inside a loop.
                keep[i] = false;
            } else if back_edge_after_buf
                .as_ref()
                .is_some_and(|buf| buf.as_slice()[i + 1])
            {
                // A back-edge could carry the value into the next iteration.
            } else {
                let read = next_read[r as usize];
                let kill = next_kill[r as usize];
                let dead = if read < cf_pos && read <= kill {
                    false // read first (ties to read) ⇒ value is live
                } else if kill < cf_pos && kill < read {
                    true // killed before any read / control-flow ⇒ dead
                } else if read == cf_pos && cf_pos < n {
                    false // a read on the control-flow/terminator wins ⇒ live
                } else if cf_pos == n {
                    true // fell off the end with no read ⇒ dead
                } else {
                    // Decided by the control-flow instruction: control-flow ⇒
                    // conservatively live; terminator ⇒ dead.
                    !cf_is_cf
                };
                if dead {
                    keep[i] = false;
                }
            }
        }

        // Fold instruction `i` into the running state for the next (lower) index.
        // Reads first so a same-instruction read+kill records the read position
        // (matching the original scan's read-before-write priority).
        for_each_read(&insns[i], descs, |r| {
            next_read[r as usize] = i;
        });
        if !matches!(insns[i], Insn::MatchClassPositional(_)) {
            for_each_write(&insns[i], descs, |w| {
                next_kill[w as usize] = i;
            });
        }
        if is_terminator(&insns[i]) {
            cf_pos = i;
            cf_is_cf = false;
        } else if is_control_flow(&insns[i]) {
            cf_pos = i;
            cf_is_cf = true;
        }
        if i == 0 || is_jump_target[i] {
            next_target = i;
        }
    }

    let out = compact_with_locs(insns, locs, &keep);
    if out.len() != n {
        ctx.invalidate_cfg();
    }
    out
}
