// ─── Instruction register-read visitors ───────────────────────────────────────

/// Apply a register substitution `s` to the register(s) backing a `KwCallName`.
#[inline]
fn kwcall_name_subst(
    name: crate::bytecode::KwCallName,
    s: impl FnMut(u32) -> u32,
) -> crate::bytecode::KwCallName {
    crate::bytecode::insn_meta::kwcall_name_subst(name, s)
}

/// Returns `true` if `insn` reads the value of register `r`.
#[inline]
fn insn_reads_reg(insn: &Insn, descs: &[InsnDesc], r: u32) -> bool {
    crate::bytecode::insn_meta::insn_reads_reg(insn, descs, r)
}

/// Visit every register read by `insn` without allocating.  O(1) per
/// instruction (amortised O(ranges) for range-based instructions).
#[inline]
fn for_each_read(insn: &Insn, descs: &[InsnDesc], f: impl FnMut(u32)) {
    crate::bytecode::insn_meta::for_each_read(insn, descs, f);
}

/// Collect every register read by `insn` into `reads`.  O(1) per instruction
/// (amortised O(ranges) for range-based instructions).  Use this instead of
/// calling `insn_reads_reg` in a loop to avoid the O(n × k) inner loop.
fn collect_reads(insn: &Insn, descs: &[InsnDesc], reads: &mut HashSet<u32>) {
    for_each_read(insn, descs, |r| {
        reads.insert(r);
    });
}
