use std::cell::RefCell;
use std::rc::Rc;

use crate::bytecode::{FnCode, FnProto};
use crate::optimizer::constant_folding::{
    pass_cmpjump_fusion, pass_const_branch_elim, pass_dead_code, pass_thread_jumps,
};
use crate::optimizer::control_flow::{
    BytecodeCtx, BytecodeStream, EXC_NO_HANDLER, SourceLocs, build_exc_table_with_locs,
    fusion_has_dynamic_except_bail, insn_jump_off, pass_builtin_call_fusion, pass_concat_merge,
    pass_cross_jump, pass_dict_get_add_store_fusion, pass_rotate_for_loops, pass_type_is_fusion,
};
use crate::optimizer::effects::{is_late_stage_guard_insn, is_terminator};
use crate::optimizer::elimination::{pass_dead_store_elim, pass_pre};
use crate::optimizer::inlining::pass_inline_leaf_binop;
use crate::optimizer::loop_motion::{
    pass_exit_inline, pass_int_loop_version, pass_licm, pass_not_invert,
};
use crate::optimizer::propagation::{
    pass_compact_consts, pass_compact_descs, pass_copy_prop_tracked, pass_loop_inversion,
    pass_thread_loop_exit_backedges, pass_trivial_nop,
};

pub(super) fn optimize_fn_code(code: FnCode) -> FnCode {
    let mut ctx = BytecodeCtx::new();
    optimize_fn_code_with_ctx(code, &mut ctx)
}

