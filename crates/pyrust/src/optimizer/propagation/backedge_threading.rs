// ─── Loop exit / back-edge threading (`while True` + `break`) ──────────────────

use std::collections::HashMap;

use crate::bytecode::Insn;
use crate::optimizer::control_flow::{
    BytecodeCtx, SourceLocs, compact_with_locs, insn_jump_off, rewrite_offsets_with,
};
use crate::optimizer::loop_motion::{INT_LOOP_LEN_HEADER_TRIPLE, replace_jump_offset};

/// A comparison-fused conditional jump (the only family whose source line is
/// recovered through the binop-derived origin map, so retargeting or
/// duplicating one keeps its traceback attribution exact).
fn is_cmp_cond_jump(insn: &Insn) -> bool {
    matches!(
        insn,
        Insn::CmpJumpIfFalse(..)
            | Insn::CmpJumpIfTrue(..)
            | Insn::CmpJumpIfFalseConst(..)
            | Insn::CmpJumpIfTrueConst(..)
    )
}

/// The same comparison with the opposite branch sense and a new offset.
fn invert_cmp_cond_jump(insn: &Insn, off: i32) -> Insn {
    match *insn {
        Insn::CmpJumpIfFalse(a, op, b, _) => Insn::CmpJumpIfTrue(a, op, b, off),
        Insn::CmpJumpIfTrue(a, op, b, _) => Insn::CmpJumpIfFalse(a, op, b, off),
        Insn::CmpJumpIfFalseConst(a, op, c, _) => Insn::CmpJumpIfTrueConst(a, op, c, off),
        Insn::CmpJumpIfTrueConst(a, op, c, _) => Insn::CmpJumpIfFalseConst(a, op, c, off),
        _ => unreachable!("only comparison-fused conditional jumps are inverted"),
    }
}

/// A one-instruction block that never falls through: the loop's `break`
/// target after `pass_exit_inline` (a `return`) or an unconditional forward
/// jump to the shared post-loop code.
fn is_single_exit_insn(insn: &Insn) -> bool {
    matches!(insn, Insn::Return(_) | Insn::ReturnNone) || matches!(insn, Insn::Jump(k) if *k >= 1)
}

/// Thread `while True:` loops whose `break` test sits at the top or the bottom
/// of the body so they close with a single conditional back-edge — the shape
/// `pass_loop_inversion` produces for `while cond:` and that
/// `pass_int_loop_version` understands.
///
/// ## Bottom break (`while True: body; if c: break`)
///
/// ```text
/// [L]   body…
/// [i]   CmpJumpIf*(c, +1)      ; skip the exit while not breaking
/// [i+1] X                      ; single exit insn (return / forward jump)
/// [i+2] Jump(→ L)
/// ```
/// becomes
/// ```text
/// [L]   body…
/// [i]   CmpJumpIf*(c, → L)     ; loop straight back, no extra dispatch
/// [i+1] X
/// ```
///
/// More generally any forward comparison jump whose destination is a backward
/// `Jump` to an earlier loop head is retargeted at that head, and the `Jump`
/// is dropped once nothing reaches it (e.g. `if c: <multi-insn exit block>`
/// at the end of the body).
///
/// When the exit is laid out after the loop instead (the MIR loop-aware
/// layout, #3723), the test skips over the back-edge:
///
/// ```text
/// [i]   CmpJumpIf*(c, +1)      ; leave the loop when breaking
/// [i+1] Jump(→ L)
/// [i+2] X
/// ```
/// becomes `[i] CmpJumpIf*'(c, → L); [i+1] X` — the opposite sense loops
/// back directly — provided nothing else jumps to the dropped `Jump`.  When
/// another exit block sits between the back-edge and the test's target
/// (`if a: …; break` earlier in the body), the `Jump` is kept and retargeted
/// at that forward exit instead, so the loop still closes in one dispatch.
///
/// ## Top break (`while True: if c: break; body`)
///
/// ```text
/// [h]   CmpJumpIf*(c, +1)      ; header test
/// [h+1] X
/// [h+2] body…
/// [b]   Jump(→ h)
/// ```
/// becomes the inverted-loop shape (the exit block moves behind the loop)
/// ```text
/// [h]   CmpJumpIf*'(c, → X)    ; opposite sense, exits when `c` holds
/// [h+1] body…
/// [b-1] CmpJumpIf*(c, → h+1)   ; the same test as the back-edge
/// [b]   X
/// ```
///
/// ## Why this is sound
///
/// A jump to the old `Jump` or to the old header re-runs exactly the one
/// comparison that now sits at the back-edge, so the number and order of
/// evaluated tests is unchanged.  Both rewrites require every involved
/// instruction to carry the same active exception-handler stack, so no edge
/// crosses a `try`/`with` region boundary, and only comparison-fused jumps
/// are touched so source-line attribution of a raising comparison is
/// recovered by the binop-origin map.
pub(in crate::optimizer) fn pass_thread_loop_exit_backedges(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    if insns.len() < 4 || !ctx.has_uncond_back_edge(&insns) {
        return insns;
    }
    let insns = rotate_top_break_loops(insns, locs, ctx);
    thread_bottom_break_backedges(insns, locs, ctx)
}

