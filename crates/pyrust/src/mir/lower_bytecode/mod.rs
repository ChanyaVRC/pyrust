//! SSA MIR -> Register Bytecode (`FnCode`) backend.
//!
//! Lowers an optimized SSA [`MirFn`] back into executable [`FnCode`]:
//! 1. [`liveness`]: Computes exact SSA liveness (`live_in`/`live_out`) and
//!    RPO live intervals extended across loop back-edges.
//! 2. [`coalesce`] & [`regalloc`]: Allocates temporary registers
//!    (`num_locals..`) via linear scan with zero-copy coalescing for canonical
//!    locals, `ForIter` loop variables, named-local phis, and dying `Call`
//!    callees.
//! 3. [`de_ssa`]: De-SSAs Cranelift-style block parameters via cycle-safe
//!    parallel-copy sequentialization and critical-edge trampolines.
//! 4. [`emit`]: Emits register bytecode instructions and exact `lineno_table` /
//!    `col_table` entries from every `MirInst` and block terminator.
//!
//! All four stages walk blocks in the [`layout`] emission order: the dominator
//! reverse postorder with every natural loop laid out contiguously and its
//! exits placed after it (#3723).

mod coalesce;
mod de_ssa;
mod emit;
mod emit_ops;
mod emit_term;
mod layout;
mod liveness;
mod regalloc;

#[allow(unused_imports)]
pub(crate) use de_ssa::emit_parallel_copies;

use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use pyrust_core::Symbol;
use smallvec::SmallVec;

use crate::ast::CaretSpan;
use crate::bytecode::{
    CellSlotMeta, ColTable, FnCode, FnProto, Insn, InsnDesc, LinenoTable, MAX_FRAME_REGS,
    SiteCache, SparsePcCache, intern_const_pool,
};
use crate::value::Value;

use super::ir::{BlockId, MirFn};
use super::verify::DominatorTree;

use emit::emit_mir_bytecode;
use layout::loop_aware_layout;
use regalloc::allocate_ssa_registers;

/// Owned MIR-to-bytecode-optimizer handoff carrying dense source-location
/// vectors and all moved [`FnCode`] metadata without intermediate
/// `LinenoTable`/`ColTable` compression or duplicate metadata clones (#4239).
pub(crate) struct MirLoweredStream {
    pub(crate) insns: Vec<Insn>,
    pub(crate) descs: Vec<InsnDesc>,
    pub(crate) linenos: Vec<u32>,
    pub(crate) cols: Vec<CaretSpan>,
    pub(crate) consts: Vec<Value>,
    pub(crate) names: Vec<Symbol>,
    pub(crate) num_regs: u32,
    pub(crate) num_iters: u8,
    pub(crate) num_locals: u32,
    pub(crate) filename: Arc<str>,
    pub(crate) qualname: Arc<str>,
    pub(crate) first_lineno: u32,
    pub(crate) fn_protos: Vec<FnProto>,
    pub(crate) cell_slots: SmallVec<[CellSlotMeta; 4]>,
    pub(crate) own_cell_count: u16,
    pub(crate) free_var_candidates: OnceCell<Vec<Symbol>>,
    pub(crate) is_generator: bool,
    pub(crate) is_coroutine: bool,
    pub(crate) is_class_method: bool,
    pub(crate) is_function_scope: bool,
    pub(crate) is_nested: bool,
    pub(crate) is_inlined_comp: bool,
    pub(crate) comp_enclosing_locals: Option<Rc<HashSet<Symbol>>>,
}

/// Resolve the loop-aware emission [`DominatorTree`], reusing `cached_dom`
/// when valid and fast-pathing 1-block functions without running
/// `DominatorTree::compute` or `loop_aware_layout`.
fn resolve_layout_dom(func: &MirFn, cached_dom: Option<DominatorTree>) -> DominatorTree {
    if func.blocks.len() == 1 && func.entry == BlockId(0) {
        return cached_dom.unwrap_or_else(|| DominatorTree {
            rpo_index: vec![0],
            rpo: vec![BlockId(0)],
            idom: vec![None],
            children: vec![Vec::new()],
        });
    }
    #[cfg(debug_assertions)]
    if let Some(ref cached) = cached_dom {
        let fresh = DominatorTree::compute(func);
        debug_assert_eq!(cached.rpo, fresh.rpo, "cached DominatorTree rpo stale");
        debug_assert_eq!(
            cached.rpo_index, fresh.rpo_index,
            "cached DominatorTree rpo_index stale"
        );
        debug_assert_eq!(cached.idom, fresh.idom, "cached DominatorTree idom stale");
        debug_assert_eq!(
            cached.children, fresh.children,
            "cached DominatorTree children stale"
        );
    }
    let base_dom = cached_dom.unwrap_or_else(|| DominatorTree::compute(func));
    if func.blocks.len() <= 1 {
        base_dom
    } else {
        loop_aware_layout(func, base_dom)
    }
}

