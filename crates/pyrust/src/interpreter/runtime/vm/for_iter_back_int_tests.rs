// Tests for the fused `ForIterBackInt` back-edge (#3726).  Python-visible
// behaviour is pinned by the parity fixture
// `tests/cases/optimizer/test_for_iter_back_int_fused_3726.py`; these tests
// drive hand-built bytecode so they can pin what the fixture cannot reach:
// the trace/profile fallback onto the guard, the side-exit register state,
// and the extra `guard + 1` successor the dead-temporary safepoint CFG needs.

#[cfg(test)]
mod for_iter_back_int_tests {
    use super::{RegSlice, VM_HOOK_PROFILE, Value};
    use crate::bytecode::{FnCode, Insn};
    use crate::interpreter::Interpreter;

    /// The rotated loop shape the optimizer produces, entered straight at its
    /// bottom back-edge so every element is stepped by `ForIterBackInt`:
    ///
    /// ```text
    /// 0: LoadNone(2)                 r2 = None   (last fast-path element)
    /// 1: GetIter(0, 0)               iter#0 = iter(r0)
    /// 2: Jump(->6)                   enter at the back-edge
    /// 3: ForIter(1, 0, ->7)          header (only re-dispatched, never run)
    /// 4: JumpIfNotInt(1, ->8)        body-start int guard
    /// 5: Move(2, 1)                  body: r2 = r1
    /// 6: ForIterBackInt(1, 0, ->4)   guard 4 / skip to 5 / exit 7
    /// 7: Return(2)                   exhausted: the last fast-path element
    /// 8: Return(1)                   side exit: the element left in r1
    /// ```
    fn fused_loop_code() -> FnCode {
        let mut code = empty_code(vec![
            Insn::LoadNone(2),
            Insn::GetIter(0, 0),
            Insn::Jump(3),
            Insn::ForIter(1, 0, 3),
            Insn::JumpIfNotInt(1, 3),
            Insn::Move(2, 1),
            Insn::ForIterBackInt(1, 0, -3),
            Insn::Return(2),
            Insn::Return(1),
        ]);
        code.num_regs = 3;
        code.num_locals = 3;
        code.num_iters = 1;
        code
    }

    fn empty_code(insns: Vec<Insn>) -> FnCode {
        FnCode {
            insns,
            descs: Vec::new(),
            filename: std::sync::Arc::from("<unknown>"),
            qualname: std::sync::Arc::from("<module>"),
            lineno_table: crate::bytecode::LinenoTable::empty(),
            col_table: crate::bytecode::ColTable::empty(),
            first_lineno: 0,
            consts: vec![],
            names: vec![],
            num_regs: 0,
            num_iters: 0,
            num_locals: 0,
            fn_protos: vec![],
            cell_slots: smallvec::smallvec![],
            own_cell_count: 0,
            free_var_candidates: std::cell::OnceCell::new(),
            is_generator: false,
            is_coroutine: false,
            is_class_method: false,
            is_function_scope: false,
            is_nested: false,
            is_inlined_comp: false,
            comp_enclosing_locals: None,
            attr_cache: std::cell::RefCell::new(crate::bytecode::SiteCache::new()),
            global_cache: std::cell::RefCell::new(Vec::new()),
            global_store_cache: std::cell::RefCell::new(Vec::new()),
            global_cache_interest_masks: Vec::new(),
            binop_cache: std::cell::RefCell::new(Vec::new()),
            kwcall_cache: std::cell::RefCell::new(crate::bytecode::SparsePcCache::new()),
            fmt_spec_cache: std::cell::RefCell::new(crate::bytecode::SparsePcCache::new()),
            call_builtin_cache: std::cell::RefCell::new(crate::bytecode::SiteCache::new()),
            builtin_method_cache: std::cell::RefCell::new(crate::bytecode::SiteCache::new()),
            user_dunder_cache: std::cell::RefCell::new(crate::bytecode::SiteCache::new()),
            super_method_cache: std::cell::RefCell::new(crate::bytecode::SparsePcCache::new()),
            cached_code_object: std::cell::RefCell::new(None),
            exc_table: Vec::new(),
            has_exc_handlers: false,
            dead_temps: Default::default(),
        }
    }

    fn run_fused_loop(iterable: Value, hooks: u8) -> Value {
        let code = fused_loop_code();
        let mut interp = Interpreter::default();
        interp.vm_hooks_flags = hooks;
        let mut regs: Vec<Value> = vec![iterable, Value::unset(), Value::unset()];
        // SAFETY (test): `regs` outlives the call and no frame view aliases it.
        let regs_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        let result = interp.run_bytecode(&code, regs_slice);
        interp.vm_hooks_flags = 0;
        result.expect("the fused loop runs without raising")
    }

    fn big() -> Value {
        Value::bigint(pyrust_core::PyBigInt::from(i64::MAX) * 4)
    }

    #[test]
    fn int_elements_skip_the_guard_until_exhaustion() {
        let ints = vec![Value::int(1), Value::int(2), Value::int(3)];
        assert_eq!(run_fused_loop(Value::list(ints.clone()), 0), Value::int(3));
        assert_eq!(run_fused_loop(Value::tuple(ints), 0), Value::int(3));
        // Boxed machine ints (`Opaque::PyInt64`) pass the guard as well.
        let boxed = Value::int(1 << 50);
        assert_eq!(
            run_fused_loop(Value::list(vec![Value::int(7), boxed.clone()]), 0),
            boxed
        );
        // Zero trips: the back-edge falls straight through to the exit.
        assert_eq!(run_fused_loop(Value::list(Vec::new()), 0), Value::none());
    }

    #[test]
    fn a_non_int_element_side_exits_through_the_guard_with_dst_stored() {
        for odd in [
            Value::bool_(true),
            Value::float(2.5),
            Value::string("x"),
            Value::none(),
            big(),
        ] {
            let xs = Value::list(vec![Value::int(1), odd.clone(), Value::int(3)]);
            assert_eq!(
                run_fused_loop(xs, 0),
                odd,
                "the side exit must leave the element in dst"
            );
        }
        // The very first element is stepped by the back-edge here, too.
        assert_eq!(
            run_fused_loop(Value::list(vec![Value::bool_(false)]), 0),
            Value::bool_(false)
        );
    }

    #[test]
    fn an_armed_profile_hook_lands_every_element_on_the_guard() {
        // Under trace/profile the guard always side-exits (the copy must hand
        // control to the original loop), so the fused back-edge may not skip
        // it even for an int: the first element already leaves the copy.
        let xs = Value::list(vec![Value::int(1), Value::int(2)]);
        assert_eq!(run_fused_loop(xs, VM_HOOK_PROFILE), Value::int(1));
    }

    #[test]
    fn safepoint_cfg_gives_the_fused_back_edge_its_skip_successor() {
        let code = fused_loop_code();
        let mut successors = Vec::new();
        super::for_each_successor(&code, 6, |pc| successors.push(pc));
        successors.sort_unstable();
        assert_eq!(successors, [4, 5, 7]);
        // The rotated back-edge reports `line` events at its header pc.
        assert_eq!(super::rotated_for_header_pc(&code, 6), Some(3));
    }
}