/// Whether the loop opening at `l` has a header-style test among its first
/// instructions that exits past the back-edge at `back` (a `while cond:` /
/// `for` / `while … len(seq)` header).  Those loops are closed by
/// `pass_loop_inversion` / the `ForIter` and `len`-header int-loop shapes,
/// which need their unconditional back-edge `Jump` intact.  Only instructions
/// before `test` (the conditional being threaded) can be that header.
fn loop_opens_with_exit_header(insns: &[Insn], l: usize, test: usize, back: usize) -> bool {
    (l..insns
        .len()
        .min(l + INT_LOOP_LEN_HEADER_TRIPLE + 1)
        .min(test))
        .any(|j| {
            insn_jump_off(&insns[j])
                .is_some_and(|off| off > 0 && (j as i64 + 1 + i64::from(off)) as usize > back)
        })
}

/// Whether the loop at `l` opens with exactly one of the header shapes that
/// `pass_loop_inversion` and the int-loop versioning shapes close themselves
/// (a test or `ForIter` at `l`, or a test right after a `len(seq)` call
/// triple) and that exits past the back-edge at `back`.  Unlike
/// [`loop_opens_with_exit_header`] this does not mistake an early `break`
/// test a few instructions into the body for such a header.
fn loop_has_exit_header(insns: &[Insn], l: usize, back: usize) -> bool {
    let exits_past = |j: usize| {
        insns
            .get(j)
            .and_then(insn_jump_off)
            .is_some_and(|off| off > 0 && j as i64 + 1 + i64::from(off) > back as i64)
    };
    exits_past(l)
        || (matches!(insns[l], Insn::LoadGlobal(..)) && exits_past(l + INT_LOOP_LEN_HEADER_TRIPLE))
}

fn thread_bottom_break_backedges(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    let n = insns.len();
    if n < 4 || !ctx.has_uncond_back_edge(&insns) {
        return insns;
    }
    let Some(stacks) = ctx.handler_stacks(&insns) else {
        return insns;
    };
    let incoming_counts = |insns: &[Insn]| {
        let mut incoming = vec![0u32; n + 1];
        for (i, insn) in insns.iter().enumerate() {
            if let Some(off) = insn_jump_off(insn) {
                let target = i as i64 + 1 + i64::from(off);
                if (0..=n as i64).contains(&target) {
                    incoming[target as usize] += 1;
                }
            }
        }
        incoming
    };

    let mut out = insns.clone();
    let mut retargeted: Vec<usize> = Vec::new();
    for i in 0..n - 1 {
        // A forward comparison jump whose destination is an unconditional
        // backward `Jump` to a strictly earlier loop head.
        let Some(off) = insn_jump_off(&insns[i]).filter(|off| *off > 0) else {
            continue;
        };
        let t = i + 1 + off as usize;
        if !is_cmp_cond_jump(&insns[i]) || t >= n {
            continue;
        }
        let Insn::Jump(kb) = insns[t] else {
            continue;
        };
        let target = t as i64 + 1 + i64::from(kb);
        if kb >= 0 || target < 0 || target as usize >= i {
            continue;
        }
        let l = target as usize;
        // Every edge shares one handler stack, so retargeting never crosses a
        // `try`/`with` region boundary.
        if stacks[i].is_none()
            || stacks[i] != stacks[t]
            || stacks[i] != stacks[l]
            || loop_opens_with_exit_header(&insns, l, i, t)
        {
            continue;
        }
        out[i] = replace_jump_offset(insns[i].clone(), (l as i64 - i as i64 - 1) as i32);
        if !retargeted.contains(&t) {
            retargeted.push(t);
        }
    }
    // Drop each `Jump` that nothing reaches any more: no remaining branch
    // targets it and the instruction before it never falls through.
    let incoming = incoming_counts(&out);
    let mut keep = vec![true; n];
    for &t in &retargeted {
        let prev_falls_through = t > 0
            && !matches!(
                insns[t - 1],
                Insn::Return(_) | Insn::ReturnNone | Insn::Jump(_)
            );
        if incoming[t] == 0 && !prev_falls_through && t > 0 {
            keep[t] = false;
        }
    }
    // A comparison that jumps forward over the back-edge `Jump` it would
    // otherwise fall into loops back itself with the opposite sense, and the
    // `Jump` takes over its forward exit (or goes, when the exit is next).
    let mut inverted = false;
    for i in 0..n.saturating_sub(2) {
        let Some(off) = insn_jump_off(&out[i]).filter(|off| *off >= 1) else {
            continue;
        };
        let Insn::Jump(kb) = out[i + 1] else {
            continue;
        };
        let exit = i + 1 + off as usize;
        let target = i as i64 + 2 + i64::from(kb);
        if !is_cmp_cond_jump(&out[i]) || exit >= n || kb >= 0 || target < 0 || target as usize >= i
        {
            continue;
        }
        let l = target as usize;
        if incoming[i + 1] != 0
            || stacks[i].is_none()
            || stacks[i] != stacks[i + 1]
            || stacks[i] != stacks[l]
            || loop_has_exit_header(&insns, l, i + 1)
        {
            continue;
        }
        out[i] = invert_cmp_cond_jump(&out[i], (l as i64 - i as i64 - 1) as i32);
        if exit == i + 2 {
            keep[i + 1] = false;
        } else {
            out[i + 1] = Insn::Jump((exit - i - 2) as i32);
            locs.clear_col(i + 1);
        }
        inverted = true;
    }
    if retargeted.is_empty() && !inverted {
        return insns;
    }
    let compacted = compact_with_locs(out, locs, &keep);
    ctx.invalidate_cfg();
    compacted
}

