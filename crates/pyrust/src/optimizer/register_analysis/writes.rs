// ─── Instruction register-write visitors ──────────────────────────────────────

use std::collections::HashSet;

use crate::bytecode::{Insn, InsnDesc};

/// Visit every register *written* (defined) by `insn` without allocating.
#[inline]
pub(in crate::optimizer) fn for_each_write(insn: &Insn, descs: &[InsnDesc], f: impl FnMut(u32)) {
    crate::bytecode::insn_meta::for_each_write(insn, descs, f);
}

/// Returns `true` if `insn` writes register `r`.
#[inline]
pub(in crate::optimizer) fn insn_writes_reg(insn: &Insn, descs: &[InsnDesc], r: u32) -> bool {
    crate::bytecode::insn_meta::insn_writes_reg(insn, descs, r)
}

/// Collect all registers *written* (defined) by `insn` into `written`.
pub(in crate::optimizer) fn collect_writes(
    insn: &Insn,
    descs: &[InsnDesc],
    written: &mut HashSet<u32>,
) {
    for_each_write(insn, descs, |r| {
        written.insert(r);
    });
}
