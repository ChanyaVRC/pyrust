// ─── Register liveness helpers ────────────────────────────────────────────────

use super::reads::insn_reads_reg;
use super::writes::for_each_write;
#[cfg(test)]
use super::writes::insn_writes_reg;
use crate::bytecode::{Insn, InsnDesc};
use crate::optimizer::control_flow::insn_jump_off;
#[cfg(test)]
use crate::optimizer::effects::is_control_flow;
use crate::optimizer::effects::{insn_may_raise, is_terminator};

/// Returns `true` if `insn` is a backward branch (offset `< 0`), i.e. a loop
/// back-edge.
#[inline]
pub(in crate::optimizer) fn insn_is_back_edge(insn: &Insn) -> bool {
    crate::bytecode::insn_meta::insn_effects(insn)
        .contains(crate::bytecode::insn_meta::InsnEffects::BACK_EDGE)
}

#[cfg(test)]
pub(in crate::optimizer) fn slice_has_back_edge(insns: &[Insn]) -> bool {
    insns.iter().any(insn_is_back_edge)
}

/// Returns `true` when the value held in register `r` is provably dead starting
/// at `insns[start]` — the first instruction at or after `start` that touches
/// `r` *writes* it without first reading it.  Lets `pass_binop_const_fusion`
/// fuse the "reused scratch register" shape inside loop bodies, which the coarse
/// global `last_read[r]` and `back_edge_after` guards otherwise veto.
///
/// Conservatively returns `false` (treat as live) at the first control-flow
/// instruction: a jump-over could reach a later read of the stale value, so we
/// only reason within a straight-line run.  Scans a tiny fixed window — a
/// scratch temp is always overwritten within a couple of instructions, and an
/// unbounded scan would reintroduce the O(n²) blowup this pass avoids (#2002).
#[cfg(test)]
pub(in crate::optimizer) fn scratch_dead_after(
    insns: &[Insn],
    descs: &[InsnDesc],
    start: usize,
    r: u32,
) -> bool {
    const WINDOW: usize = 6;
    let end = (start + WINDOW).min(insns.len());
    for insn in &insns[start..end] {
        // Any branch / suspend / exception barrier / return ends the
        // straight-line region.
        if is_control_flow(insn) {
            return false;
        }
        if insn_reads_reg(insn, descs, r) {
            return false; // read before any overwrite → value is live
        }
        if !matches!(
            insn,
            Insn::MatchClassPositional(_) | Insn::CallInlineBinOp(..)
        ) {
            let mut overwrote = false;
            for_each_write(insn, descs, |w| {
                if w == r {
                    overwrote = true;
                }
            });
            if overwrote {
                return true; // overwritten before any read → old value is dead
            }
        }
    }
    // Hit the true end of the stream without a read → dead; otherwise (window
    // edge reached mid-stream) be conservative.
    end == insns.len()
}

/// True if register `reg` may be read before being unconditionally overwritten
/// along any CFG (or active exception-handler) path starting at `start_pc`.
///
/// - `keep`: optional mask of instructions remaining in the stream; positions
///   with `keep[pc] == false` are treated as transparent fall-throughs so an
///   already-deleted write cannot falsely mask a later read on a back-edge.
/// - `handler_stacks`: `Some(stacks)` from `analyze_active_handler_stacks` when
///   exception regions are consistent (pass `Some(&[])` when the stream has no
///   `SetupExcept`), or `None` to conservatively treat any raising instruction
///   as potentially reaching a read of `reg`.
pub(in crate::optimizer) fn temp_reg_live_from_cfg(
    insns: &[Insn],
    descs: &[InsnDesc],
    keep: Option<&[bool]>,
    handler_stacks: Option<&[Option<Vec<usize>>]>,
    start_pc: usize,
    reg: u32,
) -> bool {
    let n = insns.len();
    if start_pc >= n {
        return false;
    }
    let mut visited = InlineBoolBuf::new(n, false);
    let vis = visited.as_mut_slice();
    let mut work = Vec::new();
    vis[start_pc] = true;
    work.push(start_pc);

    while let Some(pc) = work.pop() {
        if keep.is_some_and(|k| !k[pc]) {
            if pc + 1 < n && !vis[pc + 1] {
                vis[pc + 1] = true;
                work.push(pc + 1);
            }
            continue;
        }
        let insn = &insns[pc];
        if insn_reads_reg(insn, descs, reg) {
            return true;
        }
        if insn_may_raise(insn) {
            match handler_stacks {
                None => return true,
                Some(stacks) => {
                    if let Some(Some(active)) = stacks.get(pc) {
                        for &h in active {
                            if h < n && !vis[h] {
                                vis[h] = true;
                                work.push(h);
                            }
                        }
                    }
                }
            }
        }
        // Conditional-write instructions do not overwrite their destination on
        // every outgoing edge (e.g. `ForIter` on exhaustion, `MatchExceptStar`
        // on non-match), so only unconditional writers kill `reg`.
        let mut overwritten = false;
        if !matches!(
            insn,
            Insn::ForIter(..)
                | Insn::ForIterBack(..)
                | Insn::ForIterBackInt(..)
                | Insn::MatchExceptStar(..)
                | Insn::MatchClassPositional(_)
                | Insn::GetItemSeqIntOrExit(..)
                | Insn::LenSeqOrExit(..)
                | Insn::CallInlineBinOp(..)
        ) {
            for_each_write(insn, descs, |w| {
                if w == reg {
                    overwritten = true;
                }
            });
        }
        if overwritten {
            continue;
        }
        if !matches!(insn, Insn::SetupExcept(_))
            && let Some(off) = insn_jump_off(insn)
        {
            let target = pc as i64 + 1 + i64::from(off);
            if target >= 0 && (target as usize) < n && !vis[target as usize] {
                vis[target as usize] = true;
                work.push(target as usize);
            }
            if matches!(insn, Insn::ForIterBackInt(..)) {
                let next_target = target + 1;
                if next_target >= 0 && (next_target as usize) < n && !vis[next_target as usize] {
                    vis[next_target as usize] = true;
                    work.push(next_target as usize);
                }
            }
        }
        let falls_through = !matches!(insn, Insn::Jump(_)) && !is_terminator(insn);
        if falls_through && pc + 1 < n && !vis[pc + 1] {
            vis[pc + 1] = true;
            work.push(pc + 1);
        }
    }
    false
}

