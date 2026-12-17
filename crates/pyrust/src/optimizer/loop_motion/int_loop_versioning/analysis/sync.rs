// ─── Deferred module-global sync soundness and stub source tracing ──────────

use crate::bytecode::{Insn, Reg};

use super::super::types::{int_loop_target, int_loop_writes_reg};
use super::detect::DetectedLoop;

fn function_deletes_bindings(insns: &[Insn]) -> bool {
    insns.iter().any(|insn| {
        matches!(
            insn,
            Insn::DeleteModuleGlobal(_)
                | Insn::DeleteName(_)
                | Insn::DeleteCell(..)
                | Insn::DeleteLocal(..)
        )
    })
}

fn syncs_pre_bound(insns: &[Insn], head: usize, syncs: &[(Reg, u16)]) -> bool {
    syncs.iter().all(|&(r, name_idx)| {
        insns[..head].iter().any(
            |insn| matches!(insn, Insn::SyncModuleGlobal(r2, n2) if *r2 == r && *n2 == name_idx),
        )
    })
}

fn write_reaches_its_sync(insns: &[Insn], back: usize, r: Reg, k: usize) -> bool {
    for (s, insn) in insns.iter().enumerate().take(back + 1).skip(k + 1) {
        if matches!(insn, Insn::SyncModuleGlobal(r2, _) if *r2 == r) {
            return true;
        }
        if int_loop_writes_reg(insn, r) || int_loop_target(s, insn).is_some() {
            return false;
        }
    }
    false
}

fn sync_sources_republish_exactly(
    insns: &[Insn],
    hdr: usize,
    back: usize,
    syncs: &[(Reg, u16)],
) -> bool {
    syncs.iter().all(|&(r, name_idx)| {
        (hdr..=back).all(
            |s| !matches!(insns[s], Insn::SyncModuleGlobal(r2, n2) if r2 == r && n2 != name_idx),
        ) && (hdr..=back).all(|k| {
            !int_loop_writes_reg(&insns[k], r) || write_reaches_its_sync(insns, back, r, k)
        })
    })
}

/// Validate sync-deferral soundness for a loop region and resolve the register
/// each exit stub publishes every deferred `SyncModuleGlobal` from.
pub(super) fn resolve_deferred_syncs(
    insns: &[Insn],
    detected: &DetectedLoop,
    walk_start: usize,
    num_locals: u32,
    has_interior_control_flow: bool,
    syncs: &[(Reg, u16)],
) -> Option<Vec<(Reg, u16)>> {
    // Sync-deferral soundness checks: preserve insertion order and ensure
    // every deferred sync source still holds its published value at exit.
    if !syncs.is_empty()
        && (!sync_sources_republish_exactly(insns, detected.hdr, detected.back, syncs)
            || (has_interior_control_flow
                && (function_deletes_bindings(insns)
                    || !syncs_pre_bound(insns, detected.head, syncs))))
    {
        return None;
    }
    let stale_on_entry: Vec<Reg> = detected
        .pair_base
        .map_or_else(Vec::new, |base| vec![base, base + 1]);
    stub_sync_sources(
        insns,
        walk_start,
        detected.back,
        num_locals,
        syncs,
        &stale_on_entry,
    )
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
