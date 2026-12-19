//! SSA-based MIR optimizer pass suite (issue #457).
//!
//! Includes 7 ported core passes plus 1 previously parked optimization (`#357`):
//! 1. [`mir_sccp`] — Sparse Conditional Constant Propagation over SSA lattice
//! 2. [`mir_const_fold`] — Direct SSA constant folding (`#421`-safe)
//! 3. [`mir_algebraic_simplify`] — Type-proven algebraic identities (`#438`-safe)
//! 4. [`mir_copy_prop`] — Copy & trivial block-parameter elimination
//! 5. [`mir_cse`] — Dominator-tree-scoped Global Value Numbering / CSE
//! 6. [`mir_const_branch_elim`] — Constant / redundant branch elimination
//! 7. [`mir_dce`] — Dead SSA instruction & unreachable-block elimination
//! 8. [`mir_reassociate`] — Type-proven SSA constant reassociation (`#357`)

pub mod algebraic;
pub mod branch_elim;
pub mod const_fold;
pub mod copy_prop;
pub mod cse;
pub mod dce;
pub mod reassociate;
pub mod sccp;
pub(crate) mod str_method_fold;

pub use algebraic::mir_algebraic_simplify;
pub use branch_elim::mir_const_branch_elim;
pub use const_fold::mir_const_fold;
pub use copy_prop::mir_copy_prop;
pub use cse::mir_cse;
pub use dce::mir_dce;
pub use reassociate::mir_reassociate;
pub use sccp::mir_sccp;

use smallvec::SmallVec;

use crate::bytecode::Insn;

use super::ir::{BlockId, MirBlock, MirFn, MirOp, infer_mir_types};
use super::verify::DominatorTree;

/// Mutation summary returned by a MIR pass to drive fine-grained analysis
/// cache invalidation in [`MirPipelineCtx`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PassChange {
    /// True if any SSA instruction, constant, or block parameter changed.
    pub values_changed: bool,
    /// True if any CFG edge, terminator target, or block set changed.
    pub cfg_changed: bool,
}

impl PassChange {
    pub const UNCHANGED: Self = Self {
        values_changed: false,
        cfg_changed: false,
    };
}

/// Shared analysis cache across SSA MIR optimization passes.
///
/// Tracks validity of [`MirFn::val_types`], lazily caches [`DominatorTree`]
/// and Reverse Postorder (`rpo`) block order, and avoids redundant full-IR
/// recomputations when preceding passes make no mutating changes.
#[derive(Debug, Default)]
pub struct MirPipelineCtx {
    types_valid: bool,
    dom: Option<DominatorTree>,
    rpo: Option<Vec<BlockId>>,
    cfg_pruned: bool,
    #[cfg(test)]
    pub(crate) infer_types_runs: usize,
    #[cfg(test)]
    pub(crate) dom_compute_runs: usize,
}

