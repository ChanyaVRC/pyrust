// ─── Shared cached bytecode CFG analysis context (Phase 2D, #4187) ───────────

use crate::bytecode::Insn;
use crate::optimizer::effects::is_terminator;
use crate::optimizer::register_analysis::InlineBoolBuf;

use super::exception_regions::analyze_active_handler_stacks;
use super::insn_jump_off;

/// Per-PC active exception-handler stack entry (`None` for unreachable PCs).
pub(in crate::optimizer) type HandlerStackSlot = Option<Vec<usize>>;

/// Lazy cache slot for [`analyze_active_handler_stacks`].
enum HandlerStacksCache {
    Uncomputed,
    Computed(Option<Vec<HandlerStackSlot>>),
}

/// Shared bytecode CFG summary and lazy exception-handler stack cache carried
/// across passes in [`optimize_fn_code`].
///
/// A single linear `O(n)` refresh populates:
/// - `is_jump_target`: length `n + 1` (`0..=n`); entry `t` is `true` iff some
///   instruction's [`insn_jump_off`] targets `t`.  Entry `0` is only `true` if
///   an instruction explicitly branches to `0`; callers that treat entry PC `0`
///   as a basic-block boundary check `pc == 0 || is_jump_target[pc]`.
/// - `has_back_edges`: whether any non-`SetupExcept` jump has `offset < 0`
///   (identical to `insns.iter().any(insn_is_back_edge)`).
/// - `has_uncond_back_edge`: whether any `Insn::Jump(k)` has `k < 0`.
/// - `has_setup_except`: whether any `Insn::SetupExcept(_)` is present.
/// - `has_except`: whether any `SetupExcept` / `MatchExcept` /
///   `MatchExceptStar` is present.
/// - `has_multi_block`: whether the stream contains at least two basic blocks.
/// - `terminator_count`: number of instructions where [`is_terminator`] holds.
///
/// `handler_stacks` is computed lazily on first demand and invalidated
/// alongside the CFG summary whenever a pass mutates control flow or
/// instruction indices.
pub(in crate::optimizer) struct BytecodeCtx {
    cfg_valid: bool,
    cfg_len: usize,
    is_jump_target: InlineBoolBuf,
    has_back_edges: bool,
    has_uncond_back_edge: bool,
    has_setup_except: bool,
    has_except: bool,
    has_multi_block: bool,
    terminator_count: usize,
    handler_stacks: HandlerStacksCache,
    #[cfg(test)]
    pub(crate) cfg_rebuilds: usize,
    #[cfg(test)]
    pub(crate) handler_stack_rebuilds: usize,
    /// Test-only switch forcing fresh recomputation on every access so tests
    /// can prove bit-for-bit equivalence between cached and uncached pipelines.
    #[cfg(test)]
    pub(crate) force_recompute: bool,
}

