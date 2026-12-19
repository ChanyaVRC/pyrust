// ─── Lockstep source-location metadata & compaction ────────────────────────────

use crate::bytecode::Insn;

use super::insn_jump_off;

pub(crate) const EMPTY_CARET_SPAN: crate::ast::CaretSpan = (0, 0, 0, 0);

/// Parallel per-instruction source-location metadata (`linenos` and PEP 657
/// `cols`) maintained in lockstep with an instruction stream across bytecode
/// optimizer passes.
///
/// Invariant: each vector is either empty (zero heap allocation when that
/// metadata kind is absent) or has length equal to `insns.len()`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SourceLocs {
    pub(crate) linenos: Vec<u32>,
    pub(crate) cols: Vec<crate::ast::CaretSpan>,
}

impl SourceLocs {
    #[cfg(test)]
    #[inline]
    pub(crate) fn empty() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn from_tables(
        len: usize,
        lineno_table: &crate::bytecode::LinenoTable,
        col_table: &crate::bytecode::ColTable,
    ) -> Self {
        let linenos = if lineno_table.runs().is_empty() {
            Vec::new()
        } else {
            lineno_table.to_dense(len)
        };
        let cols = if matches!(col_table, crate::bytecode::ColTable::Empty) {
            Vec::new()
        } else {
            col_table.to_dense(len)
        };
        Self { linenos, cols }
    }

    #[inline]
    pub(crate) fn debug_assert_aligned(&self, insn_len: usize) {
        debug_assert!(
            self.linenos.is_empty() || self.linenos.len() == insn_len,
            "SourceLocs::linenos len {} != insns len {}",
            self.linenos.len(),
            insn_len
        );
        debug_assert!(
            self.cols.is_empty() || self.cols.len() == insn_len,
            "SourceLocs::cols len {} != insns len {}",
            self.cols.len(),
            insn_len
        );
    }

    #[inline]
    pub(crate) fn line_at(&self, pc: usize) -> u32 {
        self.linenos.get(pc).copied().unwrap_or(0)
    }

    #[inline]
    pub(crate) fn col_at(&self, pc: usize) -> crate::ast::CaretSpan {
        self.cols.get(pc).copied().unwrap_or(EMPTY_CARET_SPAN)
    }

    #[inline]
    pub(crate) fn set_line(&mut self, pc: usize, line: u32) {
        if let Some(slot) = self.linenos.get_mut(pc) {
            *slot = line;
        }
    }

    #[inline]
    pub(crate) fn set_col(&mut self, pc: usize, col: crate::ast::CaretSpan) {
        if let Some(slot) = self.cols.get_mut(pc) {
            *slot = col;
        }
    }

    #[inline]
    pub(crate) fn clear_col(&mut self, pc: usize) {
        self.set_col(pc, EMPTY_CARET_SPAN);
    }

    #[inline]
    pub(crate) fn copy_slot(&mut self, dst: usize, src: usize) {
        if !self.linenos.is_empty() {
            self.linenos[dst] = self.linenos[src];
        }
        if !self.cols.is_empty() {
            self.cols[dst] = self.cols[src];
        }
    }

    /// Compact `linenos` and `cols` in place using `keep` (zero new heap
    /// allocation).
    pub(crate) fn compact_in_place(&mut self, keep: &[bool]) {
        if !self.linenos.is_empty() {
            debug_assert_eq!(self.linenos.len(), keep.len());
            let mut w = 0usize;
            for r in 0..keep.len() {
                if keep[r] {
                    self.linenos[w] = self.linenos[r];
                    w += 1;
                }
            }
            self.linenos.truncate(w);
        }
        if !self.cols.is_empty() {
            debug_assert_eq!(self.cols.len(), keep.len());
            let mut w = 0usize;
            for r in 0..keep.len() {
                if keep[r] {
                    self.cols[w] = self.cols[r];
                    w += 1;
                }
            }
            self.cols.truncate(w);
        }
    }

