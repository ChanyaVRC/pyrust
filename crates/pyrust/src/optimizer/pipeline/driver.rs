use std::cell::RefCell;
use std::rc::Rc;

use crate::bytecode::{FnCode, FnProto};
use crate::optimizer::constant_folding::{
    pass_binop_const_fusion, pass_cmpjump_fusion, pass_const_branch_elim, pass_dead_code,
    pass_fold_const_tuple, pass_str_method_const_fold, pass_thread_jumps,
};
use crate::optimizer::control_flow::{
    BytecodeCtx, BytecodeStream, EXC_NO_HANDLER, build_exc_table_with_locs,
    fusion_has_dynamic_except_bail, pass_builtin_call_fusion, pass_concat_merge, pass_cross_jump,
    pass_rotate_for_loops, pass_type_is_fusion,
};
use crate::optimizer::effects::is_late_stage_guard_insn;
use crate::optimizer::elimination::{pass_dead_store_elim, pass_pre};
use crate::optimizer::inlining::pass_inline_leaf_binop;
use crate::optimizer::loop_motion::{
    pass_exit_inline, pass_int_loop_version, pass_licm, pass_not_invert,
};
use crate::optimizer::propagation::{
    pass_compact_consts, pass_compact_descs, pass_copy_prop_tracked, pass_loop_inversion,
    pass_thread_loop_exit_backedges, pass_trivial_nop,
};
use crate::optimizer::register_analysis::pass_const_reg_prop;

pub(super) fn optimize_fn_code(code: FnCode) -> FnCode {
    let mut ctx = BytecodeCtx::new();
    optimize_fn_code_with_ctx(code, &mut ctx)
}

