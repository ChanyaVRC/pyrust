// ─── Instruction register-write visitors ──────────────────────────────────────

/// Visit every register *written* (defined) by `insn` without allocating.
#[inline]
fn for_each_write(insn: &Insn, descs: &[InsnDesc], f: impl FnMut(u32)) {
    crate::bytecode::insn_meta::for_each_write(insn, descs, f);
}

/// Returns `true` if `insn` writes register `r`.
#[inline]
fn insn_writes_reg(insn: &Insn, descs: &[InsnDesc], r: u32) -> bool {
    crate::bytecode::insn_meta::insn_writes_reg(insn, descs, r)
}

/// Collect all registers *written* (defined) by `insn` into `written`.
fn collect_writes(insn: &Insn, descs: &[InsnDesc], written: &mut HashSet<u32>) {
    for_each_write(insn, descs, |r| {
        written.insert(r);
    });
}
