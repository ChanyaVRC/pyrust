//! CFG construction and SSA promotion (`FnCode` -> `MirFn`).
//!
//! Converts compiler-emitted register bytecode into true Cranelift-style SSA
//! MIR with block parameters as phi nodes (issue #457):
//! 1. [`cfg`]: Splits `FnCode::insns` into basic blocks with explicit CFG edges
//!    and `SetupExcept`/`PopExcept` exception-depth tracking.
//! 2. [`analysis`]: Computes register liveness and strict `definitely_bound`
//!    dataflow so block parameters are inserted only where a register is
//!    guaranteed defined along every incoming path, and places block parameters
//!    on dominance frontiers (Cytron et al.).
//! 3. [`construct`] & [`lift`]: Runs a single dominator-tree renaming pass with
//!    write-through `StoreLocal` for pinned canonical locals (`0..num_locals`)
//!    and exception-escaping temps, plus edge bridges for multi-pred
//!    terminator-defined edges.

mod analysis;
mod cfg;
mod construct;
mod lift;

use smallvec::SmallVec;

use crate::bytecode::{FnCode, Insn, Reg};
use crate::value::Value;

use super::insn_info::{ends_raw_block, jump_offset, visit_ssa_reads, visit_ssa_writes};
use super::ir::{BlockId, MirBlock, MirFn, MirInst, MirOp, Terminator, infer_mir_types};
use super::verify::DominatorTree;

use analysis::{SsaAnalysis, analyze_and_place_phis};
use cfg::{RawBlock, RegBits, build_raw_cfg};
use construct::{SsaRenamer, insert_pinned_edge_bridges};

#[inline]
fn single_block_dom() -> DominatorTree {
    DominatorTree {
        rpo_index: vec![0],
        rpo: vec![BlockId(0)],
        idom: vec![None],
        children: vec![Vec::new()],
    }
}

/// Scan `insns` once to determine both `aliased_locals` and whether the stream
/// is a straight-line single basic block ending with a non-jumping terminator
/// (e.g. `Return`, `ReturnNone`, `Raise*`).
#[inline]
fn scan_ssa_entry_flags(code: &FnCode) -> (bool, bool) {
    let insns = &code.insns;
    let n = insns.len();
    let mut aliased_locals = !code.is_function_scope;
    let mut straight_single =
        n > 0 && ends_raw_block(&insns[n - 1]) && jump_offset(&insns[n - 1]).is_none();

    for (pc, insn) in insns.iter().enumerate() {
        if !aliased_locals
            && matches!(
                insn,
                Insn::SyncModuleGlobal(..)
                    | Insn::RecordClassStore(..)
                    | Insn::RecordClassDel(..)
                    | Insn::LoadClassName(..)
            )
        {
            aliased_locals = true;
        }
        if straight_single && pc + 1 < n && (ends_raw_block(insn) || jump_offset(insn).is_some()) {
            straight_single = false;
        }
        if aliased_locals && !straight_single {
            break;
        }
    }
    (aliased_locals, straight_single)
}