    /// Scatter `self` into a newly permuted `SourceLocs` of the same length
    /// where `placement[old_i] = new_i`.
    pub(crate) fn scatter_permuted(&self, placement: &[usize]) -> Self {
        let n = placement.len();
        let linenos = if self.linenos.is_empty() {
            Vec::new()
        } else {
            let mut out = vec![0u32; n];
            for (old_i, &new_i) in placement.iter().enumerate() {
                out[new_i] = self.linenos[old_i];
            }
            out
        };
        let cols = if self.cols.is_empty() {
            Vec::new()
        } else {
            let mut out = vec![EMPTY_CARET_SPAN; n];
            for (old_i, &new_i) in placement.iter().enumerate() {
                out[new_i] = self.cols[old_i];
            }
            out
        };
        Self { linenos, cols }
    }
}

/// Builder for reconstructing [`SourceLocs`] in lockstep with a newly built
/// instruction vector while preserving empty-table zero-allocation behavior.
pub(crate) struct SourceLocsBuilder {
    linenos: Option<Vec<u32>>,
    cols: Option<Vec<crate::ast::CaretSpan>>,
}

impl SourceLocsBuilder {
    #[inline]
    pub(crate) fn like(template: &SourceLocs, cap: usize) -> Self {
        Self {
            linenos: (!template.linenos.is_empty()).then(|| Vec::with_capacity(cap)),
            cols: (!template.cols.is_empty()).then(|| Vec::with_capacity(cap)),
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, line: u32, col: crate::ast::CaretSpan) {
        if let Some(v) = &mut self.linenos {
            v.push(line);
        }
        if let Some(v) = &mut self.cols {
            v.push(col);
        }
    }

    #[inline]
    pub(crate) fn push_from(&mut self, src: &SourceLocs, old_pc: usize) {
        if let Some(v) = &mut self.linenos {
            v.push(src.linenos[old_pc]);
        }
        if let Some(v) = &mut self.cols {
            v.push(src.cols[old_pc]);
        }
    }

    #[inline]
    pub(crate) fn push_line_only(&mut self, src: &SourceLocs, old_pc: usize) {
        if let Some(v) = &mut self.linenos {
            v.push(src.linenos[old_pc]);
        }
        if let Some(v) = &mut self.cols {
            v.push(EMPTY_CARET_SPAN);
        }
    }

    #[inline]
    pub(crate) fn finish(self) -> SourceLocs {
        SourceLocs {
            linenos: self.linenos.unwrap_or_default(),
            cols: self.cols.unwrap_or_default(),
        }
    }
}

/// Instruction stream paired with parallel [`SourceLocs`], maintained in
/// lockstep across every bytecode optimizer pass.
pub(crate) struct BytecodeStream {
    pub(crate) insns: Vec<Insn>,
    pub(crate) locs: SourceLocs,
}

impl BytecodeStream {
    #[cfg(test)]
    pub(crate) fn from_fn_code(
        insns: Vec<Insn>,
        lineno_table: &crate::bytecode::LinenoTable,
        col_table: &crate::bytecode::ColTable,
    ) -> Self {
        let locs = SourceLocs::from_tables(insns.len(), lineno_table, col_table);
        Self { insns, locs }
    }