/// Stack-backed bitset for dense temp-register offsets (`r - num_locals`).
/// Covers the first 256 temps with zero heap allocations and spills to a
/// `Vec<u64>` only for unusually wide frames (issue #2905).
pub(in crate::optimizer) struct TempBitset {
    inline: [u64; 4],
    overflow: Vec<u64>,
}

impl TempBitset {
    #[inline]
    pub(in crate::optimizer) fn new() -> Self {
        Self {
            inline: [0; 4],
            overflow: Vec::new(),
        }
    }

    #[inline]
    pub(in crate::optimizer) fn clear(&mut self) {
        self.inline = [0; 4];
        if !self.overflow.is_empty() {
            self.overflow.fill(0);
        }
    }

    #[inline]
    pub(in crate::optimizer) fn insert(&mut self, bit: usize) {
        if bit < 256 {
            self.inline[bit >> 6] |= 1u64 << (bit & 63);
        } else {
            let word = (bit - 256) >> 6;
            if word >= self.overflow.len() {
                self.overflow.resize(word + 1, 0);
            }
            self.overflow[word] |= 1u64 << (bit & 63);
        }
    }

    #[inline]
    pub(in crate::optimizer) fn contains(&self, bit: usize) -> bool {
        if bit < 256 {
            (self.inline[bit >> 6] & (1u64 << (bit & 63))) != 0
        } else {
            let word = (bit - 256) >> 6;
            self.overflow
                .get(word)
                .is_some_and(|&w| (w & (1u64 << (bit & 63))) != 0)
        }
    }
}

/// Small stack-backed `bool` buffer (zero heap allocation for functions with
/// `<= 128` instructions, issue #2905).
pub(in crate::optimizer) enum InlineBoolBuf {
    Inline([bool; 128]),
    Heap(Vec<bool>),
}

impl InlineBoolBuf {
    #[inline]
    pub(in crate::optimizer) fn new(len: usize, init: bool) -> Self {
        if len <= 128 {
            Self::Inline([init; 128])
        } else {
            Self::Heap(vec![init; len])
        }
    }

    #[inline]
    pub(in crate::optimizer) fn as_slice(&self) -> &[bool] {
        match self {
            Self::Inline(arr) => arr.as_slice(),
            Self::Heap(vec) => vec.as_slice(),
        }
    }

    #[inline]
    pub(in crate::optimizer) fn as_mut_slice(&mut self) -> &mut [bool] {
        match self {
            Self::Inline(arr) => arr.as_mut_slice(),
            Self::Heap(vec) => vec.as_mut_slice(),
        }
    }

    /// Resize and fill the buffer in place, reusing an existing heap allocation
    /// when `self` is already `Heap` and avoiding heap allocation whenever
    /// `len <= 128`.
    #[inline]
    pub(in crate::optimizer) fn reset(&mut self, len: usize, init: bool) {
        match self {
            Self::Inline(arr) if len <= 128 => {
                arr[..len].fill(init);
            }
            Self::Inline(_) => {
                *self = Self::Heap(vec![init; len]);
            }
            Self::Heap(vec) => {
                vec.clear();
                vec.resize(len, init);
            }
        }
    }
}

/// Is register `r` read by any instruction in `insns` before the first
/// instruction that writes `r`? Retained for the dead-store-elimination
/// reference equivalence test.
#[cfg(test)]
pub(in crate::optimizer) fn reg_is_read_before_next_write(
    insns: &[Insn],
    descs: &[InsnDesc],
    r: u32,
) -> bool {
    for insn in insns {
        if insn_reads_reg(insn, descs, r) {
            return true;
        }
        if is_terminator(insn) {
            return false;
        }
        if is_control_flow(insn) {
            return true;
        }
        if !matches!(
            insn,
            Insn::MatchClassPositional(_)
                | Insn::CallInlineBinOp(..)
                | Insn::GetItemSeqIntOrExit(..)
                | Insn::LenSeqOrExit(..)
        ) && insn_writes_reg(insn, descs, r)
        {
            return false;
        }
    }
    false
}