impl MirPipelineCtx {
    /// Create a fresh context with no cached analyses (`val_types` will be
    /// inferred on first demand).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a context whose [`MirFn::val_types`] are already up to date
    /// (for example immediately after [`super::ssa::lower_fncode_to_mir`]).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn with_valid_types() -> Self {
        Self {
            types_valid: true,
            ..Self::default()
        }
    }

    /// Create a context whose [`MirFn::val_types`] are already up to date and
    /// pre-seeded with an optional valid [`DominatorTree`] from SSA lowering.
    pub(crate) fn with_valid_types_and_dom(dom: Option<DominatorTree>) -> Self {
        Self {
            types_valid: true,
            dom,
            ..Self::default()
        }
    }

    /// Take the cached [`DominatorTree`] if still valid after MIR passes so
    /// bytecode lowering can reuse it without recomputing `DominatorTree::compute`.
    #[inline]
    pub(crate) fn take_dom(&mut self) -> Option<DominatorTree> {
        self.dom.take()
    }

    /// Ensure [`MirFn::val_types`] is up to date, running [`infer_mir_types`]
    /// only when invalidated.
    #[inline]
    pub fn ensure_types(&mut self, func: &mut MirFn) {
        if !self.types_valid {
            infer_mir_types(func);
            self.types_valid = true;
            #[cfg(test)]
            {
                self.infer_types_runs += 1;
            }
        }
    }

    /// Return the cached [`DominatorTree`], computing it on demand if absent
    /// or invalidated by a CFG change.
    pub fn dom(&mut self, func: &MirFn) -> &DominatorTree {
        if self.dom.is_none() {
            self.dom = Some(DominatorTree::compute(func));
            #[cfg(test)]
            {
                self.dom_compute_runs += 1;
            }
        }
        self.dom.as_ref().expect("dominator tree initialized above")
    }

    /// Return reachable blocks in Reverse Postorder without computing a full
    /// dominator tree when only RPO traversal order is needed.
    pub fn rpo(&mut self, func: &MirFn) -> &[BlockId] {
        if let Some(ref dom) = self.dom {
            return &dom.rpo;
        }
        self.rpo.get_or_insert_with(|| compute_rpo(func))
    }

    /// Invalidate cached [`MirFn::val_types`] while preserving CFG analyses
    /// (`dom` and `rpo`).
    #[inline]
    pub fn invalidate_values(&mut self) {
        self.types_valid = false;
    }

    /// Invalidate both value types and CFG analyses (`dom`, `rpo`, reachability).
    #[inline]
    pub fn invalidate_cfg(&mut self) {
        self.types_valid = false;
        self.dom = None;
        self.rpo = None;
        self.cfg_pruned = false;
    }

    #[inline]
    pub(crate) fn apply_change(&mut self, change: PassChange) {
        if change.cfg_changed {
            self.invalidate_cfg();
        } else if change.values_changed {
            self.invalidate_values();
        }
    }

    #[inline]
    pub(crate) fn mark_cfg_pruned(&mut self) {
        self.cfg_pruned = true;
    }

    #[inline]
    pub(crate) fn is_cfg_pruned(&self) -> bool {
        self.cfg_pruned
    }
}

/// Compute reachable blocks in Reverse Postorder (matching
/// [`DominatorTree::compute`]'s exact DFS visitation order without building
/// `idom` or dominator-tree child lists).
pub(crate) fn compute_rpo(func: &MirFn) -> Vec<BlockId> {
    let n = func.blocks.len();
    if n == 0 || (func.entry.0 as usize) >= n {
        return Vec::new();
    }
    if n == 1 {
        return vec![func.entry];
    }
    let mut visited = vec![false; n];
    let mut postorder = Vec::with_capacity(n);
    let mut stack: Vec<(BlockId, SmallVec<[BlockId; 2]>)> = vec![(
        func.entry,
        func.blocks[func.entry.0 as usize].term.successors(),
    )];
    visited[func.entry.0 as usize] = true;
    while let Some((bb, succs)) = stack.last_mut() {
        if let Some(s) = succs.pop() {
            if (s.0 as usize) < n && !visited[s.0 as usize] {
                visited[s.0 as usize] = true;
                let child_succs = func.blocks[s.0 as usize].term.successors();
                stack.push((s, child_succs));
            }
        } else {
            let finished = *bb;
            stack.pop();
            postorder.push(finished);
        }
    }
    postorder.reverse();
    postorder
}