impl BytecodeCtx {
    #[inline]
    pub(crate) fn new() -> Self {
        Self {
            cfg_valid: false,
            cfg_len: 0,
            is_jump_target: InlineBoolBuf::Inline([false; 128]),
            has_back_edges: false,
            has_uncond_back_edge: false,
            has_setup_except: false,
            has_except: false,
            has_multi_block: false,
            terminator_count: 0,
            handler_stacks: HandlerStacksCache::Uncomputed,
            #[cfg(test)]
            cfg_rebuilds: 0,
            #[cfg(test)]
            handler_stack_rebuilds: 0,
            #[cfg(test)]
            force_recompute: false,
        }
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn new_uncached() -> Self {
        let mut ctx = Self::new();
        ctx.force_recompute = true;
        ctx
    }

    /// Mark all cached CFG summaries and lazy `handler_stacks` as stale.
    /// Must be called whenever a pass changes instruction count, jump offsets,
    /// terminators, or `SetupExcept`/`PopExcept`/`MatchExcept*` instructions.
    #[inline]
    pub(crate) fn invalidate_cfg(&mut self) {
        self.cfg_valid = false;
        self.handler_stacks = HandlerStacksCache::Uncomputed;
    }

    #[inline]
    fn should_recompute_cfg(&self) -> bool {
        #[cfg(test)]
        if self.force_recompute {
            return true;
        }
        !self.cfg_valid
    }

    #[inline]
    pub(crate) fn ensure_cfg(&mut self, insns: &[Insn]) {
        if self.should_recompute_cfg() {
            self.recompute_cfg(insns);
        } else {
            debug_assert_eq!(
                self.cfg_len,
                insns.len(),
                "BytecodeCtx used after uninvalidated instruction-length change"
            );
        }
    }

    fn recompute_cfg(&mut self, insns: &[Insn]) {
        let n = insns.len();
        self.cfg_len = n;
        self.is_jump_target.reset(n + 1, false);
        let targets = &mut self.is_jump_target.as_mut_slice()[..=n];

        let mut has_back_edges = false;
        let mut has_uncond_back_edge = false;
        let mut has_setup_except = false;
        let mut has_except = false;
        let mut has_multi_block = false;
        let mut terminator_count = 0usize;

        for (pc, insn) in insns.iter().enumerate() {
            let is_term = is_terminator(insn);
            if is_term {
                terminator_count += 1;
            }
            let jump_off = insn_jump_off(insn);
            if pc + 1 < n && (is_term || jump_off.is_some()) {
                has_multi_block = true;
            }
            if let Some(off) = jump_off {
                if off < 0 && !matches!(insn, Insn::SetupExcept(_)) {
                    has_back_edges = true;
                    if matches!(insn, Insn::Jump(_)) {
                        has_uncond_back_edge = true;
                    }
                }
                let target = pc as i64 + 1 + i64::from(off);
                if target >= 0 && (target as usize) <= n {
                    targets[target as usize] = true;
                    if target > 0 && (target as usize) < n {
                        has_multi_block = true;
                    }
                }
            }
            match insn {
                Insn::SetupExcept(_) => {
                    has_setup_except = true;
                    has_except = true;
                }
                Insn::MatchExcept(..) | Insn::MatchExceptStar(..) => {
                    has_except = true;
                }
                _ => {}
            }
        }

        self.has_back_edges = has_back_edges;
        self.has_uncond_back_edge = has_uncond_back_edge;
        self.has_setup_except = has_setup_except;
        self.has_except = has_except;
        self.has_multi_block = has_multi_block;
        self.terminator_count = terminator_count;
        self.handler_stacks = HandlerStacksCache::Uncomputed;
        self.cfg_valid = true;
        #[cfg(test)]
        {
            self.cfg_rebuilds += 1;
        }
    }

    fn ensure_handler_stacks(&mut self, insns: &[Insn]) {
        let needs_recompute = {
            #[cfg(test)]
            {
                self.force_recompute
                    || matches!(self.handler_stacks, HandlerStacksCache::Uncomputed)
            }
            #[cfg(not(test))]
            {
                matches!(self.handler_stacks, HandlerStacksCache::Uncomputed)
            }
        };
        if needs_recompute {
            self.handler_stacks =
                HandlerStacksCache::Computed(analyze_active_handler_stacks(insns));
            #[cfg(test)]
            {
                self.handler_stack_rebuilds += 1;
            }
        }
    }

    /// Return `&is_jump_target[..=insns.len()]`.
    #[inline]
    pub(crate) fn is_jump_target(&mut self, insns: &[Insn]) -> &[bool] {
        self.ensure_cfg(insns);
        &self.is_jump_target.as_slice()[..=self.cfg_len]
    }

    #[inline]
    pub(crate) fn has_back_edges(&mut self, insns: &[Insn]) -> bool {
        self.ensure_cfg(insns);
        self.has_back_edges
    }

    #[inline]
    pub(crate) fn has_uncond_back_edge(&mut self, insns: &[Insn]) -> bool {
        self.ensure_cfg(insns);
        self.has_uncond_back_edge
    }

    #[inline]
    pub(crate) fn has_setup_except(&mut self, insns: &[Insn]) -> bool {
        self.ensure_cfg(insns);
        self.has_setup_except
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn has_except(&mut self, insns: &[Insn]) -> bool {
        self.ensure_cfg(insns);
        self.has_except
    }

    #[inline]
    pub(crate) fn has_multi_block(&mut self, insns: &[Insn]) -> bool {
        self.ensure_cfg(insns);
        self.has_multi_block
    }

    #[inline]
    pub(crate) fn terminator_count(&mut self, insns: &[Insn]) -> usize {
        self.ensure_cfg(insns);
        self.terminator_count
    }

    /// Return the lazily cached result of [`analyze_active_handler_stacks`].
    pub(crate) fn handler_stacks(&mut self, insns: &[Insn]) -> Option<&[HandlerStackSlot]> {
        self.ensure_cfg(insns);
        self.ensure_handler_stacks(insns);
        match &self.handler_stacks {
            HandlerStacksCache::Computed(opt) => opt.as_deref(),
            HandlerStacksCache::Uncomputed => unreachable!(),
        }
    }

    /// Return `Some(&[])` in `O(1)` when no `SetupExcept` exists; otherwise
    /// return the lazily cached result of [`analyze_active_handler_stacks`].
    pub(crate) fn handler_stacks_if_except(
        &mut self,
        insns: &[Insn],
    ) -> Option<&[HandlerStackSlot]> {
        self.ensure_cfg(insns);
        if !self.has_setup_except {
            return Some(&[][..]);
        }
        self.ensure_handler_stacks(insns);
        match &self.handler_stacks {
            HandlerStacksCache::Computed(opt) => opt.as_deref(),
            HandlerStacksCache::Uncomputed => unreachable!(),
        }
    }

    /// Return `(&is_jump_target[..=n], handler_stacks)` together so callers can
    /// borrow both slices simultaneously without borrow-checker conflicts.
    pub(crate) fn jump_targets_and_handler_stacks(
        &mut self,
        insns: &[Insn],
    ) -> (&[bool], Option<&[HandlerStackSlot]>) {
        self.ensure_cfg(insns);
        self.ensure_handler_stacks(insns);
        let targets = &self.is_jump_target.as_slice()[..=self.cfg_len];
        let stacks = match &self.handler_stacks {
            HandlerStacksCache::Computed(opt) => opt.as_deref(),
            HandlerStacksCache::Uncomputed => unreachable!(),
        };
        (targets, stacks)
    }

    /// Return `(&is_jump_target[..=n], has_setup_except, handler_stacks_if_except)`
    /// together, computing `handler_stacks` lazily only when `has_setup_except`
    /// is `true`.
    pub(crate) fn jump_targets_and_except_stacks(
        &mut self,
        insns: &[Insn],
    ) -> (&[bool], bool, Option<&[HandlerStackSlot]>) {
        self.ensure_cfg(insns);
        if self.has_setup_except {
            self.ensure_handler_stacks(insns);
        }
        let targets = &self.is_jump_target.as_slice()[..=self.cfg_len];
        let stacks = if self.has_setup_except {
            match &self.handler_stacks {
                HandlerStacksCache::Computed(opt) => opt.as_deref(),
                HandlerStacksCache::Uncomputed => unreachable!(),
            }
        } else {
            Some(&[][..])
        };
        (targets, self.has_setup_except, stacks)
    }

    /// Debug-mode consistency verifier: whenever `cfg_valid` is `true`, assert
    /// that every cached CFG summary field (and cached `handler_stacks`, if
    /// materialized) matches a fresh recomputation from `insns`.
    #[inline]
    pub(crate) fn debug_assert_consistent(&self, insns: &[Insn], after_pass: &str) {
        if !cfg!(debug_assertions) || !self.cfg_valid {
            return;
        }
        let mut fresh = Self::new();
        fresh.recompute_cfg(insns);
        assert_eq!(
            self.cfg_len, fresh.cfg_len,
            "BytecodeCtx cfg_len stale after {after_pass}"
        );
        assert_eq!(
            &self.is_jump_target.as_slice()[..=self.cfg_len],
            &fresh.is_jump_target.as_slice()[..=fresh.cfg_len],
            "BytecodeCtx is_jump_target stale after {after_pass}"
        );
        assert_eq!(
            self.has_back_edges, fresh.has_back_edges,
            "BytecodeCtx has_back_edges stale after {after_pass}"
        );
        assert_eq!(
            self.has_uncond_back_edge, fresh.has_uncond_back_edge,
            "BytecodeCtx has_uncond_back_edge stale after {after_pass}"
        );
        assert_eq!(
            self.has_setup_except, fresh.has_setup_except,
            "BytecodeCtx has_setup_except stale after {after_pass}"
        );
        assert_eq!(
            self.has_except, fresh.has_except,
            "BytecodeCtx has_except stale after {after_pass}"
        );
        assert_eq!(
            self.has_multi_block, fresh.has_multi_block,
            "BytecodeCtx has_multi_block stale after {after_pass}"
        );
        assert_eq!(
            self.terminator_count, fresh.terminator_count,
            "BytecodeCtx terminator_count stale after {after_pass}"
        );
        if let HandlerStacksCache::Computed(cached) = &self.handler_stacks {
            let fresh_stacks = analyze_active_handler_stacks(insns);
            assert_eq!(
                cached, &fresh_stacks,
                "BytecodeCtx handler_stacks stale after {after_pass}"
            );
        }
    }
}
