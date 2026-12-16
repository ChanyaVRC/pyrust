fn optimize_fn_code(code: FnCode) -> FnCode {
    // Recursively optimize nested function / class bodies first.
    let fn_protos: Vec<FnProto> = code
        .fn_protos
        .into_iter()
        .map(|mut proto| {
            let inner = Rc::try_unwrap(proto.code).unwrap_or_else(|rc| (*rc).clone());
            proto.code = Rc::new(optimize_fn_code(inner));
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
    let original_insns = code.insns.clone();
    let original_linenos = code.lineno_table.to_dense(original_insns.len());
    let original_cols = code.col_table.to_dense(original_insns.len());
    // Python function bindings and frames are observable through live namespace
    // aliases and re-entrant protocols. Keep calls explicit unless a future
    // guarded optimizer carries binding identity and frame-observability facts.
    let insns = code.insns;
    let insns = pass_thread_jumps(insns);
    let insns = pass_binop_const_fusion(insns, &descs, num_locals);
    let insns = pass_fold_const_tuple(insns, &descs, num_locals, &mut consts);
    let insns = pass_str_method_const_fold(insns, &descs, &mut consts, &names, num_locals);
    let insns = pass_cmpjump_fusion(insns, &descs, num_locals);
    let insns = pass_not_invert(insns, &descs, num_locals);
    // Run cmpjump fusion again: `pass_not_invert` can expose new
    // `BinOp + Cond-Jump` pairs (e.g. when an outer `not` was stripped from
    // `not (a == b)`, leaving `BinOp(Eq) + JumpIfTrue` ready to fuse into
    // `CmpJumpIfTrue`).
    let insns = pass_cmpjump_fusion(insns, &descs, num_locals);
    // Run lightweight constant-branch elimination AFTER cmpjump fusion and
    // not-inversion so `LoadConst + CmpJumpIf*Const` produced by
    // `pass_str_method_const_fold` + `pass_cmpjump_fusion` (e.g.
    // `assert "Hi".casefold() == "hi"`) and `LoadConst + JumpIf*` exposed by
    // `pass_not_invert` both fold away cleanly.
    let insns = pass_const_branch_elim(insns, &consts);
    let insns = pass_const_reg_prop(insns, &descs, num_locals, &consts);
    let insns = pass_concat_merge(insns, &descs, num_locals, &mut num_regs, &consts);
    let insns = pass_exit_inline(insns);
    let insns = pass_licm(insns, &descs, num_locals);
    let insns = pass_pre(insns, &descs, &consts, num_locals, &mut num_regs);
    let insns = pass_dead_code(insns);
    let insns = pass_dead_store_elim(insns, &descs, num_locals);
    // Second run catches argument-prep moves that became dead after the first
    // pass removed their consuming dead store (store-chain cascade).
    let insns = pass_dead_store_elim(insns, &descs, num_locals);
    // Keep every module-global synchronization at its original program point.
    // An opcode does not need to be an explicit Call to re-enter Python:
    // BinOp/Cmp/GetAttr/SetItem and protocol dispatch can invoke user dunders
    // that expose or read globals while the loop is still running. Deferring a
    // SyncModuleGlobal across any such opcode makes the live namespace stale.
    // A future replacement must be driven by shared, proven-non-reentrant
    // opcode/type facts rather than a call-opcode blacklist.
    // Tail-merging must preserve each raising site's exception region, source
    // line, and PEP 657 caret span.  Skip both the pre-cross-jump Patience-LCS
    // source remap and `pass_cross_jump` whenever fewer than two terminators
    // exist (single-return functions and straight-line modules).
    let insns = if cross_jump_has_candidates(&insns) {
        let (pre_cj_linenos, pre_cj_cols) =
            remap_lineno_and_col_tables(&original_insns, &original_linenos, &original_cols, &insns);
        pass_cross_jump(insns, &pre_cj_linenos, &pre_cj_cols)
    } else {
        insns
    };
    let insns = pass_copy_prop(insns, &mut descs, num_locals);
    let insns = pass_dead_store_elim(insns, &descs, num_locals);
    // Close `while True:` loops with a top or bottom `break` test with a single
    // conditional back-edge so they match the inverted-loop shape (#3676).
    let insns = pass_thread_loop_exit_backedges(insns);
    let insns = pass_loop_inversion(insns);
    let insns = pass_trivial_nop(insns);
    // Runs last among the shape passes: the guarded out-of-line loop copies it
    // appends introduce `JumpIfNotInt` / `CountCmpJump*`, which downstream
    // shape passes do not model.  Only `build_exc_table`, the source-table
    // remap (the appended copies cannot raise), and `pass_compact_consts`
    // (which they carry no const slots through) run after it.
    // Guarded leaf-call inlining precedes loop versioning: its guard opcode
    // is not in the versioning whitelist, so a loop containing a call site
    // simply keeps its original form.
    let insns = pass_inline_leaf_binop(insns, &mut descs, &fn_protos);
    let versioned = pass_int_loop_version(
        insns,
        &mut descs,
        &mut consts,
        &names,
        num_locals,
        &mut num_regs,
    );
    let insns = versioned.insns;
    let source_prefix_len = versioned.source_prefix_len;

    // Remap line numbers BEFORE compacting constants.  `pass_compact_consts`
    // reindexes constant-pool slots, which mutates the `idx` field of every
    // `LoadConst`/`BinOpConst`/etc.  `remap_linenos` matches new instructions to
    // the (un-reindexed) original stream by structural equality, so running it on
    // the post-compaction stream lets a reindexed constant spuriously match an
    // unrelated original instruction that happened to use the same raw index.
    // That false match advances the greedy scan cursor past the correct
    // occurrence, so a later raising instruction (e.g. a division that overflows)
    // inherits the wrong line number — attributing an exception to a later
    // statement than the one that actually raised (issue #1962).
    //
    // `pass_compact_consts` is a 1:1 instruction-count- and order-preserving
    // transformation, so the line numbers computed against the pre-compaction
    // stream apply unchanged to the post-compaction stream.
    // Zero-cost exception handling (CPython 3.11): build the per-pc handler
    // table from the balanced SetupExcept/PopExcept structure and strip those
    // two block-setup instructions from the stream.  Runs before the lineno
    // remap so the (post-strip) instruction stream is the one line numbers are
    // computed against.  On the (never-observed) bail path the stream is handed
    // back unchanged with an empty table, and the VM falls back to the dynamic
    // SetupExcept/PopExcept handler stack — always correct, never wrong.
    let (insns, mut exc_table, source_prefix_len) =
        build_exc_table_with_source_prefix(insns, source_prefix_len);
    let has_exc_handlers = has_exception_handlers(&insns, &exc_table);

    // Remap line numbers and PEP 657 caret anchors (#2426) in one shared scan.
    // `pass_compact_descs` and `pass_compact_consts` below are 1:1
    // order-preserving, so both tables computed against the pre-compaction
    // stream apply unchanged after them.
    let (mut lineno_table, mut col_table) = remap_lineno_and_col_tables_with_source_prefix(
        &original_insns,
        &original_linenos,
        &original_cols,
        &insns,
        source_prefix_len,
    );
    // Fuse `type(arg) is T` / `type(arg) is not T` global checks (#4154) right
    // after source/exception tables are finalized and before `for` loop
    // rotation so enclosing loops still rotate cleanly to `ForIterBack`.
    let insns = pass_type_is_fusion(
        insns,
        &descs,
        &names,
        num_locals,
        &mut exc_table,
        &mut lineno_table,
        &mut col_table,
    );
    // Fuse global unary builtin calls (`abs`, `len`, `id`, `bool`, `ord`,
    // `chr`, `str`) and `isinstance(x, T0)` / `isinstance(x, (T0, T1))` (#4163)
    // right after `pass_type_is_fusion` and before `for` loop rotation.
    let mut insns = pass_builtin_call_fusion(
        insns,
        &descs,
        &names,
        num_locals,
        &mut exc_table,
        &mut lineno_table,
        &mut col_table,
    );
    // Rotate `for` loops last (#3680): the 1:1 back-edge rewrite needs the
    // final exception table and source tables, and no shape pass after this
    // point models `ForIterBack`.
    pass_rotate_for_loops(&mut insns, &exc_table, &mut lineno_table, &mut col_table);
    let (insns, mut descs) = pass_compact_descs(insns, descs);
    let (insns, mut consts) = pass_compact_consts(insns, &mut descs, consts);
    crate::bytecode::intern_const_pool(&mut consts);

    let global_cache_interest_masks = code.global_cache_interest_masks;
    let out = FnCode {
        insns,
        descs,
        filename: code.filename,
        qualname: code.qualname,
        lineno_table: crate::bytecode::LinenoTable::from_dense(&lineno_table),
        col_table: crate::bytecode::ColTable::from_dense(&col_table),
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