/// Remove all basic blocks unreachable from `func.entry`, compacting
/// [`BlockId`]s and rebuilding `preds`. Returns `true` if any unreachable
/// block was removed.
pub(crate) fn prune_unreachable_blocks(func: &mut MirFn) -> bool {
    let n = func.blocks.len();
    if n == 0 {
        return false;
    }
    if n == 1 {
        let has_self = func.blocks[0].term.successors().contains(&func.entry);
        if has_self {
            func.rebuild_preds();
        } else if !func.blocks[0].preds.is_empty() {
            func.blocks[0].preds.clear();
        }
        return false;
    }
    let mut reachable = vec![false; n];
    let mut work = vec![func.entry];
    reachable[func.entry.0 as usize] = true;
    while let Some(bb) = work.pop() {
        for succ in func.blocks[bb.0 as usize].term.successors() {
            let si = succ.0 as usize;
            if si < n && !reachable[si] {
                reachable[si] = true;
                work.push(succ);
            }
        }
    }
    if reachable.iter().all(|&r| r) {
        func.rebuild_preds();
        return false;
    }

    let mut old_to_new: Vec<Option<BlockId>> = vec![None; n];
    let mut new_blocks = Vec::with_capacity(n);
    for (old_idx, mut block) in func.blocks.drain(..).enumerate() {
        if reachable[old_idx] {
            let new_id = BlockId(new_blocks.len() as u32);
            old_to_new[old_idx] = Some(new_id);
            block.id = new_id;
            new_blocks.push(block);
        }
    }
    func.entry = old_to_new[func.entry.0 as usize].expect("entry block must remain reachable");
    for block in &mut new_blocks {
        block.term.for_each_edge_mut(|target, _| {
            *target = old_to_new[target.0 as usize].expect("reachable edge target must survive");
        });
    }
    func.blocks = new_blocks;
    func.rebuild_preds();
    true
}

/// Run the full SSA MIR optimization pipeline on `func` using a fresh
/// [`MirPipelineCtx`].
pub fn run_mir_passes(func: &mut MirFn) {
    let mut ctx = MirPipelineCtx::new();
    run_mir_passes_with_ctx(func, &mut ctx);
}

#[inline]
fn is_single_straight_block(func: &MirFn) -> bool {
    func.blocks.len() == 1
        && func.blocks[0].params.is_empty()
        && func.blocks[0].term.successors().is_empty()
}

/// True when `func` contains at least one instruction that `mir_const_fold`
/// can rewrite (`BinOp`, `UnaryOp`, `BuildTuple`, or `CallMethod`).
#[inline]
fn has_const_foldable_op(func: &MirFn) -> bool {
    func.blocks.iter().any(|block| {
        block.instrs.iter().any(|inst| {
            matches!(
                inst.op,
                MirOp::BinOp { .. }
                    | MirOp::UnaryOp { .. }
                    | MirOp::BuildTuple(_)
                    | MirOp::SideEffectInsn {
                        insn: Insn::CallMethod { .. },
                        ..
                    }
            )
        })
    })
}

/// True when `block` contains at least one instruction that `mir_dce`'s
/// `is_pure_removable_op` can ever delete.
#[inline]
fn has_dce_removable_op(block: &MirBlock) -> bool {
    block.instrs.iter().any(|inst| {
        inst.def.is_some()
            && matches!(
                inst.op,
                MirOp::Const(_)
                    | MirOp::Copy(_)
                    | MirOp::BuildTuple(_)
                    | MirOp::BuildList(_)
                    | MirOp::BinOp {
                        is_inplace: false,
                        ..
                    }
                    | MirOp::UnaryOp { .. }
            )
    })
}