/// Normalize a dense per-instruction line array in place so it matches
/// `LinenoTable::from_dense(&dense)` followed by `SourceLocs::from_tables`
/// bit-for-bit without allocating an intermediate RLE table:
/// - `0` entries inherit the preceding non-zero line;
/// - an all-zero array collapses to an empty `Vec::new()` (zero-allocation
///   `SourceLocs` invariant).
#[inline]
fn normalize_dense_linenos(mut linenos: Vec<u32>) -> Vec<u32> {
    let mut current = 0u32;
    for ln in &mut linenos {
        if *ln != 0 {
            current = *ln;
        } else {
            *ln = current;
        }
    }
    if current == 0 { Vec::new() } else { linenos }
}

/// Normalize a dense per-instruction PEP 657 caret-span array so it matches
/// `ColTable::from_dense(&dense)` followed by `SourceLocs::from_tables`
/// bit-for-bit without allocating an intermediate sparse table.
#[inline]
fn normalize_dense_cols(cols: Vec<CaretSpan>) -> Vec<CaretSpan> {
    if cols.iter().any(|&span| span != (0, 0, 0, 0)) {
        cols
    } else {
        Vec::new()
    }
}

/// Lower an owned SSA [`MirFn`] directly into a [`MirLoweredStream`] for the
/// late-stage bytecode optimizer with zero metadata clones, zero intermediate
/// `LinenoTable`/`ColTable` encode+decode round-trip, and no duplicate
/// `intern_const_pool` pass (the optimizer driver interns once after
/// `pass_compact_consts`).
pub(crate) fn lower_mir_to_stream(
    func: MirFn,
    cached_dom: Option<DominatorTree>,
) -> MirLoweredStream {
    let dom = resolve_layout_dom(&func, cached_dom);
    let alloc = allocate_ssa_registers(&func, &dom);
    let emitted = emit_mir_bytecode(&func, &dom, alloc);

    let num_regs = (emitted.max_reg_used + 1)
        .max(func.num_locals)
        .min(MAX_FRAME_REGS);

    MirLoweredStream {
        insns: emitted.insns,
        descs: emitted.descs,
        linenos: normalize_dense_linenos(emitted.lineno_table),
        cols: normalize_dense_cols(emitted.col_table),
        consts: emitted.consts,
        names: func.names,
        num_regs,
        num_iters: func.num_iters,
        num_locals: func.num_locals,
        filename: func.filename,
        qualname: func.qualname,
        first_lineno: func.first_lineno,
        fn_protos: func.fn_protos,
        cell_slots: func.cell_slots,
        own_cell_count: func.own_cell_count,
        free_var_candidates: func.free_var_candidates,
        is_generator: func.is_generator,
        is_coroutine: func.is_coroutine,
        is_class_method: func.is_class_method,
        is_function_scope: func.is_function_scope,
        is_nested: func.is_nested,
        is_inlined_comp: func.is_inlined_comp,
        comp_enclosing_locals: func.comp_enclosing_locals,
    }
}

