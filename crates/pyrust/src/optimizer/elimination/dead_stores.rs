use crate::bytecode::{Insn, InsnDesc};
use crate::optimizer::control_flow::{BytecodeCtx, SourceLocs, compact_with_locs};
use crate::optimizer::effects::{
    debug_assert_no_late_stage_insns, is_control_flow, is_terminator, may_invalidate_named_locals,
};
use crate::optimizer::register_analysis::{
    InlineBoolBuf, TempBitset, for_each_read, for_each_write, insn_is_back_edge,
};

/// Remove writes to temp registers whose stored value is never read before
/// the next write to the same register, cascading to a fixed point in a single
/// invocation so dead store chains (e.g. `LoadConst(t1, c); Move(t2, t1)` or
/// dead argument-prep moves) are fully eliminated without back-to-back passes.
///
/// ## Safety restrictions
///
/// - Only temp registers (`>= num_locals`) are considered; named locals may
///   escape via closures.
/// - Only *unconditionally pure* instructions are removed: `LoadConst`,
///   `LoadNone`, and `Move` (when the source register is proven initialized in
///   the same basic block so `UnboundLocalError` cannot be elided).
///   Instructions that can raise exceptions (`LoadGlobal` → NameError;
///   `BinOp`/`BinOpConst` → ValueError / ZeroDivisionError / etc.; `UnaryOp` →
///   TypeError) are always preserved so that expression statements like
///   `a << b` or `undefined_name` still propagate their errors instead of
///   being silently dropped.
/// - Calls are never removed. Even a compiler-classified pure name can be
///   rebound through an explicit/shared namespace mirror without a bytecode
///   write to the named register. A dead-result call must therefore remain
///   observable unless a future optimizer carries a runtime binding-identity
///   guard.
/// - A back-edge guard (`back_edge_after_buf`) prevents removing a store that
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

    // Pre-scan for `max_reg` once so all per-register liveness buffers are
    // allocated once and reused across fixpoint cascade rounds.
    let mut max_reg: u32 = num_locals;
    for insn in &insns {
        for_each_read(insn, descs, |r| {
            max_reg = max_reg.max(r);
        });
        for_each_write(insn, descs, |w| {
            max_reg = max_reg.max(w);
        });
    }
    let has_back_edges = ctx.has_back_edges(&insns);
    let is_jump_target = ctx.is_jump_target(&insns);

    // Suffix back-edge map: `back_edge_after[i]` is true iff any instruction at
    // index `> i` is a backward branch.  Computing this once turns the per-store
    // `slice_has_back_edge(&insns[i + 1..])` lookup (an O(n) tail scan) into an
    // O(1) array read, so this pass stays linear instead of O(n²) on long
    // single-block instruction streams (issue #2002).  Invariant across rounds
    // because only `LoadConst` / `LoadNone` / `Move` are ever removed.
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

    let reg_slots = (max_reg as usize) + 1;
    let mut read_anywhere = TempBitset::new();
    let mut defined_temps = TempBitset::new();
    let mut escaping_temps = TempBitset::new();
    let mut init_regs = vec![false; reg_slots];
    let mut init_list: Vec<u32> = Vec::new();
    let mut move_src_initialized = vec![false; n];
    // `n` sentinel = "no such position".
    let mut next_read = vec![n; reg_slots];
    let mut next_kill = vec![n; reg_slots];
    let mut any_removed = false;

    // Fixpoint cascade loop:
    // 1. Inside a single reverse sweep, omitting newly-deleted instructions
    //    from `next_read` / `next_kill` immediately cascades straight-line
    //    same-block dead store chains of arbitrary depth.
    // 2. Repeating while a round removes at least one instruction refreshes
    //    `read_anywhere` and `escaping_temps` over the surviving instructions
    //    (reusing all buffers) so cross-block / loop-guarded cascades also
    //    converge to a true fixed point with a single compaction at the end.
    loop {
        read_anywhere.clear();
        defined_temps.clear();
        escaping_temps.clear();
        for r in init_list.drain(..) {
            init_regs[r as usize] = false;
        }

        // Forward block-local pass (#4154):
        // 1. Record every temp register (>= num_locals) read at least once in
        //    the surviving stream (`read_anywhere`), and identify which temps
        //    are strictly block-local (every read is dominated by an
        //    unconditional write in the same straight-line run with no
        //    intervening jump/handler target).  A block-local temp is never
        //    live across a control-flow edge — including loop back-edges and
        //    exception edges — so a dead write to it inside a loop (such as a
        //    leftover `Move` from `pass_copy_prop`) can be removed even when
        //    the same temp slot was reused in another block.
        // 2. For `Move(dst, src)` with `dst >= num_locals`, record whether
        //    `src` is proven initialized in the same basic block so removing
        //    the `Move` cannot suppress an `UnboundLocalError`.
        let mut pending_target = false;
        for (idx, insn) in insns.iter().enumerate() {
            if idx == 0 || is_jump_target[idx] {
                pending_target = true;
            }
            if !keep[idx] {
                continue;
            }
            if pending_target {
                defined_temps.clear();
                for r in init_list.drain(..) {
                    init_regs[r as usize] = false;
                }
                pending_target = false;
            }
            if let Insn::Move(dst, src) = insn
                && *dst >= num_locals
            {
                move_src_initialized[idx] = init_regs[*src as usize];
            }
            for_each_read(insn, descs, |r| {
                if r >= num_locals {
                    let slot = (r - num_locals) as usize;
                    read_anywhere.insert(slot);
                    if !defined_temps.contains(slot) {
                        escaping_temps.insert(slot);
                    }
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
                // `MatchClassPositional` writes its extracted slots
                // conditionally on match failure; treat only unconditional
                // writes as killing or initializing.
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

        // The dead-store decision for a store at index `i` to register `r`
        // mirrors `reg_is_read_before_next_write(&insns[i + 1..], r)`, which
        // returns at the first instruction `j > i` matching, in priority order:
        // (1) reads r → true, (2) terminator → false, (3) control-flow → true,
        // (4) kills r → false; with a read taking priority over a
        // kill/control-flow at the same instruction.
        next_read.fill(n);
        next_kill.fill(n);
        // Nearest control-flow/terminator strictly after the current scan
        // position, updated as we walk backwards; `cf_pos == n` means none.
        let mut cf_pos = n;
        let mut cf_is_cf = false;
        // Nearest jump/handler target strictly after the current scan position.
        let mut next_target = n;
        let mut removed_this_round = false;

        for i in (0..n).rev() {
            if !keep[i] {
                // If a removed instruction was a jump target, compaction
                // redirects that edge to the next surviving instruction `> i`,
                // so `i` still acts as a block boundary for indices `< i`.
                if i == 0 || is_jump_target[i] {
                    next_target = i;
                }
                continue;
            }
            // At index `i`, `next_read`/`next_kill`/`cf_*`/`next_target`
            // describe surviving positions `> i`.
            let dst = match &insns[i] {
                Insn::LoadConst(r, _) | Insn::LoadNone(r) if *r >= num_locals => Some(*r),
                // VM `Insn::Move` reads `src` via `vm_read`, which raises
                // `UnboundLocalError` if the slot is unset.  Enforce
                // `move_src_initialized[i]` uniformly across all deletion
                // branches so removing a dead `Move` can never elide
                // `UnboundLocalError`.
                Insn::Move(r, _) if *r >= num_locals && move_src_initialized[i] => Some(*r),
                _ => None,
            };
            if let Some(r) = dst {
                let temp_slot = (r - num_locals) as usize;
                // Fast path: register read nowhere in the function ⇒ provably dead.
                if !read_anywhere.contains(temp_slot) {
                    keep[i] = false;
                } else if !escaping_temps.contains(temp_slot)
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

            if keep[i] {
                // Fold surviving instruction `i` into the running state for the
                // next (lower) index. Reads first so a same-instruction
                // read+kill records the read position (matching the original
                // scan's read-before-write priority).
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
            } else {
                removed_this_round = true;
                any_removed = true;
            }
            if i == 0 || is_jump_target[i] {
                next_target = i;
            }
        }

        if !removed_this_round {
            break;
        }
    }

    if !any_removed {
        return insns;
    }
    let out = compact_with_locs(insns, locs, &keep);
    ctx.invalidate_cfg();
    out
}