/// Fast-path SSA construction for a straight-line single-block function
/// (`compact_raw.len() == 1`, zero outgoing edges, zero phis, zero bridges).
///
/// Produces bit-for-bit identical [`MirFn`] to the general CFG + dominance +
/// phi-placement path while skipping `build_raw_cfg`, `definitely_bound` and
/// backward liveness fixpoints, `DominatorTree::compute`, dominance frontiers,
/// edge-bridge scanning, and `rebuild_preds`.
fn lower_single_block_body(
    code: &FnCode,
    num_locals: Reg,
    num_regs: usize,
    aliased_locals: bool,
    mir: &mut MirFn,
) -> DominatorTree {
    let n = code.insns.len();
    let compact_raw = [RawBlock {
        start_pc: 0,
        body_end: n - 1,
        term_pc: Some(n - 1),
        succs: SmallVec::new(),
        preds: Vec::new(),
        exc_depth: 0,
        is_handler: false,
    }];

    let mut pinned = RegBits::empty(num_regs);
    for r in 0..num_locals {
        pinned.insert(r);
    }
    // Pin any temp register read before its first write in block 0 (matching
    // `compute_definitely_bound`'s exact single-block behavior; aliased-local
    // invalidation only affects `< num_locals` and never clears temp bits).
    if num_regs > num_locals as usize {
        let mut cur = RegBits::empty(num_regs);
        for insn in &code.insns[..n - 1] {
            visit_ssa_reads(insn, &code.descs, |r| {
                if r >= num_locals && !cur.contains(r) {
                    pinned.insert(r);
                }
            });
            if let Insn::DeleteLocal(r, _, _) = insn {
                cur.remove(*r);
            } else {
                visit_ssa_writes(insn, &code.descs, |w| {
                    if w >= num_locals {
                        cur.insert(w);
                    }
                });
            }
        }
        visit_ssa_reads(&code.insns[n - 1], &code.descs, |r| {
            if r >= num_locals && !cur.contains(r) {
                pinned.insert(r);
            }
        });
    }

    mir.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: Vec::new(),
        term: Terminator::Unreachable,
        term_lineno: 0,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });

    let analysis = SsaAnalysis {
        pinned,
        def_in: Vec::new(),
        def_blocks: Vec::new(),
        phi_regs: vec![Vec::new()],
        phi_vals: vec![Vec::new()],
        dom: single_block_dom(),
    };

    let mut renamer = SsaRenamer::new(
        &compact_raw,
        code,
        num_locals,
        num_regs,
        aliased_locals,
        &analysis,
        mir,
    );
    renamer.rename_block(0);
    analysis.dom
}

/// Populate the shared empty-function `MirBlock` (`Const(None); Return`) and
/// infer types.
fn populate_empty_mir(mir: &mut MirFn) {
    let v_none = mir.fresh_val();
    mir.blocks.push(MirBlock {
        id: BlockId(0),
        params: Vec::new(),
        instrs: vec![MirInst {
            def: Some(v_none),
            op: MirOp::Const(Value::none()),
            lineno: 0,
            col_span: (0, 0, 0, 0),
        }],
        term: Terminator::Return(v_none),
        term_lineno: 0,
        term_col_span: (0, 0, 0, 0),
        preds: Vec::new(),
        exc_depth: 0,
    });
    infer_mir_types(mir);
}

/// Lower a compiled [`FnCode`] into true SSA [`MirFn`] form.
pub fn lower_fncode_to_mir(code: &FnCode) -> MirFn {
    let num_locals = code.num_locals;
    let num_regs = (code.num_regs as usize).max(num_locals as usize);

    let mut mir = MirFn {
        qualname: code.qualname.clone(),
        filename: code.filename.clone(),
        first_lineno: code.first_lineno,
        blocks: Vec::new(),
        entry: BlockId(0),
        val_types: Vec::new(),
        next_val: 0,
        num_locals,
        num_iters: code.num_iters,
        consts: code.consts.clone(),
        names: code.names.clone(),
        descs: code.descs.clone(),
        cell_slots: code.cell_slots.clone(),
        own_cell_count: code.own_cell_count,
        fn_protos: code.fn_protos.clone(),
        free_var_candidates: code.free_var_candidates.clone(),
        is_generator: code.is_generator,
        is_coroutine: code.is_coroutine,
        is_class_method: code.is_class_method,
        is_function_scope: code.is_function_scope,
        is_nested: code.is_nested,
        is_inlined_comp: code.is_inlined_comp,
        comp_enclosing_locals: code.comp_enclosing_locals.clone(),
    };

    if code.insns.is_empty() {
        populate_empty_mir(&mut mir);
        return mir;
    }

    let (aliased_locals, straight_single) = scan_ssa_entry_flags(code);
    if straight_single {
        lower_single_block_body(code, num_locals, num_regs, aliased_locals, &mut mir);
        infer_mir_types(&mut mir);
        return mir;
    }

    let compact_raw = build_raw_cfg(&code.insns);
    let analysis = analyze_and_place_phis(
        &compact_raw,
        &code.insns,
        &code.descs,
        num_locals,
        num_regs,
        aliased_locals,
        &mut mir,
    );

    let mut renamer = SsaRenamer::new(
        &compact_raw,
        code,
        num_locals,
        num_regs,
        aliased_locals,
        &analysis,
        &mut mir,
    );
    renamer.rename_block(0);

    let pre_bridge_blocks = mir.blocks.len();
    insert_pinned_edge_bridges(
        &compact_raw,
        &code.insns,
        &code.descs,
        &analysis.pinned,
        &mut mir,
    );
    if mir.blocks.len() != pre_bridge_blocks {
        mir.rebuild_preds();
    }
    infer_mir_types(&mut mir);
    mir
}