pub(in crate::optimizer) fn optimize_fn_code_with_ctx(
    mut code: FnCode,
    ctx: &mut BytecodeCtx,
) -> FnCode {
    #[cfg(test)]
    let allow_jump_gate = !ctx.force_recompute;
    #[cfg(not(test))]
    let allow_jump_gate = true;

    // Recursively optimize nested function / class bodies first, reusing `ctx`
    // across all sibling and nested prototypes while invalidating per-function
    // CFG caches between functions so zero state leaks across scopes (#4239).
    let fn_protos: Vec<FnProto> = if code.fn_protos.is_empty() {
        Vec::new()
    } else {
        let out = std::mem::take(&mut code.fn_protos)
            .into_iter()
            .map(|mut proto| {
                let inner = Rc::try_unwrap(proto.code).unwrap_or_else(|rc| (*rc).clone());
                ctx.invalidate_cfg();
                proto.code = Rc::new(optimize_fn_code_with_ctx(inner, ctx));
                proto.refresh_trampoline_arity();
                proto
            })
            .collect();
        ctx.invalidate_cfg();
        out
    };

    // Already-optimized code (re-entering `optimize`, e.g. through exec of a
    // cached code object or the idempotence tests) contains late-stage guarded
    // opcodes that the early register-rewriting passes do not model — their
    // wildcard kill-set arms would silently miscompile around them (a
    // CallInlineBinOp writes its dst; copy propagation would keep stale copy
    // facts alive across it).  The pipeline is single-shot by design: return
    // the code unchanged instead of re-running any pass over it.
    if code.insns.iter().any(is_late_stage_guard_insn) {
        let out = FnCode { fn_protos, ..code };
        #[cfg(debug_assertions)]
        if let Err(err) = crate::bytecode::validate::validate_bytecode_invariants(&out) {
            panic!(
                "bytecode invariant violation in {} ({}): {err}",
                out.qualname, out.filename
            );
        }
        return out;
    }

    // Preserve precomputed `global_cache_interest_masks` across MIR lowering
    // (`names` is immutable throughout MIR and the bytecode optimizer).
    let prev_global_cache_interest_masks = std::mem::take(&mut code.global_cache_interest_masks);

    // Re-attach optimized nested prototypes and run the owned zero-clone SSA
    // MIR-to-stream pipeline (SSA construction -> verify -> SSA passes
    // including pure str-method folding & constant tuple folding -> verify ->
    // dense stream handoff without intermediate LinenoTable/ColTable encoding
    // or double metadata clones; issues #457, #4198, #4239).
    let lowered = crate::mir::optimize_fncode_via_mir_to_stream(FnCode { fn_protos, ..code });
    let fn_protos = lowered.fn_protos;
    let num_locals = lowered.num_locals;
    let mut num_regs = lowered.num_regs;
    let mut consts = lowered.consts;
    let names = lowered.names;
    let mut descs = lowered.descs;
    let mut stream = BytecodeStream {
        insns: lowered.insns,
        locs: SourceLocs {
            linenos: lowered.linenos,
            cols: lowered.cols,
        },
    };
    stream.debug_assert_aligned();
    ctx.invalidate_cfg();

    // Single zero-allocation scan to classify straight-line streams with zero
    // jumps (including zero `Jump*`, `CmpJump*`, `ForIter*`, `SetupExcept`,
    // `MatchExcept*`) so purely jump/loop/multi-block/exception passes skip
    // without touching `BytecodeCtx` (#4239).
    let (has_any_jump, has_early_term) = {
        let n = stream.insns.len();
        let mut jump = false;
        let mut early_term = false;
        for (pc, insn) in stream.insns.iter().enumerate() {
            if insn_jump_off(insn).is_some() {
                jump = true;
            }
            if pc + 1 < n && is_terminator(insn) {
                early_term = true;
            }
            if jump && early_term {
                break;
            }
        }
        (jump, early_term)
    };
    let run_jump_passes = !allow_jump_gate || has_any_jump;
    let run_multi_block_passes = run_jump_passes || has_early_term;

    // Python function bindings and frames are observable through live namespace
    // aliases and re-entrant protocols. Keep calls explicit unless a future
    // guarded optimizer carries binding identity and frame-observability facts.
    if run_jump_passes {
        stream.insns = pass_thread_jumps(stream.insns);
        ctx.invalidate_cfg();
        stream.debug_assert_aligned();
        stream.insns = pass_cmpjump_fusion(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_cmpjump_fusion#1");
        stream.insns = pass_not_invert(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_not_invert");
        // Run cmpjump fusion again: `pass_not_invert` can expose new
        // `BinOp + Cond-Jump` pairs (e.g. when an outer `not` was stripped from
        // `not (a == b)`, leaving `BinOp(Eq) + JumpIfTrue` ready to fuse into
        // `CmpJumpIfTrue`).
        stream.insns = pass_cmpjump_fusion(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_cmpjump_fusion#2");
        // Run lightweight constant-branch elimination AFTER cmpjump fusion and
        // not-inversion so `LoadConst + CmpJumpIf*Const` and `LoadConst + JumpIf*`
        // exposed by `pass_not_invert` / `pass_cmpjump_fusion` fold away cleanly.
        stream.insns = pass_const_branch_elim(stream.insns, &mut stream.locs, &consts, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_const_branch_elim");
    }
    stream.insns = pass_concat_merge(
        stream.insns,
        &mut stream.locs,
        &descs,
        num_locals,
        &mut num_regs,
        &consts,
        ctx,
    );
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_concat_merge");
    if run_jump_passes {
        stream.insns = pass_exit_inline(stream.insns, &mut stream.locs, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_exit_inline");
        stream.insns = pass_licm(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_licm");
        stream.insns = pass_pre(
            stream.insns,
            &mut stream.locs,
            &descs,
            &consts,
            num_locals,
            &mut num_regs,
            ctx,
        );
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_pre");
    }
    if run_multi_block_passes {
        stream.insns = pass_dead_code(stream.insns, &mut stream.locs, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_dead_code");
    }
    // Single cascading fixpoint DSE invocation removes multi-hop dead store
    // chains in one pass (issue #4198).
    stream.insns = pass_dead_store_elim(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_dead_store_elim#1");
    // Keep every module-global synchronization at its original program point.
    // An opcode does not need to be an explicit Call to re-enter Python:
    // BinOp/Cmp/GetAttr/SetItem and protocol dispatch can invoke user dunders
    // that expose or read globals while the loop is still running. Deferring a
    // SyncModuleGlobal across any such opcode makes the live namespace stale.
    // A future replacement must be driven by shared, proven-non-reentrant
    // opcode/type facts rather than a call-opcode blacklist.
    // Tail-merging preserves each raising site's exception region, source
    // line, and PEP 657 caret span directly via `stream.locs`.
    let cross_jump_changed = if run_multi_block_passes {
        let pre_cj_len = stream.insns.len();
        stream.insns = pass_cross_jump(stream.insns, &mut stream.locs, ctx);
        let changed = stream.insns.len() != pre_cj_len;
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_cross_jump");
        changed
    } else {
        false
    };
    let (cp_insns, copy_prop_changed) =
        pass_copy_prop_tracked(stream.insns, &mut descs, num_locals, ctx);
    stream.insns = cp_insns;
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_copy_prop");
    if cross_jump_changed || copy_prop_changed {
        stream.insns =
            pass_dead_store_elim(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_dead_store_elim#2");
    }
    if run_jump_passes {
        // Close `while True:` loops with a top or bottom `break` test with a single
        // conditional back-edge so they match the inverted-loop shape (#3676).
        stream.insns = pass_thread_loop_exit_backedges(stream.insns, &mut stream.locs, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_thread_loop_exit_backedges");
        stream.insns = pass_loop_inversion(stream.insns, &mut stream.locs, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_loop_inversion");
    }
    let pre_nop_len = stream.insns.len();
    stream.insns = pass_trivial_nop(stream.insns, &mut stream.locs);
    if stream.insns.len() != pre_nop_len {
        ctx.invalidate_cfg();
    }
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_trivial_nop");
    // Guarded leaf-call inlining precedes loop versioning: its guard opcode
    // is not in the versioning whitelist, so a loop containing a call site
    // simply keeps its original form.
    let pre_inline_len = stream.insns.len();
    stream.insns = pass_inline_leaf_binop(stream.insns, &mut stream.locs, &mut descs, &fn_protos);
    if stream.insns.len() != pre_inline_len {
        ctx.invalidate_cfg();
    }
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_inline_leaf_binop");
    if run_jump_passes {
        let versioned = pass_int_loop_version(
            stream.insns,
            &mut stream.locs,
            &mut descs,
            &mut consts,
            &names,
            num_locals,
            &mut num_regs,
            ctx,
        );
        stream.insns = versioned.insns;
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_int_loop_version");
    }

    // Zero-cost exception handling (CPython 3.11): build the per-pc handler
    // table from the balanced SetupExcept/PopExcept structure and strip those
    // two block-setup instructions from the stream in lockstep with `locs`.
    // On the (never-observed) bail path the stream is handed back unchanged
    // with an empty table, and the VM falls back to the dynamic
    // SetupExcept/PopExcept handler stack — always correct, never wrong.
    let (mut exc_table, has_exc_handlers) = if run_jump_passes {
        let (insns, exc_table) = build_exc_table_with_locs(stream.insns, &mut stream.locs, ctx);
        stream.insns = insns;
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "build_exc_table_with_locs");
        let has_handlers = exc_table.iter().any(|&target| target != EXC_NO_HANDLER)
            || ctx.has_setup_except(&stream.insns);
        (exc_table, has_handlers)
    } else {
        (Vec::new(), false)
    };

    // Fuse `type(arg) is T` / `type(arg) is not T` global checks (#4154) right
    // after exception-table construction and before `for` loop rotation so
    // enclosing loops still rotate cleanly to `ForIterBack`.
    stream.insns = pass_type_is_fusion(
        stream.insns,
        &mut stream.locs,
        &descs,
        &names,
        num_locals,
        &mut exc_table,
        ctx,
    );
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_type_is_fusion");
    // Fuse global unary builtin calls (`abs`, `len`, `id`, `bool`, `ord`,
    // `chr`, `str`, `set`) and `isinstance(x, T0)` / `isinstance(x, (T0, T1))`
    // (#4163, #4210) right after `pass_type_is_fusion` and before `for` loop
    // rotation.
    stream.insns = pass_builtin_call_fusion(
        stream.insns,
        &mut stream.locs,
        &mut descs,
        &names,
        num_locals,
        &mut exc_table,
        ctx,
    );
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_builtin_call_fusion");
    // Fuse `d[k] = d.get(k, default) + delta` (#4210) right after
    // `pass_builtin_call_fusion` and before `for` loop rotation.
    stream.insns = pass_dict_get_add_store_fusion(
        stream.insns,
        &mut stream.locs,
        &mut descs,
        &names,
        num_locals,
        &mut exc_table,
        ctx,
    );
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_dict_get_add_store_fusion");
    // Rotate `for` loops last (#3680): the 1:1 back-edge rewrite needs the
    // final exception table and source tables, and no shape pass after this
    // point models `ForIterBack`.
    if run_jump_passes
        && ctx.has_uncond_back_edge(&stream.insns)
        && !fusion_has_dynamic_except_bail(&stream.insns, &exc_table, ctx)
    {
        pass_rotate_for_loops(
            &mut stream.insns,
            &exc_table,
            &mut stream.locs.linenos,
            &mut stream.locs.cols,
        );
    }
    stream.debug_assert_aligned();
    let (insns, mut descs) = pass_compact_descs(stream.insns, descs);
    let (insns, mut consts) = pass_compact_consts(insns, &mut descs, consts);
    crate::bytecode::intern_const_pool(&mut consts);

    let global_cache_interest_masks = if prev_global_cache_interest_masks.len() == names.len() {
        prev_global_cache_interest_masks
    } else {
        names
            .iter()
            .map(|name| crate::bytecode::global_cache_interest_mask(name))
            .collect()
    };
    let out = FnCode {
        insns,
        descs,
        filename: lowered.filename,
        qualname: lowered.qualname,
        lineno_table: crate::bytecode::LinenoTable::from_dense(&stream.locs.linenos),
        col_table: crate::bytecode::ColTable::from_dense(&stream.locs.cols),
        first_lineno: lowered.first_lineno,
        consts,
        names,
        num_regs,
        num_iters: lowered.num_iters,
        num_locals,
        fn_protos,
        cell_slots: lowered.cell_slots,
        own_cell_count: lowered.own_cell_count,
        free_var_candidates: lowered.free_var_candidates,
        is_generator: lowered.is_generator,
        is_coroutine: lowered.is_coroutine,
        is_class_method: lowered.is_class_method,
        is_function_scope: lowered.is_function_scope,
        is_nested: lowered.is_nested,
        is_inlined_comp: lowered.is_inlined_comp,
        comp_enclosing_locals: lowered.comp_enclosing_locals,
        attr_cache: RefCell::new(crate::bytecode::SiteCache::new()),
        global_cache: RefCell::new(Vec::new()),
        global_store_cache: RefCell::new(Vec::new()),
        global_cache_interest_masks,
        binop_cache: RefCell::new(Vec::new()),
        kwcall_cache: RefCell::new(crate::bytecode::SparsePcCache::new()),
        fmt_spec_cache: RefCell::new(crate::bytecode::SparsePcCache::new()),
        call_builtin_cache: RefCell::new(crate::bytecode::SiteCache::new()),
        builtin_method_cache: RefCell::new(crate::bytecode::SiteCache::new()),
        user_dunder_cache: RefCell::new(crate::bytecode::SiteCache::new()),
        super_method_cache: RefCell::new(crate::bytecode::SparsePcCache::new()),
        cached_code_object: RefCell::new(None),
        exc_table,
        has_exc_handlers,
        dead_temps: Default::default(),
    };
    #[cfg(debug_assertions)]
    if let Err(err) = crate::bytecode::validate::validate_bytecode_invariants(&out) {
        panic!(
            "bytecode invariant violation in {} ({}): {err}",
            out.qualname, out.filename
        );
    }
    out
}