/// Lower an owned SSA [`MirFn`] into executable [`FnCode`] without cloning
/// metadata fields, reusing `cached_dom` when valid.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn lower_mir_to_fncode_owned(func: MirFn, cached_dom: Option<DominatorTree>) -> FnCode {
    let dom = resolve_layout_dom(&func, cached_dom);
    let alloc = allocate_ssa_registers(&func, &dom);
    let mut emitted = emit_mir_bytecode(&func, &dom, alloc);
    intern_const_pool(&mut emitted.consts);

    let num_regs = (emitted.max_reg_used + 1)
        .max(func.num_locals)
        .min(MAX_FRAME_REGS);
    let global_cache_interest_masks = func
        .names
        .iter()
        .map(|name| crate::bytecode::global_cache_interest_mask(name))
        .collect();

    FnCode {
        insns: emitted.insns,
        descs: emitted.descs,
        filename: func.filename,
        qualname: func.qualname,
        lineno_table: LinenoTable::from_dense(&emitted.lineno_table),
        col_table: ColTable::from_dense(&emitted.col_table),
        first_lineno: func.first_lineno,
        consts: emitted.consts,
        names: func.names,
        num_regs,
        num_iters: func.num_iters,
        num_locals: func.num_locals,
        fn_protos: func.fn_protos,
        cell_slots: func.cell_slots,
        own_cell_count: func.own_cell_count,
        free_var_candidates: func.free_var_candidates,
        is_generator: func.is_generator,
        is_coroutine: func.is_coroutine,
        is_class_method: func.is_class_method,
        is_function_scope: func.is_function_scope,
        is_nested: func.is_nested,
        is_inlined_comp: func.is_inlined_comp,
        comp_enclosing_locals: func.comp_enclosing_locals,
        attr_cache: RefCell::new(SiteCache::new()),
        global_cache: RefCell::new(Vec::new()),
        global_store_cache: RefCell::new(Vec::new()),
        global_cache_interest_masks,
        binop_cache: RefCell::new(Vec::new()),
        kwcall_cache: RefCell::new(SparsePcCache::new()),
        fmt_spec_cache: RefCell::new(SparsePcCache::new()),
        call_builtin_cache: RefCell::new(SiteCache::new()),
        builtin_method_cache: RefCell::new(SiteCache::new()),
        user_dunder_cache: RefCell::new(SiteCache::new()),
        super_method_cache: RefCell::new(SparsePcCache::new()),
        cached_code_object: RefCell::new(None),
        exc_table: Vec::new(),
        has_exc_handlers: true,
        dead_temps: Default::default(),
    }
}

/// Lower an SSA [`MirFn`] back into executable register bytecode [`FnCode`].
#[cfg_attr(not(test), allow(dead_code))]
pub fn lower_mir_to_fncode(func: &MirFn) -> FnCode {
    let dom = resolve_layout_dom(func, None);
    let alloc = allocate_ssa_registers(func, &dom);
    let mut emitted = emit_mir_bytecode(func, &dom, alloc);
    intern_const_pool(&mut emitted.consts);

    let num_regs = (emitted.max_reg_used + 1)
        .max(func.num_locals)
        .min(MAX_FRAME_REGS);
    let global_cache_interest_masks = func
        .names
        .iter()
        .map(|name| crate::bytecode::global_cache_interest_mask(name))
        .collect();

    FnCode {
        insns: emitted.insns,
        descs: emitted.descs,
        filename: func.filename.clone(),
        qualname: func.qualname.clone(),
        lineno_table: LinenoTable::from_dense(&emitted.lineno_table),
        col_table: ColTable::from_dense(&emitted.col_table),
        first_lineno: func.first_lineno,
        consts: emitted.consts,
        names: func.names.clone(),
        num_regs,
        num_iters: func.num_iters,
        num_locals: func.num_locals,
        fn_protos: func.fn_protos.clone(),
        cell_slots: func.cell_slots.clone(),
        own_cell_count: func.own_cell_count,
        free_var_candidates: func.free_var_candidates.clone(),
        is_generator: func.is_generator,
        is_coroutine: func.is_coroutine,
        is_class_method: func.is_class_method,
        is_function_scope: func.is_function_scope,
        is_nested: func.is_nested,
        is_inlined_comp: func.is_inlined_comp,
        comp_enclosing_locals: func.comp_enclosing_locals.clone(),
        attr_cache: RefCell::new(SiteCache::new()),
        global_cache: RefCell::new(Vec::new()),
        global_store_cache: RefCell::new(Vec::new()),
        global_cache_interest_masks,
        binop_cache: RefCell::new(Vec::new()),
        kwcall_cache: RefCell::new(SparsePcCache::new()),
        fmt_spec_cache: RefCell::new(SparsePcCache::new()),
        call_builtin_cache: RefCell::new(SiteCache::new()),
        builtin_method_cache: RefCell::new(SiteCache::new()),
        user_dunder_cache: RefCell::new(SiteCache::new()),
        super_method_cache: RefCell::new(SparsePcCache::new()),
        cached_code_object: RefCell::new(None),
        exc_table: Vec::new(),
        has_exc_handlers: true,
        dead_temps: Default::default(),
    }
}