/// Run the full SSA MIR optimization pipeline on `func` with an explicit
/// [`MirPipelineCtx`] that caches type validity and CFG analyses across passes.
pub fn run_mir_passes_with_ctx(func: &mut MirFn, ctx: &mut MirPipelineCtx) {
    // 1. SCCP: on a single-block function with zero block parameters and zero
    //    outgoing CFG edges (no branches, no back-edges, no unreachable blocks),
    //    every SSA def precedes all its uses in linear order, so `ConstFold`
    //    performs the exact same constant folding without building SCCP's
    //    use-def vectors, lattice, or worklists.
    let single_straight = if is_single_straight_block(func) {
        ctx.mark_cfg_pruned();
        true
    } else {
        let sccp_change = sccp::run_sccp(func);
        ctx.apply_change(sccp_change);
        ctx.mark_cfg_pruned();
        is_single_straight_block(func)
    };

    // 2. ConstFold #1
    let cf1_changed = has_const_foldable_op(func) && const_fold::run_const_fold_with_ctx(func, ctx);
    if cf1_changed {
        ctx.invalidate_values();
    }

    // 3. CopyProp #1
    let (cp1_changed, mut cp_converged) = copy_prop::run_copy_prop(func);
    if cp1_changed {
        ctx.invalidate_values();
    }

    // 4. Reassociate (#357)
    let reassoc_changed = reassociate::run_reassociate(func, ctx);
    if reassoc_changed {
        ctx.invalidate_values();
    }

    // 5. ConstFold #2 (only if an intervening pass or ConstFold #1 mutated IR)
    if (cf1_changed || cp1_changed || reassoc_changed)
        && has_const_foldable_op(func)
        && const_fold::run_const_fold_with_ctx(func, ctx)
    {
        ctx.invalidate_values();
    }

    // 6. Algebraic Simplify
    let alg_changed = algebraic::run_algebraic_simplify(func, ctx);
    if alg_changed {
        ctx.invalidate_values();
    }

    // 7. CopyProp #2 (only if Algebraic created copies or CopyProp #1 hit cap)
    if alg_changed || !cp_converged {
        let (cp2_changed, converged) = copy_prop::run_copy_prop(func);
        cp_converged = converged;
        if cp2_changed {
            ctx.invalidate_values();
        }
    }

    // 8. CSE / GVN
    let cse_changed = cse::run_cse(func, ctx);
    if cse_changed {
        ctx.invalidate_values();
    }

    // 9. CopyProp #3 (only if CSE created copies or prior CopyProp hit cap)
    if cse_changed || !cp_converged {
        let (cp3_changed, converged) = copy_prop::run_copy_prop(func);
        cp_converged = converged;
        if cp3_changed {
            ctx.invalidate_values();
        }
    }

    // 10. ConstBranchElim (provable no-op on a single-block straight-line CFG)
    let branch_elim_changed = if single_straight {
        false
    } else {
        let changed = branch_elim::run_const_branch_elim(func, ctx);
        if changed {
            ctx.invalidate_cfg();
            ctx.mark_cfg_pruned();
        }
        changed
    };

    // 11. DCE #1 (maintains val_types validity for surviving values)
    let (dce1_cfg_changed, dce1_converged) =
        if single_straight && ctx.is_cfg_pruned() && !has_dce_removable_op(&func.blocks[0]) {
            ctx.ensure_types(func);
            (false, true)
        } else {
            dce::run_dce(func, ctx)
        };

    // 12. CopyProp #4 (only if CFG edges were removed or prior CopyProp hit cap)
    let cp4_changed = if branch_elim_changed || dce1_cfg_changed || !cp_converged {
        let (changed, _) = copy_prop::run_copy_prop(func);
        if changed {
            ctx.invalidate_values();
        }
        changed
    } else {
        false
    };

    // 13. DCE #2 (only if CopyProp #4 mutated IR or DCE #1 hit its round cap)
    if cp4_changed || !dce1_converged {
        dce::run_dce(func, ctx);
    }

    // 14. Post-DCE constant tuple cleanup: dead block parameters or dead copies
    //     removed by DCE can drop element `use_count` to 1, exposing literal
    //     `BuildTuple`s that were blocked during ConstFold #1/#2. Only scan
    //     when a `BuildTuple` actually survives DCE.
    let has_build_tuple = func.blocks.iter().any(|block| {
        block
            .instrs
            .iter()
            .any(|inst| matches!(inst.op, super::ir::MirOp::BuildTuple(_)))
    });
    if has_build_tuple && const_fold::run_const_fold_with_ctx(func, ctx) {
        ctx.invalidate_values();
        dce::run_dce(func, ctx);
    }
}