    #[inline]
    pub(crate) fn debug_assert_aligned(&self) {
        self.locs.debug_assert_aligned(self.insns.len());
    }
}

// ─── Compaction helper ─────────────────────────────────────────────────────────

/// Remove instructions where `keep[i]` is `false` and rewrite all jump offsets.
///
/// Removed instructions are treated as transparent: any jump whose target is a
/// removed instruction is redirected to the first kept instruction that follows it.
/// This is correct for no-op removals where "jumping to the no-op" is equivalent
/// to "jumping to whatever comes after it".
#[cfg(test)]
pub(crate) fn compact(insns: Vec<Insn>, keep: &[bool]) -> Vec<Insn> {
    compact_with_locs(insns, &mut SourceLocs::empty(), keep)
}

/// Remove instructions where `keep[i]` is `false`, rewrite all jump offsets,
/// and compact parallel [`SourceLocs`] in lockstep.
///
/// Preserves the O(1)-allocation early return when every entry in `keep` is `true`.
pub(crate) fn compact_with_locs(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    keep: &[bool],
) -> Vec<Insn> {
    let n = insns.len();
    debug_assert_eq!(n, keep.len());
    locs.debug_assert_aligned(n);
    if keep.iter().all(|&k| k) {
        return insns;
    }

    // to_new[i] = new index of the first kept instruction at or after old index i.
    // to_new[n] = total kept count (past-the-end sentinel for jumps to code.insns.len()).
    let mut to_new = vec![0usize; n + 1];
    let mut cnt = 0usize;
    for i in 0..n {
        to_new[i] = cnt;
        if keep[i] {
            cnt += 1;
        }
    }
    to_new[n] = cnt;

    locs.compact_in_place(keep);

    insns
        .into_iter()
        .enumerate()
        .filter(|(i, _)| keep[*i])
        .map(|(old_i, insn)| rewrite_offsets(insn, old_i, &to_new))
        .collect()
}

/// Remove instructions where `keep[i]` is `false`, rewrite all jump offsets,
/// compact parallel [`SourceLocs`] in lockstep, and remap `exc_table` entries
/// and handler targets in a single `to_new` pass.
///
/// Preserves the O(1)-allocation early return when every entry in `keep` is
/// `true`.
pub(crate) fn compact_with_locs_and_exc_table(
    insns: Vec<Insn>,
    locs: &mut SourceLocs,
    exc_table: &mut Vec<u32>,
    keep: &[bool],
) -> Vec<Insn> {
    let n = insns.len();
    debug_assert_eq!(n, keep.len());
    locs.debug_assert_aligned(n);
    debug_assert!(exc_table.is_empty() || exc_table.len() == n);
    if keep.iter().all(|&k| k) {
        return insns;
    }

    let mut to_new = vec![0usize; n + 1];
    let mut cnt = 0usize;
    for i in 0..n {
        to_new[i] = cnt;
        if keep[i] {
            cnt += 1;
        }
    }
    to_new[n] = cnt;

    if !exc_table.is_empty() {
        let mut new_exc = Vec::with_capacity(cnt);
        for (idx, &handler) in exc_table.iter().enumerate() {
            if keep[idx] {
                let remapped = if handler == crate::bytecode::EXC_NO_HANDLER {
                    handler
                } else {
                    to_new[handler as usize] as u32
                };
                new_exc.push(remapped);
            }
        }
        *exc_table = new_exc;
    }

    locs.compact_in_place(keep);

    insns
        .into_iter()
        .enumerate()
        .filter(|(i, _)| keep[*i])
        .map(|(old_i, insn)| rewrite_offsets(insn, old_i, &to_new))
        .collect()
}

/// Rewrite all jump offsets in `insn` using the old→new index table.
/// `old_i` is the pre-compaction index of `insn` (which is guaranteed to be kept).
pub(crate) fn rewrite_offsets(insn: Insn, old_i: usize, to_new: &[usize]) -> Insn {
    rewrite_offsets_with(insn, old_i, to_new, to_new)
}

/// Like [`rewrite_offsets`] but with a separate map for jump targets.  LICM
/// uses this to redirect jumps that targeted a hoisted instruction so they
/// land at the new body start rather than at the hoisted instruction's
/// pre-header position.  See issue #323.
pub(crate) fn rewrite_offsets_with(
    mut insn: Insn,
    old_i: usize,
    placement_map: &[usize],
    jump_target_map: &[usize],
) -> Insn {
    if let Some(k) = insn_jump_off(&insn) {
        let old_target = (old_i as i64 + 1 + k as i64) as usize;
        let new_src = placement_map[old_i];
        let new_target = jump_target_map[old_target];
        let new_off = (new_target as i64 - new_src as i64 - 1) as i32;
        crate::bytecode::insn_meta::set_jump_offset(&mut insn, new_off);
    }
    insn
}