/// Locate the first `while True: if c: break; body` loop that can be rotated:
/// returns `(h, b)` — the header test index and the index of its last
/// back-edge `Jump`.
fn find_top_break_rotation(
    insns: &[Insn],
    stacks: &[Option<Vec<usize>>],
) -> Option<(usize, usize)> {
    let mut last_back_to: HashMap<usize, usize> = HashMap::new();
    for (b, insn) in insns.iter().enumerate() {
        if let Insn::Jump(k) = insn
            && *k < 0
        {
            let t = b as i64 + 1 + i64::from(*k);
            if t >= 0 {
                last_back_to.insert(t as usize, b);
            }
        }
    }
    (0..insns.len().saturating_sub(1)).find_map(|h| {
        if !is_cmp_cond_jump(&insns[h])
            || insn_jump_off(&insns[h]) != Some(1)
            || !is_single_exit_insn(&insns[h + 1])
        {
            return None;
        }
        let b = *last_back_to.get(&h)?;
        // At least one real body instruction between the exit block and the
        // back-edge, and one consistent handler stack across the whole loop.
        (b >= h + 3 && stacks[h].is_some() && stacks[h] == stacks[b] && stacks[h] == stacks[h + 1])
            .then_some((h, b))
    })
}

/// Apply the top-break rotation described on [`pass_thread_loop_exit_backedges`].
/// The exit insn at `h + 1` moves behind the back-edge; every other jump is
/// retargeted through the resulting permutation.
fn rotate_top_break_loop(insns: Vec<Insn>, locs: &mut SourceLocs, h: usize, b: usize) -> Vec<Insn> {
    let n = insns.len();
    let mut new_of_old: Vec<usize> = (0..=n).collect();
    new_of_old[h + 1] = b;
    for old in h + 2..=b {
        new_of_old[old] = old - 1;
    }
    let mut new_locs = locs.scatter_permuted(&new_of_old[..n]);
    // The back-edge at `new = b - 1` re-runs the header comparison `insns[h]`
    // and therefore inherits `h`'s exact source line and PEP 657 caret span.
    new_locs.copy_slot(new_of_old[b], new_of_old[h]);
    *locs = new_locs;

    let mut out = vec![Insn::ReturnNone; n];
    for (old, insn) in insns.iter().enumerate() {
        let new = new_of_old[old];
        out[new] = if old == h {
            // Exit to the relocated block when the test holds.
            invert_cmp_cond_jump(insn, (b - h - 1) as i32)
        } else if old == b {
            // The back-edge re-runs the header's test, looping to the body.
            replace_jump_offset(insns[h].clone(), (h as i64 + 1 - new as i64 - 1) as i32)
        } else {
            rewrite_offsets_with(insn.clone(), old, &new_of_old, &new_of_old)
        };
    }
    out
}

fn rotate_top_break_loops(
    mut insns: Vec<Insn>,
    locs: &mut SourceLocs,
    ctx: &mut BytecodeCtx,
) -> Vec<Insn> {
    // Each rotation consumes one `C(+1); X` header, so this terminates; the
    // bound only guards against a logic error ever looping forever.
    for _ in 0..insns.len() {
        if !ctx.has_uncond_back_edge(&insns) {
            break;
        }
        let rotation = {
            let Some(stacks) = ctx.handler_stacks(&insns) else {
                break;
            };
            find_top_break_rotation(&insns, stacks)
        };
        let Some((h, b)) = rotation else {
            break;
        };
        insns = rotate_top_break_loop(insns, locs, h, b);
        ctx.invalidate_cfg();
    }
    insns
}