pub(in crate::optimizer) fn optimize_fn_code_with_ctx(
    code: FnCode,
    ctx: &mut BytecodeCtx,
) -> FnCode {
    #[cfg(test)]
    let force_recompute = ctx.force_recompute;

    // Recursively optimize nested function / class bodies first.
    let fn_protos: Vec<FnProto> = code
        .fn_protos
        .into_iter()
        .map(|mut proto| {
            let inner = Rc::try_unwrap(proto.code).unwrap_or_else(|rc| (*rc).clone());
            #[cfg(test)]
            let mut child_ctx = if force_recompute {
                BytecodeCtx::new_uncached()
            } else {
                BytecodeCtx::new()
            };
            #[cfg(not(test))]
            let mut child_ctx = BytecodeCtx::new();
            proto.code = Rc::new(optimize_fn_code_with_ctx(inner, &mut child_ctx));
            proto.refresh_trampoline_arity();
            proto
        })
        .collect();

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
    // Re-attach optimized nested prototypes and run the SSA MIR pipeline
    // (SSA construction -> verify -> 8 SSA passes -> verify -> register bytecode)
    // before the late-stage bytecode fusion/versioning backend (issue #457).
    let code = crate::mir::optimize_fncode_via_mir(FnCode { fn_protos, ..code });
    let fn_protos = code.fn_protos;
    let num_locals = code.num_locals;
    let mut num_regs = code.num_regs;
    let mut consts = code.consts;
    let names = code.names;
    let mut descs = code.descs;
    let mut stream = BytecodeStream::from_fn_code(code.insns, &code.lineno_table, &code.col_table);
    stream.debug_assert_aligned();
    // Python function bindings and frames are observable through live namespace
    // aliases and re-entrant protocols. Keep calls explicit unless a future
    // guarded optimizer carries binding identity and frame-observability facts.
    stream.insns = pass_thread_jumps(stream.insns);
    ctx.invalidate_cfg();
    stream.debug_assert_aligned();
    stream.insns = pass_binop_const_fusion(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_binop_const_fusion");
    stream.insns = pass_fold_const_tuple(
        stream.insns,
        &mut stream.locs,
        &descs,
        num_locals,
        &mut consts,
        ctx,
    );
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_fold_const_tuple");
    stream.insns = pass_str_method_const_fold(
        stream.insns,
        &mut stream.locs,
        &descs,
        &mut consts,
        &names,
        num_locals,
        ctx,
    );
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_str_method_const_fold");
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
    // not-inversion so `LoadConst + CmpJumpIf*Const` produced by
    // `pass_str_method_const_fold` + `pass_cmpjump_fusion` (e.g.
    // `assert "Hi".casefold() == "hi"`) and `LoadConst + JumpIf*` exposed by
    // `pass_not_invert` both fold away cleanly.
    stream.insns = pass_const_branch_elim(stream.insns, &mut stream.locs, &consts, ctx);
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_const_branch_elim");
    let pre_const_prop_len = stream.insns.len();
    stream.insns = pass_const_reg_prop(stream.insns, &mut stream.locs, &descs, num_locals, &consts);
    if stream.insns.len() != pre_const_prop_len {
        ctx.invalidate_cfg();
    }
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_const_reg_prop");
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
    stream.insns = pass_dead_code(stream.insns, &mut stream.locs, ctx);
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_dead_code");
    let pre_dse1_len = stream.insns.len();
    stream.insns = pass_dead_store_elim(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
    let dse1_changed = stream.insns.len() != pre_dse1_len;
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_dead_store_elim#1");
    // Second run catches argument-prep moves that became dead after the first
    // pass removed their consuming dead store (store-chain cascade).  When the
    // first run removed nothing, DSE is already at a fixed point.
    let dse_at_fixed_point = if dse1_changed {
        let pre_dse2_len = stream.insns.len();
        stream.insns =
            pass_dead_store_elim(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_dead_store_elim#2");
        stream.insns.len() == pre_dse2_len
    } else {
        true
    };
    // Keep every module-global synchronization at its original program point.
    // An opcode does not need to be an explicit Call to re-enter Python:
    // BinOp/Cmp/GetAttr/SetItem and protocol dispatch can invoke user dunders
    // that expose or read globals while the loop is still running. Deferring a
    // SyncModuleGlobal across any such opcode makes the live namespace stale.
    // A future replacement must be driven by shared, proven-non-reentrant
    // opcode/type facts rather than a call-opcode blacklist.
    // Tail-merging preserves each raising site's exception region, source
    // line, and PEP 657 caret span directly via `stream.locs`.
    let pre_cj_len = stream.insns.len();
    stream.insns = pass_cross_jump(stream.insns, &mut stream.locs, ctx);
    let cross_jump_changed = stream.insns.len() != pre_cj_len;
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_cross_jump");
    let (cp_insns, copy_prop_changed) =
        pass_copy_prop_tracked(stream.insns, &mut descs, num_locals, ctx);
    stream.insns = cp_insns;
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_copy_prop");
    if !(dse_at_fixed_point && !cross_jump_changed && !copy_prop_changed) {
        stream.insns =
            pass_dead_store_elim(stream.insns, &mut stream.locs, &descs, num_locals, ctx);
        stream.debug_assert_aligned();
        ctx.debug_assert_consistent(&stream.insns, "pass_dead_store_elim#3");
    }
    // Close `while True:` loops with a top or bottom `break` test with a single
    // conditional back-edge so they match the inverted-loop shape (#3676).
    stream.insns = pass_thread_loop_exit_backedges(stream.insns, &mut stream.locs, ctx);
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_thread_loop_exit_backedges");
    stream.insns = pass_loop_inversion(stream.insns, &mut stream.locs, ctx);
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_loop_inversion");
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

    // Zero-cost exception handling (CPython 3.11): build the per-pc handler
    // table from the balanced SetupExcept/PopExcept structure and strip those
    // two block-setup instructions from the stream in lockstep with `locs`.
    // On the (never-observed) bail path the stream is handed back unchanged
    // with an empty table, and the VM falls back to the dynamic
    // SetupExcept/PopExcept handler stack — always correct, never wrong.
    let (insns, mut exc_table) = build_exc_table_with_locs(stream.insns, &mut stream.locs, ctx);
    stream.insns = insns;
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "build_exc_table_with_locs");
    let has_exc_handlers = exc_table.iter().any(|&target| target != EXC_NO_HANDLER)
        || ctx.has_setup_except(&stream.insns);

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
    // `chr`, `str`) and `isinstance(x, T0)` / `isinstance(x, (T0, T1))` (#4163)
    // right after `pass_type_is_fusion` and before `for` loop rotation.
    stream.insns = pass_builtin_call_fusion(
        stream.insns,
        &mut stream.locs,
        &descs,
        &names,
        num_locals,
        &mut exc_table,
        ctx,
    );
    stream.debug_assert_aligned();
    ctx.debug_assert_consistent(&stream.insns, "pass_builtin_call_fusion");
    // Rotate `for` loops last (#3680): the 1:1 back-edge rewrite needs the
    // final exception table and source tables, and no shape pass after this
    // point models `ForIterBack`.
    if ctx.has_uncond_back_edge(&stream.insns)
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

    let global_cache_interest_masks = code.global_cache_interest_masks;
    let out = FnCode {
        insns,
        descs,
        filename: code.filename,
        qualname: code.qualname,
        lineno_table: crate::bytecode::LinenoTable::from_dense(&stream.locs.linenos),
        col_table: crate::bytecode::ColTable::from_dense(&stream.locs.cols),
        first_lineno: code.first_lineno,
        consts,
        names,
        num_regs,
        num_iters: code.num_iters,
        num_locals,
        fn_protos,
        cell_slots: code.cell_slots,
        own_cell_count: code.own_cell_count,
        free_var_candidates: code.free_var_candidates,
        is_generator: code.is_generator,
        is_coroutine: code.is_coroutine,
        is_class_method: code.is_class_method,
        is_function_scope: code.is_function_scope,
        is_nested: code.is_nested,
        is_inlined_comp: code.is_inlined_comp,
        comp_enclosing_locals: code.comp_enclosing_locals,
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