/// Owned zero-clone SSA lowering: moves all heap-owning metadata fields out of
/// `code` into [`MirFn`] and returns the already-computed [`DominatorTree`]
/// whenever no pinned edge-bridge blocks were added (allowing downstream MIR
/// passes and bytecode lowering to skip redundant `DominatorTree::compute`).
pub(crate) fn lower_fncode_to_mir_owned_with_dom(
    mut code: FnCode,
) -> (MirFn, Option<DominatorTree>) {
    let num_locals = code.num_locals;
    let num_regs = (code.num_regs as usize).max(num_locals as usize);

    if code.insns.is_empty() {
        let mut mir = MirFn {
            qualname: code.qualname,
            filename: code.filename,
            first_lineno: code.first_lineno,
            blocks: Vec::new(),
            entry: BlockId(0),
            val_types: Vec::new(),
            next_val: 0,
            num_locals,
            num_iters: code.num_iters,
            consts: code.consts,
            names: code.names,
            descs: code.descs,
            cell_slots: code.cell_slots,
            own_cell_count: code.own_cell_count,
            fn_protos: code.fn_protos,
            free_var_candidates: code.free_var_candidates,
            is_generator: code.is_generator,
            is_coroutine: code.is_coroutine,
            is_class_method: code.is_class_method,
            is_function_scope: code.is_function_scope,
            is_nested: code.is_nested,
            is_inlined_comp: code.is_inlined_comp,
            comp_enclosing_locals: code.comp_enclosing_locals,
        };
        populate_empty_mir(&mut mir);
        return (mir, Some(single_block_dom()));
    }

    let (aliased_locals, straight_single) = scan_ssa_entry_flags(&code);

    // Move every metadata container that `SsaRenamer` never inspects directly
    // into `MirFn` (zero heap clones). `consts` and `descs` stay on `code`
    // while `SsaRenamer` borrows `&code`, then move into `mir` immediately
    // after renaming finishes.
    let mut mir = MirFn {
        qualname: code.qualname.clone(),
        filename: code.filename.clone(),
        first_lineno: code.first_lineno,
        blocks: Vec::new(),
        entry: BlockId(0),
        val_types: Vec::new(),
        next_val: 0,
        num_locals,
        num_iters: code.num_iters,
        consts: Vec::new(),
        names: std::mem::take(&mut code.names),
        descs: Vec::new(),
        cell_slots: std::mem::take(&mut code.cell_slots),
        own_cell_count: code.own_cell_count,
        fn_protos: std::mem::take(&mut code.fn_protos),
        free_var_candidates: std::mem::take(&mut code.free_var_candidates),
        is_generator: code.is_generator,
        is_coroutine: code.is_coroutine,
        is_class_method: code.is_class_method,
        is_function_scope: code.is_function_scope,
        is_nested: code.is_nested,
        is_inlined_comp: code.is_inlined_comp,
        comp_enclosing_locals: code.comp_enclosing_locals.take(),
    };

    let dom = if straight_single {
        Some(lower_single_block_body(
            &code,
            num_locals,
            num_regs,
            aliased_locals,
            &mut mir,
        ))
    } else {
        let compact_raw = build_raw_cfg(&code.insns);
        let analysis = analyze_and_place_phis(
            &compact_raw,
            &code.insns,
            &code.descs,
            num_locals,
            num_regs,
            aliased_locals,
            &mut mir,
        );

        let mut renamer = SsaRenamer::new(
            &compact_raw,
            &code,
            num_locals,
            num_regs,
            aliased_locals,
            &analysis,
            &mut mir,
        );
        renamer.rename_block(0);

        let pre_bridge_blocks = mir.blocks.len();
        insert_pinned_edge_bridges(
            &compact_raw,
            &code.insns,
            &code.descs,
            &analysis.pinned,
            &mut mir,
        );
        if mir.blocks.len() == pre_bridge_blocks {
            Some(analysis.dom)
        } else {
            mir.rebuild_preds();
            None
        }
    };

    mir.consts = code.consts;
    mir.descs = code.descs;
    infer_mir_types(&mut mir);
    (mir, dom)
}
