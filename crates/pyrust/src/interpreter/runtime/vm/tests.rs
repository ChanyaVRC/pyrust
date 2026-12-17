#[cfg(test)]
mod vm_tests {
    use super::{
        BuiltinCallProbe, PositionalCallCacheProbe, RegSlice, Value, try_exact_dict_get_item,
    };
    use crate::bytecode::{FnCode, Insn};
    use crate::interpreter::Interpreter;
    use crate::interpreter::fast_path::{BuiltinCallCacheMiss, try_exact_dict_set_item};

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
            // Empty: these hand-built test fixtures run unoptimized, so the VM
            // uses the dynamic SetupExcept/PopExcept handler stack.
            exc_table: Vec::new(),
            has_exc_handlers: false,
            dead_temps: Default::default(),
        }
    }

    fn call_code(argc: u8) -> FnCode {
        let mut code = empty_code(vec![Insn::Call(0, argc), Insn::Return(0)]);
        code.num_regs = crate::bytecode::Reg::from(argc) + 1;
        code.num_locals = code.num_regs;
        code
    }

    /// `r2`/`r3` are temporaries; the safepoint table must flag exactly the pcs
    /// where one can die on the way in (#3380).
    #[test]
    fn safepoint_table_marks_only_edges_where_a_temp_dies() {
        let mut code = empty_code(vec![
            Insn::LoadConst(2, 0),   // 0: r2 = const
            Insn::Move(0, 2),        // 1: local0 = r2 (last read of r2)
            Insn::LoadConst(3, 0),   // 2: r3 = const
            Insn::JumpIfFalse(3, 1), // 3: if not r3 goto 5
            Insn::Move(0, 3),        // 4: local0 = r3
            Insn::Return(0),         // 5
        ]);
        code.num_locals = 1;
        code.num_regs = 4;
        let table = super::build_safepoint_table(&code, 1, 4);
        let flagged: Vec<bool> = (0..6).map(|pc| table.may_release(pc)).collect();
        // pc 2: r2 died after pc 1. pc 5: r3 dies on the jump edge from pc 3
        // (it is live on the fall-through edge only).
        assert_eq!(flagged, [false, false, true, false, false, true]);
        assert!(table.is_live_at(1, 2));
        assert!(!table.is_live_at(2, 2));
        assert!(table.is_live_at(4, 3));
        assert!(!table.is_live_at(5, 3));
        // Locals and registers outside the table are never reported dead.
        assert!(table.is_live_at(2, 0));
        assert!(table.is_live_at(2, 9));
        let mut dead = Vec::new();
        table.for_each_dead_temp(5, |reg| dead.push(reg));
        // r1 is a temporary no instruction ever uses.
        assert_eq!(dead, [1, 2, 3]);
    }

    /// The release gate checks only the registers that died on the way into a
    /// pc, and only when one holds a value that can own another object: a loop
    /// moving ints through temporaries never takes the cold path (#3639).
    #[test]
    fn safepoint_release_gate_ignores_dead_unboxed_values() {
        let mut code = empty_code(vec![
            Insn::LoadConst(2, 0),   // 0: r2 = const
            Insn::Move(0, 2),        // 1: local0 = r2 (last read of r2)
            Insn::LoadConst(3, 0),   // 2: r3 = const
            Insn::JumpIfFalse(3, 1), // 3: if not r3 goto 5
            Insn::Move(0, 3),        // 4: local0 = r3
            Insn::Return(0),         // 5
        ]);
        code.num_locals = 1;
        code.num_regs = 4;
        let table = super::build_safepoint_table(&code, 1, 4);
        let mut regs = vec![
            Value::unset(),
            Value::unset(),
            Value::int(7),
            Value::float(1.5),
        ];
        for pc in 0..6 {
            assert!(!table.release_due(pc, &regs), "pc {pc}");
        }
        regs[2] = Value::string("not an owner");
        assert!(!table.release_due(2, &regs));
        regs[2] = Value::list(vec![Value::int(1)]);
        assert!(table.release_due(2, &regs));
        // r2 cannot die on the way into pc 5, only r3.
        assert!(!table.release_due(5, &regs));
        regs[3] = Value::list(Vec::new());
        assert!(table.release_due(5, &regs));
        assert!(!table.release_due(4, &regs));
    }

    /// The inline release clears exactly the dying registers that hold an
    /// owner, and leaves unboxed values and still-live registers alone.
    #[test]
    fn safepoint_inline_release_clears_only_dying_owners() {
        let mut code = empty_code(vec![
            Insn::BuildList(2, 4, 0), // 0: r2 = []
            Insn::LoadConst(3, 0),    // 1: r3 = const
            Insn::Move(0, 2),         // 2: local0 = r2 (last read of r2)
            Insn::Move(1, 3),         // 3: local1 = r3 (last read of r3)
            Insn::Return(0),          // 4
        ]);
        code.num_locals = 2;
        code.num_regs = 5;
        let table = super::build_safepoint_table(&code, 2, 5);
        let owner = Value::list(Vec::new());
        let mut storage = vec![
            Value::unset(),
            Value::unset(),
            owner.clone(),
            Value::int(3),
            Value::unset(),
        ];
        let mut regs = unsafe { RegSlice::from_raw(storage.as_mut_ptr(), storage.len()) };
        let mut interp = Interpreter::default();
        // r2 dies on the way into pc 3, r3 on the way into pc 4.
        assert!(table.release_due(3, &regs));
        assert!(!interp.vm_release_dying_owners(&table, 3, &mut regs));
        assert!(regs[2].is_unset());
        assert!(!table.release_due(4, &regs));
        assert!(!interp.vm_release_dying_owners(&table, 4, &mut regs));
        assert_eq!(regs[3].as_int(), Some(3));
        assert!(storage[2].is_unset());
        assert!(owner.is_list());
    }

    #[test]
    fn release_hint_encodes_a_window_or_always() {
        use crate::bytecode::ReleaseHint;
        assert_eq!(ReleaseHint::encode(&[]), ReleaseHint::NONE);
        assert_eq!(ReleaseHint::encode(&[5]), 5 << 16 | 1);
        assert_eq!(ReleaseHint::encode(&[5, 6, 20]), 5 << 16 | 1 | 2 | 1 << 15);
        assert_eq!(ReleaseHint::encode(&[5, 21]), ReleaseHint::ALWAYS);
        assert_eq!(ReleaseHint::encode(&[0xFFFF]), ReleaseHint::ALWAYS);
    }

    /// A handler entered by a raise from anywhere in its `try` body always runs
    /// the safepoint, whatever the dying registers hold.
    #[test]
    fn safepoint_table_always_releases_at_setup_except_targets() {
        let mut code = empty_code(vec![
            Insn::SetupExcept(2),  // 0: handler at 3
            Insn::LoadConst(1, 0), // 1
            Insn::Move(0, 1),      // 2
            Insn::ReturnNone,      // 3
        ]);
        code.num_locals = 1;
        code.num_regs = 2;
        let table = super::build_safepoint_table(&code, 1, 2);
        let regs = vec![Value::unset(), Value::int(1)];
        assert!(table.release_due(3, &regs));
        assert!(!table.release_due(1, &regs));
    }

    #[test]
    fn safepoint_table_for_code_without_temporaries_never_releases() {
        let mut code = empty_code(vec![Insn::LoadNone(0), Insn::Return(0)]);
        code.num_locals = 1;
        code.num_regs = 1;
        let table = super::build_safepoint_table(&code, 1, 1);
        assert!(!table.may_release(0) && !table.may_release(1));
    }

    fn execute_call(
        code: &FnCode,
        function: Value,
        arguments: Vec<Value>,
    ) -> crate::error::Result<Value> {
        let mut registers = Vec::with_capacity(arguments.len() + 1);
        registers.push(function);
        registers.extend(arguments);
        let registers = unsafe { RegSlice::from_raw(registers.as_mut_ptr(), registers.len()) };
        Interpreter::default().run_bytecode(code, registers)
    }

    fn cache_test_user_function() -> Value {
        use std::cell::RefCell;
        use std::rc::Rc;

        use pyrust_core::{
            Environment, FnColdMeta, UserFunction, UserFunctionKind, UserFunctionParams, next_fn_id,
        };

        Value::user_function(Rc::new(UserFunction {
            id: next_fn_id(),
            kind: UserFunctionKind::Regular,
            cold_meta: Rc::new(FnColdMeta::empty("cache_test", "cache_test")),
            name_overrides: RefCell::new(None),
            module: RefCell::new(Value::unset()),
            doc: RefCell::new(Value::none()),
            attrs: RefCell::new(None),
            annotations: RefCell::new(pyrust_core::UserFunctionAnnotations::Empty),
            defaults_override: RefCell::new(None),
            params: UserFunctionParams::empty(),
            param_binds: Rc::new(Vec::new()),
            memo_positional_parameter_count: 0,
            trampoline_arity: std::cell::Cell::new(UserFunction::TRAMPOLINE_INELIGIBLE),
            self_bind: None,
            env: Environment::new(None),
            closure_cells: smallvec::SmallVec::new(),
            is_memo_pure: std::cell::Cell::new(false),
            iterable_coroutine: std::cell::Cell::new(false),
            code_rebound: std::cell::Cell::new(false),
            gc: pyrust_core::GcLink::new(),
            precompiled_code: None,
            wrapped_func: None,
        }))
    }

    fn execute_call_with_probe(
        code: &FnCode,
        function: Value,
        arguments: Vec<Value>,
        probe: BuiltinCallProbe,
    ) -> crate::error::Result<Value> {
        let argument_count = arguments.len() as u8;
        let mut registers = Vec::with_capacity(arguments.len() + 1);
        registers.push(function.clone());
        registers.extend(arguments);
        let mut registers = unsafe { RegSlice::from_raw(registers.as_mut_ptr(), registers.len()) };
        Interpreter::default().call_positional_cached(
            &mut registers,
            crate::bytecode::Reg::from(argument_count) + 1,
            0,
            argument_count,
            function,
            code,
            0,
            PositionalCallCacheProbe::Probed(probe),
        )
    }

    #[test]
    fn matchexcept_with_no_active_exception_returns_error() {
        // MatchExcept must error when no exception is active (compiler bug scenario).
        let mut code = empty_code(vec![]);
        code.num_regs = 1;
        code.insns.push(Insn::LoadNone(0)); // type_reg = None (placeholder)
        code.insns.push(Insn::MatchExcept(0, 1)); // no active_exception → error
        code.insns.push(Insn::ReturnNone);
        let mut interp = Interpreter::default();
        let mut regs: Vec<Value> = vec![Value::unset(); 1];
        // SAFETY (test): regs is alive for the duration of run_bytecode;
        // no VmFrameView is active, so there is no concurrent access.
        let regs_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        let result = interp.run_bytecode(&code, regs_slice);
        assert!(result.is_err(), "expected Err, got {:?}", result);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("no active exception"),
            "error should mention no active exception"
        );
    }

    #[test]
    fn oob_pc_returns_error_not_none() {
        // Jump(100): new_pc = 1 + 100 = 101 > insns.len() (1) → error
        let code = empty_code(vec![Insn::Jump(100)]);
        let mut interp = Interpreter::default();
        let mut regs: Vec<Value> = vec![];
        let regs_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        let result = interp.run_bytecode(&code, regs_slice);
        assert!(
            result.is_err(),
            "expected Err for OOB jump, got {:?}",
            result
        );
        assert!(result.unwrap_err().to_string().contains("internal error"));
    }

    #[test]
    fn negative_jump_returns_error() {
        // Jump(-100): new_pc = 1 + (-100) = -99 → underflow error
        let code = empty_code(vec![Insn::Jump(-100)]);
        let mut interp = Interpreter::default();
        let mut regs: Vec<Value> = vec![];
        let regs_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        let result = interp.run_bytecode(&code, regs_slice);
        assert!(
            result.is_err(),
            "expected Err for negative jump, got {:?}",
            result
        );
        assert!(result.unwrap_err().to_string().contains("internal error"));
    }

    #[test]
    fn normal_fallthrough_returns_none() {
        let code = empty_code(vec![Insn::ReturnNone]);
        let mut interp = Interpreter::default();
        let mut regs: Vec<Value> = vec![];
        let regs_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        assert_eq!(
            interp.run_bytecode(&code, regs_slice).unwrap(),
            Value::none()
        );
    }

    #[test]
    fn builtin_call_probe_rejects_user_function_before_cache_borrow() {
        let code = call_code(0);
        let function = cache_test_user_function();
        let _exclusive_cache_borrow = code.call_builtin_cache.borrow_mut();

        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &function, &[]),
            BuiltinCallProbe::Uncacheable
        ));
    }

    #[test]
    fn builtin_call_probe_rejects_other_value_kind_before_cache_borrow() {
        let code = call_code(0);
        let function = Value::int(1);
        let _exclusive_cache_borrow = code.call_builtin_cache.borrow_mut();

        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &function, &[]),
            BuiltinCallProbe::Uncacheable
        ));
    }

    fn ordinary_test_class(
        name: &str,
        attrs: indexmap::IndexMap<String, Value>,
    ) -> std::rc::Rc<std::cell::RefCell<pyrust_core::PyClass>> {
        std::rc::Rc::new(std::cell::RefCell::new(pyrust_core::PyClass::new(
            name,
            name,
            Some(crate::interpreter::object_class_singleton()),
            attrs,
        )))
    }

    fn cached_plain_class_plan(
        code: &FnCode,
    ) -> std::rc::Rc<crate::interpreter::calls::PlainClassPlan> {
        match code.call_builtin_cache.borrow().get(0) {
            Some(crate::interpreter::CallBuiltinCacheEntry::PlainClass(plan)) => {
                std::rc::Rc::clone(plan)
            }
            other => panic!("expected a plain-class construction plan, found {other:?}"),
        }
    }

    fn assert_instance_of(
        value: &Value,
        class: &std::rc::Rc<std::cell::RefCell<pyrust_core::PyClass>>,
    ) {
        let pyrust_core::ValueKind::PyInstance(instance) = value.kind() else {
            panic!("class construction must return an instance");
        };
        assert!(std::rc::Rc::ptr_eq(&instance.borrow().class, class));
    }

    #[test]
    fn plain_class_call_records_construction_plan() {
        use std::rc::Rc;

        let class = ordinary_test_class("Plain", indexmap::IndexMap::new());
        let code = call_code(0);
        let function = Value::py_class(Rc::clone(&class));

        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &function, &[]),
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::FirstClass)
        ));
        let first = execute_call(&code, function.clone(), Vec::new())
            .expect("plain class construction must execute");
        assert_instance_of(&first, &class);
        let plan = cached_plain_class_plan(&code);
        assert!(plan.is_for_class(&class));
        assert!(plan.is_current(&class));
        assert!(plan.is_allocation_only());
        assert!(!plan.has_finalizer());

        let warm_probe = Interpreter::probe_builtin_vectorcall(&code, 0, &function, &[]);
        assert!(matches!(
            &warm_probe,
            BuiltinCallProbe::PlainClass(token) if Rc::ptr_eq(token, &plan)
        ));
        let exclusive_cache_borrow = code.call_builtin_cache.borrow_mut();
        let warm = execute_call_with_probe(&code, function.clone(), Vec::new(), warm_probe)
            .expect("a plan token must not read the cache again");
        drop(exclusive_cache_borrow);
        assert_instance_of(&warm, &class);
        assert!(
            !first.is_identical_to(&warm),
            "every construction must allocate a fresh instance"
        );
        assert!(Rc::ptr_eq(&cached_plain_class_plan(&code), &plan));
    }

    fn exception_args(value: &Value) -> Vec<Value> {
        let pyrust_core::ValueKind::PyInstance(instance) = value.kind() else {
            panic!("exception construction must return an instance");
        };
        let instance = instance.borrow();
        instance
            .attrs
            .get_slot("args")
            .and_then(Value::as_tuple)
            .expect("an exception carries an args tuple")
            .to_vec()
    }

    #[test]
    fn base_layout_exception_call_records_construction_plan() {
        use std::rc::Rc;

        let class = crate::interpreter::lookup_exc_class("ValueError").unwrap();
        let code = call_code(1);
        let function = Value::py_class(Rc::clone(&class));
        let payload = Value::list(vec![Value::int(1)]);

        let first = execute_call(&code, function.clone(), vec![payload.clone()])
            .expect("a built-in exception must construct");
        assert_instance_of(&first, &class);
        let plan = cached_plain_class_plan(&code);
        assert!(plan.is_for_class(&class));
        assert!(plan.is_current(&class));
        assert!(plan.is_base_layout_exception());
        assert!(plan.is_allocation_only());
        assert!(!plan.has_finalizer());

        // The warm call goes through the plan token alone and stores the
        // argument by identity, exactly as the generic path does.
        let warm_probe = Interpreter::probe_builtin_vectorcall(
            &code,
            0,
            &function,
            std::slice::from_ref(&payload),
        );
        assert!(matches!(
            &warm_probe,
            BuiltinCallProbe::PlainClass(token) if Rc::ptr_eq(token, &plan)
        ));
        let exclusive_cache_borrow = code.call_builtin_cache.borrow_mut();
        let warm =
            execute_call_with_probe(&code, function.clone(), vec![payload.clone()], warm_probe)
                .expect("a plan token must not read the cache again");
        drop(exclusive_cache_borrow);
        assert_instance_of(&warm, &class);
        assert!(!first.is_identical_to(&warm));
        for exception in [&first, &warm] {
            let args = exception_args(exception);
            assert_eq!(args.len(), 1);
            assert!(args[0].is_identical_to(&payload));
        }
    }

    #[test]
    fn base_layout_exception_plan_covers_every_arity() {
        use std::rc::Rc;

        let class = crate::interpreter::lookup_exc_class("KeyError").unwrap();
        let function = Value::py_class(Rc::clone(&class));
        for argc in 0..6u8 {
            let code = call_code(argc);
            let arguments: Vec<Value> = (0..i64::from(argc)).map(Value::int).collect();
            for _ in 0..2 {
                let exception = execute_call(&code, function.clone(), arguments.clone())
                    .expect("a built-in exception must construct");
                assert_instance_of(&exception, &class);
                assert_eq!(exception_args(&exception), arguments);
            }
            assert!(cached_plain_class_plan(&code).is_base_layout_exception());
        }
    }

    #[test]
    fn stop_iteration_call_records_construction_plan_for_every_arity() {
        use std::rc::Rc;

        let class = crate::interpreter::lookup_exc_class("StopIteration").unwrap();
        let function = Value::py_class(Rc::clone(&class));
        let payload = Value::list(vec![Value::int(7)]);

        for argc in 0..6u8 {
            let code = call_code(argc);
            let arguments: Vec<Value> = (0..argc)
                .map(|index| {
                    if index == 0 {
                        payload.clone()
                    } else {
                        Value::int(i64::from(index))
                    }
                })
                .collect();

            let first = execute_call(&code, function.clone(), arguments.clone())
                .expect("StopIteration must construct");
            assert_instance_of(&first, &class);
            let plan = cached_plain_class_plan(&code);
            assert!(plan.is_for_class(&class));
            assert!(plan.is_current(&class));
            assert!(plan.is_stop_iteration_layout());
            assert!(!plan.is_base_layout_exception());
            assert!(plan.is_exception_layout());
            assert!(plan.is_allocation_only());
            assert!(!plan.has_finalizer());

            let warm_probe = Interpreter::probe_builtin_vectorcall(&code, 0, &function, &arguments);
            assert!(matches!(
                &warm_probe,
                BuiltinCallProbe::PlainClass(token) if Rc::ptr_eq(token, &plan)
            ));
            let exclusive_cache_borrow = code.call_builtin_cache.borrow_mut();
            let warm =
                execute_call_with_probe(&code, function.clone(), arguments.clone(), warm_probe)
                    .expect("a StopIteration plan token must not read the cache again");
            drop(exclusive_cache_borrow);

            for exception in [&first, &warm] {
                assert_instance_of(exception, &class);
                assert_eq!(exception_args(exception), arguments);
                let pyrust_core::ValueKind::PyInstance(instance) = exception.kind() else {
                    panic!("StopIteration must construct an instance");
                };
                let value = instance
                    .borrow()
                    .attrs
                    .get_slot("value")
                    .cloned()
                    .expect("StopIteration must initialise the value slot");
                if argc == 0 {
                    assert!(value.is_none());
                } else {
                    assert!(value.is_identical_to(&payload));
                }
            }
        }
    }

    #[test]
    fn exception_families_with_their_own_state_are_never_planned() {
        use std::rc::Rc;

        for name in [
            "SystemExit",
            "OSError",
            "FileNotFoundError",
            "NameError",
            "ImportError",
            "AttributeError",
            "SyntaxError",
        ] {
            let class = crate::interpreter::lookup_exc_class(name).unwrap();
            let code = call_code(1);
            let function = Value::py_class(Rc::clone(&class));
            for _ in 0..2 {
                execute_call(&code, function.clone(), vec![Value::string("x")])
                    .unwrap_or_else(|_| panic!("{name} must construct"));
            }
            assert!(
                matches!(
                    code.call_builtin_cache.borrow().get(0),
                    Some(crate::interpreter::CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(cached))
                        if cached.as_ptr() == Rc::as_ptr(&class)
                ),
                "{name} initialises attributes of its own and must stay generic"
            );
        }
    }

    #[test]
    fn base_layout_exception_plan_is_demoted_when_a_constructor_appears() {
        use std::rc::Rc;

        let base = crate::interpreter::lookup_exc_class("ValueError").unwrap();
        let class = Rc::new(std::cell::RefCell::new(pyrust_core::PyClass::new(
            "Custom",
            "Custom",
            Some(base),
            indexmap::IndexMap::new(),
        )));
        let code = call_code(1);
        let function = Value::py_class(Rc::clone(&class));

        let planned = execute_call(&code, function.clone(), vec![Value::int(1)])
            .expect("a plain exception subclass must construct");
        assert_eq!(exception_args(&planned), [Value::int(1)]);
        let plan = cached_plain_class_plan(&code);
        assert!(plan.is_base_layout_exception());

        // `Custom.__init__ = <function>`: construction must run it from now on.
        Interpreter::default()
            .assign_attr(function.clone(), "__init__", cache_test_user_function())
            .expect("a user class attribute must be assignable");
        assert!(!plan.is_current(&class));
        let _ = execute_call(&code, function.clone(), vec![Value::int(2)]);
        assert!(
            matches!(
                code.call_builtin_cache.borrow().get(0),
                Some(crate::interpreter::CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(cached))
                    if cached.as_ptr() == Rc::as_ptr(&class)
            ),
            "a class with a user __init__ must leave the plan path"
        );
    }

    #[test]
    fn base_layout_exception_plan_keeps_keyword_diagnostics_on_the_generic_path() {
        let interpreter_source = "result = []\nfor _ in range(3):\n    try:\n        ValueError(msg='x')\n    except TypeError as err:\n        result.append(str(err))\n    result.append(ValueError('ok').args)\n";
        let mut interpreter = Interpreter::default();
        let tokens = crate::lexer::Lexer::new(interpreter_source)
            .unwrap()
            .into_tokens();
        let program = crate::parser::Parser::new(tokens).parse_program().unwrap();
        interpreter.exec_program(&program, false).unwrap();

        let expected_message = Value::string("ValueError() takes no keyword arguments");
        let expected_args = Value::tuple(vec![Value::string("ok")]);
        let expected: Vec<Value> = (0..3)
            .flat_map(|_| [expected_message.clone(), expected_args.clone()])
            .collect();
        assert_eq!(
            interpreter.lookup_name("result").unwrap(),
            Some(Value::list(expected))
        );
    }

    #[test]
    fn plain_class_plan_keeps_argument_diagnostics_on_the_generic_path() {
        use std::rc::Rc;

        let class = ordinary_test_class("NoArgs", indexmap::IndexMap::new());
        let code = call_code(1);
        let function = Value::py_class(Rc::clone(&class));

        for _ in 0..3 {
            let error = execute_call(&code, function.clone(), vec![Value::int(1)])
                .expect_err("object.__init__ must reject an argument on a warm plan");
            assert!(error.class_name_is("TypeError"));
            assert_eq!(error.to_string(), "TypeError: NoArgs() takes no arguments");
            assert!(cached_plain_class_plan(&code).is_for_class(&class));
        }
    }

    #[test]
    fn plain_class_plan_is_refreshed_in_place_by_an_unrelated_class_mutation() {
        use std::rc::Rc;

        let class = ordinary_test_class("Stable", indexmap::IndexMap::new());
        let bystander = ordinary_test_class("Bystander", indexmap::IndexMap::new());
        let code = call_code(0);
        let function = Value::py_class(Rc::clone(&class));

        execute_call(&code, function.clone(), Vec::new()).expect("plain class must construct");
        let plan = cached_plain_class_plan(&code);

        Interpreter::default()
            .assign_attr(Value::py_class(bystander), "marker", Value::int(1))
            .expect("a user class attribute must be assignable");
        assert!(
            !plan.is_current(&class),
            "any class mutation must invalidate the stamp through the global epoch"
        );

        let rebuilt = execute_call(&code, function, Vec::new())
            .expect("a stale plan must re-resolve and construct");
        assert_instance_of(&rebuilt, &class);
        assert!(
            Rc::ptr_eq(&cached_plain_class_plan(&code), &plan),
            "unchanged construction facts must reuse the cached plan allocation"
        );
        assert!(plan.is_current(&class));
    }

    #[test]
    fn plain_class_plan_is_replaced_when_construction_facts_change() {
        use std::rc::Rc;

        let class = ordinary_test_class("Mutating", indexmap::IndexMap::new());
        let code = call_code(0);
        let function = Value::py_class(Rc::clone(&class));

        execute_call(&code, function.clone(), Vec::new()).expect("plain class must construct");
        let plan = cached_plain_class_plan(&code);
        assert!(!plan.has_finalizer());

        // Insert the finalizer slot directly (and stamp the mutation by hand)
        // so this thread's finalizer machinery stays unarmed.
        {
            let mut borrowed = class.borrow_mut();
            borrowed.attrs.insert("__del__".to_string(), Value::none());
            borrowed.bump_mutation_version();
        }
        pyrust_core::bump_class_epoch();
        assert!(!plan.is_current(&class));

        let rebuilt = execute_call(&code, function, Vec::new())
            .expect("a class that gained a finalizer must still construct");
        assert_instance_of(&rebuilt, &class);
        let replacement = cached_plain_class_plan(&code);
        assert!(!Rc::ptr_eq(&replacement, &plan));
        assert!(replacement.has_finalizer());
        assert!(replacement.is_current(&class));
        assert!(
            !plan.is_current(&class),
            "a superseded plan must never be revalidated"
        );
    }

    #[test]
    fn plain_class_plan_is_demoted_when_the_class_stops_being_plain() {
        use std::rc::Rc;

        let class = ordinary_test_class("Demoted", indexmap::IndexMap::new());
        let code = call_code(0);
        let function = Value::py_class(Rc::clone(&class));

        execute_call(&code, function.clone(), Vec::new()).expect("plain class must construct");
        cached_plain_class_plan(&code);

        // A non-empty `__abstractmethods__` is never plan-eligible; whether it
        // also rejects construction stays the generic path's decision.
        Interpreter::default()
            .assign_attr(
                function.clone(),
                "__abstractmethods__",
                Value::tuple(vec![Value::string("pending")]),
            )
            .expect("a user class attribute must be assignable");
        let generic = execute_call(&code, function.clone(), Vec::new())
            .expect("a class without a metaclass is not abstract");
        assert_instance_of(&generic, &class);
        assert!(matches!(
            code.call_builtin_cache.borrow().get(0),
            Some(crate::interpreter::CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(cached))
                if cached.as_ptr() == Rc::as_ptr(&class)
        ));
        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &function, &[]),
            BuiltinCallProbe::ClassAfterPrimitiveMiss
        ));
    }

    #[test]
    fn plain_class_plan_counts_finalizable_classes() {
        use std::rc::Rc;

        let mut attrs = indexmap::IndexMap::new();
        attrs.insert("__del__".to_string(), Value::none());
        let class = ordinary_test_class("Finalizable", attrs);
        let code = call_code(0);

        let value = execute_call(&code, Value::py_class(Rc::clone(&class)), Vec::new())
            .expect("a finalizable plain class must construct");
        assert_instance_of(&value, &class);
        let plan = cached_plain_class_plan(&code);
        assert!(plan.has_finalizer());
        assert!(plan.is_allocation_only());
    }

    #[test]
    fn polymorphic_class_call_site_keeps_the_generic_construction_tail() {
        use std::rc::Rc;

        let first = ordinary_test_class("First", indexmap::IndexMap::new());
        let second = ordinary_test_class("Second", indexmap::IndexMap::new());
        let code = call_code(0);
        let first_value = Value::py_class(Rc::clone(&first));
        let second_value = Value::py_class(Rc::clone(&second));

        execute_call(&code, first_value.clone(), Vec::new()).expect("first class must construct");
        assert!(cached_plain_class_plan(&code).is_for_class(&first));

        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &second_value, &[]),
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::Class)
        ));
        for (value, class) in [(&second_value, &second), (&first_value, &first)] {
            let constructed = execute_call(&code, value.clone(), Vec::new())
                .expect("a polymorphic site must keep constructing");
            assert_instance_of(&constructed, class);
            assert!(
                matches!(
                    code.call_builtin_cache.borrow().get(0),
                    Some(crate::interpreter::CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(
                        cached
                    )) if cached.as_ptr() == Rc::as_ptr(class)
                ),
                "a second class must not install a construction plan"
            );
        }
    }

    #[test]
    fn non_plain_class_call_records_negative_primitive_identity() {
        use std::rc::Rc;

        let class = ordinary_test_class("Wrapped", indexmap::IndexMap::new());
        // A wrapped `__new__` slot (#2335) is not plan-eligible.
        class.borrow().new_slot_wrapped.set(true);
        let code = call_code(0);
        let function = Value::py_class(Rc::clone(&class));

        execute_call(&code, function.clone(), Vec::new())
            .expect("ordinary class construction must execute");
        assert!(matches!(
            code.call_builtin_cache.borrow().get(0),
            Some(crate::interpreter::CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(cached))
                if cached.as_ptr() == Rc::as_ptr(&class)
        ));
        let warm_probe = Interpreter::probe_builtin_vectorcall(&code, 0, &function, &[]);
        assert!(matches!(
            warm_probe,
            BuiltinCallProbe::ClassAfterPrimitiveMiss
        ));
        let exclusive_cache_borrow = code.call_builtin_cache.borrow_mut();
        execute_call_with_probe(&code, function.clone(), Vec::new(), warm_probe)
            .expect("a copied negative token must not read the cache again");
        drop(exclusive_cache_borrow);
        execute_call(&code, function, Vec::new())
            .expect("the cached negative must still execute ordinary construction");
    }

    #[test]
    fn ordinary_class_negative_weak_identity_rejects_stale_and_cross_category_keys() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let template = || {
            Rc::new(RefCell::new(pyrust_core::PyClass::new(
                "abs",
                "abs",
                Some(crate::interpreter::object_class_singleton()),
                indexmap::IndexMap::new(),
            )))
        };
        let code = call_code(1);
        let old_class = template();
        code.call_builtin_cache.borrow_mut().set_or_init(
            &code.insns,
            0,
            crate::bytecode::is_call_builtin_cache_site,
            || crate::interpreter::CallBuiltinCacheEntry::Empty,
            crate::interpreter::CallBuiltinCacheEntry::ClassAfterPrimitiveMiss(Rc::downgrade(
                &old_class,
            )),
        );
        drop(old_class);

        let replacement = template();
        let replacement_value = Value::py_class(Rc::clone(&replacement));
        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &replacement_value, &[Value::int(1)]),
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::Class)
        ));

        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(
                &code,
                0,
                &Value::builtin_function("hex"),
                &[Value::int(-1)]
            ),
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::Registry)
        ));
        execute_call(&code, Value::builtin_function("hex"), vec![Value::int(-1)])
            .expect("a registry callable must replace a negative class key");
        assert!(matches!(
            code.call_builtin_cache.borrow().get(0),
            Some(crate::interpreter::CallBuiltinCacheEntry::Cached(entry))
                if matches!(
                    entry.key,
                    crate::interpreter::formatting::CallBuiltinCacheKey::RegistryName("hex")
                )
        ));
    }

    #[test]
    fn call_memo_bypass_performs_one_builtin_cache_probe() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut code = empty_code(vec![Insn::CallMemo(0, 0), Insn::Return(0)]);
        code.num_regs = 1;
        code.num_locals = 1;
        let class = Rc::new(RefCell::new(pyrust_core::PyClass::new(
            "MemoBypass",
            "MemoBypass",
            Some(crate::interpreter::object_class_singleton()),
            indexmap::IndexMap::new(),
        )));

        execute_call(&code, Value::py_class(Rc::clone(&class)), Vec::new())
            .expect("CallMemo bypass must execute ordinary construction");
        let plan = cached_plain_class_plan(&code);
        assert!(plan.is_for_class(&class));
        let warm = execute_call(&code, Value::py_class(Rc::clone(&class)), Vec::new())
            .expect("CallMemo warm plan must keep constructing");
        assert_instance_of(&warm, &class);
        assert!(Rc::ptr_eq(&cached_plain_class_plan(&code), &plan));
    }

    #[test]
    fn exact_builtin_class_call_populates_typed_cache_metadata() {
        use crate::interpreter::formatting::CallBuiltinCacheKey;
        use pyrust_core::BuiltinTypeClassTag;

        let cases = vec![
            (
                "zip",
                BuiltinTypeClassTag::Zip,
                vec![Value::tuple(Vec::new()), Value::tuple(Vec::new())],
            ),
            (
                "map",
                BuiltinTypeClassTag::Map,
                vec![Value::builtin_function("len"), Value::tuple(Vec::new())],
            ),
            (
                "filter",
                BuiltinTypeClassTag::Filter,
                vec![Value::none(), Value::tuple(Vec::new())],
            ),
            (
                "enumerate",
                BuiltinTypeClassTag::Enumerate,
                vec![Value::tuple(Vec::new())],
            ),
            ("slice", BuiltinTypeClassTag::Slice, vec![Value::int(1)]),
            (
                "reversed",
                BuiltinTypeClassTag::Reversed,
                vec![Value::tuple(Vec::new())],
            ),
        ];

        for (name, expected_tag, arguments) in cases {
            let code = call_code(arguments.len() as u8);
            let class = crate::interpreter::builtin_type_class_by_name(name)
                .expect("the canonical class must be initialized");
            assert_eq!(class.borrow().builtin_type_tag, Some(expected_tag));
            assert_eq!(
                crate::interpreter::BuiltinTypeClass::from_tag(expected_tag).class_name(),
                name
            );
            execute_call(
                &code,
                Value::py_class(std::rc::Rc::clone(&class)),
                arguments,
            )
            .expect("the canonical class call must execute");

            let registration = crate::builtin_registry::lookup_registration(name)
                .expect("the canonical class constructor must be registered");
            match code.call_builtin_cache.borrow().get(0) {
                Some(crate::interpreter::CallBuiltinCacheEntry::Cached(entry))
                    if matches!(entry.key, CallBuiltinCacheKey::PrimitiveClass(_)) =>
                {
                    let CallBuiltinCacheKey::PrimitiveClass(actual_class) = &entry.key else {
                        unreachable!()
                    };
                    assert_eq!(actual_class.as_ptr(), std::rc::Rc::as_ptr(&class));
                    match (entry.fast, registration.fast) {
                        (Some((_, minimum, maximum)), Some(_)) => {
                            assert_eq!(minimum, registration.min_arity);
                            assert_eq!(maximum, registration.max_arity);
                        }
                        (None, None) => {}
                        _ => panic!("cached fast metadata disagrees for {name}"),
                    }
                }
                other => panic!("missing typed cache entry for {name}: {other:?}"),
            }
        }
    }

    #[test]
    fn builtin_class_cache_cross_key_and_vectorcall_guards() {
        use crate::interpreter::formatting::CallBuiltinCacheKey;

        let code = call_code(1);
        let empty_tuple = || Value::tuple(Vec::new());
        let enumerate_class = crate::interpreter::builtin_type_class_by_name("enumerate")
            .expect("the canonical enumerate class must be initialized");
        execute_call(
            &code,
            Value::py_class(std::rc::Rc::clone(&enumerate_class)),
            vec![empty_tuple()],
        )
        .expect("enumerate(()) must execute");
        assert!(matches!(
            code.call_builtin_cache.borrow().get(0),
            Some(crate::interpreter::CallBuiltinCacheEntry::Cached(entry))
                if matches!(
                    &entry.key,
                    CallBuiltinCacheKey::PrimitiveClass(class)
                        if class.as_ptr() == std::rc::Rc::as_ptr(&enumerate_class)
                )
        ));

        execute_call(
            &code,
            Value::builtin_function("enumerate"),
            vec![empty_tuple()],
        )
        .expect("the registry-function form must overwrite the class key");
        assert!(matches!(
            code.call_builtin_cache.borrow().get(0),
            Some(crate::interpreter::CallBuiltinCacheEntry::Cached(entry))
                if matches!(entry.key, CallBuiltinCacheKey::RegistryName("enumerate"))
        ));

        assert!(
            execute_call(&code, Value::int(0), vec![empty_tuple()]).is_err(),
            "an uncacheable non-callable must fall through"
        );
        assert!(matches!(
            code.call_builtin_cache.borrow().get(0),
            Some(crate::interpreter::CallBuiltinCacheEntry::Cached(entry))
                if matches!(entry.key, CallBuiltinCacheKey::RegistryName("enumerate"))
        ));

        let reversed_class = crate::interpreter::builtin_type_class_by_name("reversed")
            .expect("the canonical reversed class must be initialized");
        execute_call(
            &code,
            Value::py_class(std::rc::Rc::clone(&reversed_class)),
            vec![empty_tuple()],
        )
        .expect("a class-tag mismatch must overwrite the registry key");
        assert!(matches!(
            code.call_builtin_cache.borrow().get(0),
            Some(crate::interpreter::CallBuiltinCacheEntry::Cached(entry))
                if matches!(
                    &entry.key,
                    CallBuiltinCacheKey::PrimitiveClass(class)
                        if class.as_ptr() == std::rc::Rc::as_ptr(&reversed_class)
                )
        ));

        let function = Value::py_class(reversed_class);
        assert!(
            matches!(
                Interpreter::probe_builtin_vectorcall(&code, 0, &function, &[]),
                BuiltinCallProbe::Expanded(_)
            ),
            "wrong positional arity must retain the cached expanded dispatch"
        );
        assert!(
            matches!(
                Interpreter::probe_builtin_vectorcall(&code, 0, &function, &[Value::unset()]),
                BuiltinCallProbe::Expanded(_)
            ),
            "an unset register must retain the cached expanded dispatch"
        );
    }

    #[test]
    fn builtin_class_cache_weak_identity_prevents_aba_alias() {
        use crate::interpreter::formatting::CallBuiltinCacheKey;

        let template = crate::interpreter::builtin_type_class_by_name("zip")
            .expect("the canonical zip class must be initialized");
        let old_class = std::rc::Rc::new(std::cell::RefCell::new(template.borrow().clone()));
        let old_ptr = std::rc::Rc::as_ptr(&old_class);
        let key = CallBuiltinCacheKey::PrimitiveClass(std::rc::Rc::downgrade(&old_class));
        drop(old_class);

        let replacement = std::rc::Rc::new(std::cell::RefCell::new(template.borrow().clone()));
        match key {
            CallBuiltinCacheKey::PrimitiveClass(class) => {
                assert!(class.upgrade().is_none());
                assert_eq!(class.as_ptr(), old_ptr);
                assert_ne!(
                    class.as_ptr(),
                    std::rc::Rc::as_ptr(&replacement),
                    "a live weak control block must prevent allocator-address reuse"
                );
            }
            CallBuiltinCacheKey::RegistryName(_) => panic!("expected a class identity key"),
        }
    }

    #[test]
    fn every_primitive_dispatch_identity_populates_the_call_site_cache() {
        use crate::interpreter::{DictViewClass, NativeIteratorClass};

        let mut classes = Vec::new();
        for name in [
            "bool",
            "bytearray",
            "bytes",
            "complex",
            "dict",
            "float",
            "frozenset",
            "int",
            "list",
            "set",
            "str",
            "tuple",
            "NoneType",
            "NotImplementedType",
            "ellipsis",
        ] {
            classes.push(
                crate::interpreter::primitive_class_by_name(name)
                    .unwrap_or_else(|| panic!("missing primitive class {name}")),
            );
        }
        classes.push(crate::interpreter::type_class_singleton());
        classes.push(crate::interpreter::range_class_singleton());
        for name in ["zip", "map", "filter", "enumerate", "slice", "reversed"] {
            classes.push(
                crate::interpreter::builtin_type_class_by_name(name)
                    .unwrap_or_else(|| panic!("missing built-in class {name}")),
            );
        }
        classes.extend(DictViewClass::ALL.into_iter().map(DictViewClass::singleton));
        classes.extend(
            NativeIteratorClass::ALL
                .into_iter()
                .map(NativeIteratorClass::singleton),
        );

        assert_eq!(classes.len(), 32);
        let identities: std::collections::HashSet<_> =
            classes.iter().map(std::rc::Rc::as_ptr).collect();
        assert_eq!(
            identities.len(),
            classes.len(),
            "the primitive dispatch inventory must contain 32 unique classes"
        );

        for class in classes {
            let name = class.borrow().name.clone();
            let expected_canonical_tag = class.borrow().canonical_tag;
            let expected_tag = class.borrow().builtin_type_tag;
            let is_range =
                std::rc::Rc::ptr_eq(&class, &crate::interpreter::range_class_singleton());
            let is_type = std::rc::Rc::ptr_eq(&class, &crate::interpreter::type_class_singleton());
            let expected_registration_name = expected_canonical_tag
                .filter(|tag| tag.is_primitive())
                .map(|tag| tag.canonical_name())
                .or_else(|| {
                    expected_tag
                        .map(|tag| crate::interpreter::BuiltinTypeClass::from_tag(tag).class_name())
                })
                .or(is_range.then_some("range"));
            let dispatch = crate::interpreter::primitive_class_dispatch(&class)
                .unwrap_or_else(|| panic!("{name} is missing from the primitive dispatch table"));
            let expected_fast = expected_registration_name
                .and_then(|registration_name| {
                    crate::builtin_registry::lookup_registration(registration_name).and_then(
                        |registration| {
                            std::ptr::fn_addr_eq(registration.dispatch, dispatch)
                                .then_some(registration.fast)
                                .flatten()
                                .map(|_| (registration.min_arity, registration.max_arity))
                        },
                    )
                })
                .or_else(|| is_type.then_some((1, 1)));
            let code = call_code(0);
            let _ = execute_call(
                &code,
                Value::py_class(std::rc::Rc::clone(&class)),
                Vec::new(),
            );
            match code.call_builtin_cache.borrow().get(0) {
                Some(crate::interpreter::CallBuiltinCacheEntry::Cached(entry))
                    if matches!(
                        entry.key,
                        crate::interpreter::formatting::CallBuiltinCacheKey::PrimitiveClass(_)
                    ) =>
                {
                    let crate::interpreter::formatting::CallBuiltinCacheKey::PrimitiveClass(
                        cached_class,
                    ) = &entry.key
                    else {
                        unreachable!()
                    };
                    assert_eq!(cached_class.as_ptr(), std::rc::Rc::as_ptr(&class));
                    match (entry.fast, expected_fast) {
                        (Some((_, minimum, maximum)), Some((expected_min, expected_max))) => {
                            assert_eq!((minimum, maximum), (expected_min, expected_max));
                        }
                        (None, None) => {}
                        _ => panic!("{name} has incorrect vectorcall metadata"),
                    }
                }
                other => panic!("{name} did not populate a primitive-class entry: {other:?}"),
            }
        }
    }

    #[test]
    fn builtin_class_cache_borrow_conflicts_are_adaptive() {
        let class = crate::interpreter::builtin_type_class_by_name("reversed")
            .expect("the canonical reversed class must be initialized");
        let function = Value::py_class(std::rc::Rc::clone(&class));
        let warm_code = call_code(1);
        execute_call(&warm_code, function.clone(), vec![Value::tuple(Vec::new())])
            .expect("the first reversed call must populate the cache");

        let mut interpreter = Interpreter::default();
        let class_borrow = class.borrow_mut();
        let arguments = [Value::tuple(Vec::new())];
        let BuiltinCallProbe::Vector(warm_dispatch) =
            Interpreter::probe_builtin_vectorcall(&warm_code, 0, &function, &arguments)
        else {
            panic!("a warm identity hit must return its copied vector dispatch");
        };
        assert!(
            warm_dispatch(&mut interpreter, &arguments).is_ok(),
            "the warm fast dispatch must execute while the class is borrowed"
        );

        let cold_code = call_code(1);
        execute_call(&cold_code, function.clone(), vec![Value::tuple(Vec::new())])
            .expect("a cold borrow conflict must fall back to generic class dispatch");
        assert!(
            matches!(
                cold_code.call_builtin_cache.borrow().get(0),
                None | Some(crate::interpreter::CallBuiltinCacheEntry::Empty)
            ),
            "a cold borrow conflict must decline to fill the class cache"
        );
        drop(class_borrow);

        execute_call(&cold_code, function, vec![Value::tuple(Vec::new())])
            .expect("the next unborrowed call must populate the cache");
        assert!(
            !matches!(
                cold_code.call_builtin_cache.borrow().get(0),
                None | Some(crate::interpreter::CallBuiltinCacheEntry::Empty)
            ),
            "the cold miss must remain adaptive after the conflict ends"
        );
    }

    #[test]
    fn setup_except_negative_offset_returns_error() {
        // SetupExcept(-100): handler_pc = 1 + (-100) < 0 → error at push time
        let code = empty_code(vec![Insn::SetupExcept(-100), Insn::ReturnNone]);
        let mut interp = Interpreter::default();
        let mut regs: Vec<Value> = vec![];
        let regs_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        let result = interp.run_bytecode(&code, regs_slice);
        assert!(
            result.is_err(),
            "expected Err for SetupExcept with OOB offset, got {:?}",
            result
        );
    }

    #[test]
    fn generator_drive_hot_struct_sizes_stay_compact() {
        use super::{
            GenColdState, GenDriveFrame, GeneratorFrame, IterCacheBuf, IterState, ItersBuf,
            LoopFastOutcome, LoopIteratorAdvance,
        };
        use crate::interpreter::InterpreterColdState;
        use std::mem::size_of;

        assert!(
            size_of::<IterState>() <= 40,
            "IterState grew to {} B (guard <= 40 B; keep guarded iterator state boxed)",
            size_of::<IterState>()
        );
        assert!(
            size_of::<Option<IterState>>() <= 40,
            "Option<IterState> grew to {} B (guard <= 40 B)",
            size_of::<Option<IterState>>()
        );
        assert!(
            size_of::<ItersBuf>() <= 56,
            "ItersBuf grew to {} B (guard <= 56 B; copied 4x per generator drive cycle)",
            size_of::<ItersBuf>()
        );
        assert!(
            size_of::<IterCacheBuf>() <= 56,
            "IterCacheBuf grew to {} B (guard <= 56 B; keep IterNextCacheEntry boxed)",
            size_of::<IterCacheBuf>()
        );
        assert_eq!(
            size_of::<LoopIteratorAdvance>(),
            16,
            "LoopIteratorAdvance grew to {} B (expected 16 B with boxed PyError)",
            size_of::<LoopIteratorAdvance>()
        );
        assert_eq!(
            size_of::<LoopFastOutcome>(),
            16,
            "LoopFastOutcome grew to {} B (expected 16 B with boxed PyError)",
            size_of::<LoopFastOutcome>()
        );
        eprintln!(
            "STRUCT SIZES (#3162): GeneratorFrame={} B, GenColdState={} B, Interpreter={} B, InterpreterColdState={} B, EnvironmentStorage={} B, Environment={} B",
            size_of::<GeneratorFrame>(),
            size_of::<GenColdState>(),
            size_of::<Interpreter>(),
            size_of::<InterpreterColdState>(),
            size_of::<pyrust_core::EnvironmentStorage>(),
            size_of::<pyrust_core::Environment>(),
        );
        assert!(
            size_of::<GeneratorFrame>() <= 224,
            "GeneratorFrame grew to {} B (guard <= 224 B; keep cold exc/async/frame state in GenColdState)",
            size_of::<GeneratorFrame>()
        );
        assert!(
            size_of::<GenDriveFrame>() <= 256,
            "GenDriveFrame grew to {} B (guard <= 256 B)",
            size_of::<GenDriveFrame>()
        );
        assert!(
            size_of::<Interpreter>() <= 320,
            "Interpreter grew to {} B (guard <= 320 B; keep cold tables/buffers in InterpreterColdState)",
            size_of::<Interpreter>()
        );
        assert_eq!(
            size_of::<pyrust_core::EnvironmentStorage>(),
            size_of::<pyrust_core::EnvValues>(),
            "EnvironmentStorage must carry zero discriminant overhead after removing Cells"
        );
    }

    #[test]
    fn generator_cold_state_remains_unallocated_on_happy_path_and_allocates_lazily() {
        use super::GeneratorFrame;
        use pyrust_core::ValueKind;

        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
def plain_gen():
    yield 1
    yield 2
    return 3

def exc_gen():
    try:
        raise ValueError("boom")
    except ValueError:
        yield 42

g = plain_gen()
first = next(g)
assert first == 1

eg = exc_gen()
exc_first = next(eg)
assert exc_first == 42
"#,
                None,
                None,
            )
            .expect("generator setup must execute");

        let g_val = interp.lookup_name("g").unwrap().unwrap();
        let ValueKind::Generator(g_cell) = g_val.kind() else {
            panic!("g must be a generator");
        };
        {
            let borrow = g_cell.borrow();
            let frame = borrow
                .downcast_ref::<GeneratorFrame>()
                .expect("g must hold a GeneratorFrame");
            assert!(
                frame.cold.borrow().is_none(),
                "plain yield/resume generator must not allocate GenColdState"
            );
        }

        // Introspecting gi_frame lazily allocates GenColdState with frame_cache.
        interp
            .exec_source("f = g.gi_frame\nassert f is not None\n", None, None)
            .expect("gi_frame introspection must succeed");
        {
            let borrow = g_cell.borrow();
            let frame = borrow
                .downcast_ref::<GeneratorFrame>()
                .expect("g must hold a GeneratorFrame");
            assert!(
                frame.has_frame_cache(),
                "gi_frame introspection must lazily populate frame_cache"
            );
        }

        // Yielding inside an except block lazily allocates GenColdState with exc state.
        let eg_val = interp.lookup_name("eg").unwrap().unwrap();
        let ValueKind::Generator(eg_cell) = eg_val.kind() else {
            panic!("eg must be a generator");
        };
        {
            let borrow = eg_cell.borrow();
            let frame = borrow
                .downcast_ref::<GeneratorFrame>()
                .expect("eg must hold a GeneratorFrame");
            assert!(
                frame.has_exc_state(),
                "generator yielding inside except must persist exc state in GenColdState"
            );
        }
    }

    #[test]
    fn collect_sink_scope_restores_the_previous_sink_on_every_exit() {
        use super::CollectSinkScope;
        use crate::interpreter::{CollectSink, CollectTarget, NumericFold, SumAccumulator};
        use std::ptr::NonNull;

        /// The installed sink as `(frame_regs, is_numeric_fold)`.
        fn installed(interp: &Interpreter) -> Option<(NonNull<Value>, bool)> {
            interp.cold.collect_sink.map(|sink| {
                (
                    sink.frame_regs,
                    matches!(sink.target, CollectTarget::NumericFold(_)),
                )
            })
        }

        let mut interp = Interpreter::default();
        let mut outer_regs = [Value::none()];
        let mut inner_regs = [Value::none()];
        let mut fold_regs = [Value::none()];
        let mut outer_items: Vec<Value> = Vec::new();
        let mut inner_items: Vec<Value> = Vec::new();
        let mut fold = NumericFold(SumAccumulator::Int(0));
        let outer = CollectSink {
            frame_regs: NonNull::from(&mut outer_regs[0]),
            target: CollectTarget::Items(NonNull::from(&mut outer_items)),
        };
        let inner = CollectSink {
            frame_regs: NonNull::from(&mut inner_regs[0]),
            target: CollectTarget::Items(NonNull::from(&mut inner_items)),
        };
        // `sum()`'s numeric fold (#4073) shares the scope and its nesting.
        let folding = CollectSink {
            frame_regs: NonNull::from(&mut fold_regs[0]),
            target: CollectTarget::NumericFold(NonNull::from(&mut fold)),
        };
        assert!(interp.cold.collect_sink.is_none());

        // A drain nested inside a drained body hands the outer sink back.
        {
            let mut scope = CollectSinkScope::enter(&mut interp, outer);
            {
                let nested = CollectSinkScope::enter(&mut scope, inner);
                assert_eq!(installed(&nested), Some((inner.frame_regs, false)));
            }
            assert_eq!(installed(&scope), Some((outer.frame_regs, false)));
            // `sum(g)` inside `list(...)`'s body, with `list(h)` inside `g`.
            {
                let mut summing = CollectSinkScope::enter(&mut scope, folding);
                assert_eq!(installed(&summing), Some((folding.frame_regs, true)));
                {
                    let nested = CollectSinkScope::enter(&mut summing, inner);
                    assert_eq!(installed(&nested), Some((inner.frame_regs, false)));
                }
                assert_eq!(installed(&summing), Some((folding.frame_regs, true)));
            }
            assert_eq!(installed(&scope), Some((outer.frame_regs, false)));
        }
        assert!(interp.cold.collect_sink.is_none());

        // `sum(sum(...) for ...)`: a fold nested inside a fold.
        {
            let mut scope = CollectSinkScope::enter(&mut interp, folding);
            {
                let mut inner_fold = NumericFold(SumAccumulator::Float(0.0, 0.0));
                let nested_sink = CollectSink {
                    frame_regs: NonNull::from(&mut inner_regs[0]),
                    target: CollectTarget::NumericFold(NonNull::from(&mut inner_fold)),
                };
                let nested = CollectSinkScope::enter(&mut scope, nested_sink);
                assert_eq!(installed(&nested), Some((inner.frame_regs, true)));
            }
            assert_eq!(installed(&scope), Some((folding.frame_regs, true)));
        }
        assert!(interp.cold.collect_sink.is_none());

        // A panic unwinding out of the VM entry clears it as well, so the sink
        // never outlives the item buffer or accumulator it points at.
        for sink in [outer, folding] {
            let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _scope = CollectSinkScope::enter(&mut interp, sink);
                std::panic::resume_unwind(Box::new("unwinding through a drain"));
            }));
            assert!(unwound.is_err());
            assert!(interp.cold.collect_sink.is_none());
        }
    }

    #[test]
    fn numeric_fold_takes_only_values_sum_adds_without_python_code() {
        use crate::interpreter::{NumericFold, SumAccumulator};

        fn int_sum(fold: &NumericFold) -> Option<i64> {
            match fold.0 {
                SumAccumulator::Int(sum) => Some(sum),
                _ => None,
            }
        }

        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
class I(int):
    pass

class F(float):
    pass

int_sub = I(3)
float_sub = F(1.5)
big = 2 ** 70
boxed = 2 ** 60
"#,
                None,
                None,
            )
            .expect("fixture classes must build");
        let lookup = |interp: &Interpreter, name: &str| interp.lookup_name(name).unwrap().unwrap();
        let int_sub = lookup(&interp, "int_sub");
        let float_sub = lookup(&interp, "float_sub");
        let big = lookup(&interp, "big");
        let boxed = lookup(&interp, "boxed");

        // Int mode: exact ints (inline or boxed) and bools fold in place.
        let mut fold = NumericFold(SumAccumulator::Int(0));
        assert!(fold.try_add_fast(&Value::int(5)));
        assert!(fold.try_add_fast(&Value::bool_(true)));
        assert!(fold.try_add_fast(&boxed));
        assert_eq!(int_sum(&fold), Some(6 + (1 << 60)));

        // Subclasses, big ints and non-numbers are left to `SumAccumulator::add`
        // with the accumulator untouched.
        for rejected in [
            int_sub.clone(),
            float_sub.clone(),
            big.clone(),
            Value::string("x"),
            Value::none(),
        ] {
            assert!(!fold.try_add_fast(&rejected));
            assert_eq!(int_sum(&fold), Some(6 + (1 << 60)));
        }

        // An overflowing int sum leaves for the generic path, unchanged.
        let mut fold = NumericFold(SumAccumulator::Int(i64::MAX));
        assert!(!fold.try_add_fast(&Value::int(1)));
        assert_eq!(int_sum(&fold), Some(i64::MAX));

        // A float switches to the float mode exactly as `add` does.
        let mut fold = NumericFold(SumAccumulator::Int(1));
        let mut reference = SumAccumulator::Int(1);
        for value in [
            Value::float(1e100),
            Value::float(1.0),
            Value::int(7),
            Value::bool_(true),
            Value::float(-1e100),
        ] {
            assert!(fold.try_add_fast(&value));
            reference.add(&mut interp, value).expect("numeric add");
        }
        match (&fold.0, &reference) {
            (SumAccumulator::Float(sum, comp), SumAccumulator::Float(ref_sum, ref_comp)) => {
                assert_eq!(sum.to_bits(), ref_sum.to_bits());
                assert_eq!(comp.to_bits(), ref_comp.to_bits());
            }
            _ => panic!("both accumulators must be in float mode"),
        }
        assert!(!fold.try_add_fast(&float_sub));
        assert!(!fold.try_add_fast(&big));

        // Generic mode never folds.
        let mut fold = NumericFold(SumAccumulator::Generic(Value::int(0)));
        assert!(!fold.try_add_fast(&Value::int(1)));
        assert!(!fold.try_add_fast(&Value::float(1.0)));
    }

    #[test]
    fn collect_sink_is_cleared_when_a_drained_generator_raises() {
        let mut interp = Interpreter::default();
        let result = interp.exec_source(
            r#"
def inner():
    yield 1
    raise ValueError("inner boom")

def outer():
    yield "a"
    try:
        list(inner())
    except ValueError:
        yield "caught"
    yield "b"

assert list(outer()) == ["a", "caught", "b"]

def boom():
    yield 1
    yield 2
    raise KeyError("boom")

list(boom())
"#,
            None,
            None,
        );
        assert!(result.is_err(), "the KeyError must escape list(boom())");
        assert!(
            interp.cold.collect_sink.is_none(),
            "an error escaping a drain must clear the sink"
        );
        interp
            .exec_source(
                "def g():\n    yield 1\n    yield 2\nassert list(g()) == [1, 2]\n",
                None,
                None,
            )
            .expect("later drains must still work");
        assert!(interp.cold.collect_sink.is_none());

        // `sum()`'s numeric fold (#4073): a nested fold or drain that raises
        // inside a folded body hands the outer fold back, and an error
        // escaping the fold clears the sink.
        let result = interp.exec_source(
            r#"
def inner():
    yield 1
    raise ValueError("inner boom")

def outer():
    yield 1
    try:
        sum(inner())
    except ValueError:
        yield 10
    try:
        list(inner())
    except ValueError:
        yield 100
    yield sum(thousand())
    yield 0.5

def thousand():
    yield 600
    yield 400

assert sum(outer()) == 1111.5
assert list(outer()) == [1, 10, 100, 1000, 0.5]

def mixed():
    yield 1
    yield "a"

try:
    sum(mixed())
except TypeError:
    pass
else:
    raise AssertionError("int + str must raise")

def boom():
    yield 1
    yield 2.5
    raise KeyError("boom")

sum(boom())
"#,
            None,
            None,
        );
        assert!(result.is_err(), "the KeyError must escape sum(boom())");
        assert!(
            interp.cold.collect_sink.is_none(),
            "an error escaping a fold must clear the sink"
        );
        interp
            .exec_source(
                "def g():\n    yield 1\n    yield 2\nassert sum(g()) == 3\nassert list(g()) == [1, 2]\n",
                None,
                None,
            )
            .expect("later folds must still work");
        assert!(interp.cold.collect_sink.is_none());
    }

    #[test]
    fn fncode_heap_bytes_per_insn_budget_and_report() {
        use std::collections::HashSet;
        use std::mem::size_of;
        use std::rc::Rc;

        use crate::bytecode::{
            AttrCacheEntry, BinOpCacheEntry, GlobalCacheEntry, KwCallCacheEntry,
        };

        fn sum_fncode_stats(code: &FnCode) -> (usize, usize, usize, usize) {
            let mut insns = code.insns.len();
            let mut base_heap = code.insns.capacity() * size_of::<Insn>()
                + code.lineno_table.heap_bytes()
                + code.col_table.heap_bytes()
                + code.consts.capacity() * size_of::<Value>()
                + code.names.capacity() * size_of::<pyrust_core::Symbol>()
                + code.global_cache_interest_masks.capacity() * size_of::<u64>();
            let mut cache_heap = code.attr_cache.borrow().heap_bytes()
                + code.global_cache.borrow().capacity() * size_of::<GlobalCacheEntry>()
                + code.global_store_cache.borrow().capacity()
                    * size_of::<crate::bytecode::GlobalStoreCacheEntry>()
                + code.binop_cache.borrow().capacity() * size_of::<BinOpCacheEntry>()
                + code.kwcall_cache.borrow().heap_bytes()
                + code.fmt_spec_cache.borrow().heap_bytes()
                + code.call_builtin_cache.borrow().heap_bytes();
            let mut exc_heap = code.exc_table.capacity() * size_of::<u32>();

            for proto in &code.fn_protos {
                let (i, b, c, e) = sum_fncode_stats(&proto.code);
                insns += i;
                base_heap += b;
                cache_heap += c;
                exc_heap += e;
            }
            (insns, base_heap, cache_heap, exc_heap)
        }

        fn sum_names(code: &FnCode) -> usize {
            code.names.len()
                + code
                    .fn_protos
                    .iter()
                    .map(|p| sum_names(&p.code))
                    .sum::<usize>()
        }

        let src = r#"
class Point:
    __slots__ = ("x", "y")
    def __init__(self, x, y):
        self.x = x
        self.y = y
    def norm2(self):
        return self.x * self.x + self.y * self.y

class Accumulator:
    def __init__(self, init=0.0):
        self.total = init
    def add(self, value, scale=1.0):
        self.total = self.total + value * scale
        return self.total
    def report(self):
        return f"total={self.total:.2f}"

def helper_unused_a(items):
    out = []
    for item in items:
        if item > 0:
            out.append(item * 2)
    return len(out)

def helper_unused_b(a, b, c=1):
    return (a + b) * c

def driver():
    acc = Accumulator(init=1.0)
    pts = [Point(i, i + 1) for i in range(10)]
    for p in pts:
        acc.add(float(p.norm2()), scale=0.5)
    return len(acc.report())

out = driver()
assert out > 0
"#;

        let (tokens, line_nos, cols, cols_end) = crate::lexer::Lexer::new(src)
            .unwrap()
            .into_tokens_with_pos();
        let mut parser = crate::parser::Parser::new_with_pos(tokens, line_nos, cols, cols_end);
        let (stmts, stmt_linenos) = parser.parse_program_with_linenos().unwrap();
        let empty = HashSet::new();
        let names = crate::interpreter::collect_local_names(&[], &stmts, &empty, &empty);
        let local_index = Rc::new(
            (0u32..)
                .zip(names)
                .map(|(slot, name)| (name, slot))
                .collect(),
        );
        let raw = crate::compiler::compile_script_with_linenos(
            &stmts,
            local_index,
            false,
            &stmt_linenos,
            "<test>",
        )
        .unwrap();
        let optimized = crate::optimizer::optimize(raw);

        let (insns, base_heap, cold_cache_heap, cold_exc_heap) = sum_fncode_stats(&optimized);
        assert!(insns > 0);
        assert_eq!(
            cold_cache_heap, 0,
            "cold compiled FnCode must allocate 0 bytes of inline caches"
        );
        assert_eq!(
            cold_exc_heap, 0,
            "handler-free compiled FnCode must allocate 0 bytes for exc_table"
        );
        let cold_total_per_insn =
            (base_heap + cold_cache_heap + cold_exc_heap) as f64 / insns as f64;
        assert!(
            cold_total_per_insn < 80.0,
            "cold FnCode heap bytes/insn regressed to {cold_total_per_insn:.1} B/insn"
        );

        let mut interp = Interpreter::default();
        let mut regs = vec![Value::unset(); optimized.num_regs as usize];
        let regs_slice = unsafe { RegSlice::from_raw(regs.as_mut_ptr(), regs.len()) };
        interp
            .run_bytecode(&optimized, regs_slice)
            .expect("driver workload must execute");

        let (_, _, warm_cache_heap, warm_exc_heap) = sum_fncode_stats(&optimized);
        assert!(
            warm_cache_heap > 0,
            "executing the workload must populate at least one inline cache"
        );
        assert_eq!(warm_exc_heap, 0);
        let warm_cache_per_insn = warm_cache_heap as f64 / insns as f64;
        let warm_total_per_insn =
            (base_heap + warm_cache_heap + warm_exc_heap) as f64 / insns as f64;
        assert!(
            warm_total_per_insn < 85.0,
            "warm FnCode heap bytes/insn regressed to {warm_total_per_insn:.1} B/insn"
        );

        for proto in &optimized.fn_protos {
            if proto.name.starts_with("helper_unused") {
                let (_, _, helper_cache, helper_exc) = sum_fncode_stats(&proto.code);
                assert_eq!(
                    helper_cache, 0,
                    "uncalled function {} must allocate 0 cache bytes",
                    proto.name
                );
                assert_eq!(helper_exc, 0);
            }
        }

        fn sum_debug_bytes(code: &FnCode) -> (usize, usize) {
            let mut lineno_bytes = code.lineno_table.heap_bytes();
            let mut col_bytes = code.col_table.heap_bytes();
            for proto in &code.fn_protos {
                let (l, c) = sum_debug_bytes(&proto.code);
                lineno_bytes += l;
                col_bytes += c;
            }
            (lineno_bytes, col_bytes)
        }

        let (lineno_bytes, col_bytes) = sum_debug_bytes(&optimized);
        let debug_bytes_per_insn = (lineno_bytes + col_bytes) as f64 / insns as f64;
        assert!(
            debug_bytes_per_insn < 10.0,
            "compressed debug tables regressed to {debug_bytes_per_insn:.2} B/insn (dense baseline 20.0 B/insn)"
        );

        let total_names = sum_names(&optimized);
        let legacy_cache_and_exc = insns * (120 + 64 + 48 + 24 + 2 + 4) + total_names * 72;
        let legacy_total_per_insn = (base_heap + legacy_cache_and_exc) as f64 / insns as f64;

        eprintln!(
            "ENTRY SIZES: Insn={} KwCall={} Attr={} CallBuiltin={} FmtSpec={} BinOp={} Global={}",
            size_of::<Insn>(),
            size_of::<KwCallCacheEntry>(),
            size_of::<AttrCacheEntry>(),
            size_of::<crate::interpreter::CallBuiltinCacheEntry>(),
            size_of::<crate::interpreter::FmtSpecCacheEntry>(),
            size_of::<BinOpCacheEntry>(),
            size_of::<GlobalCacheEntry>(),
        );
        eprintln!(
            "DEBUG TABLES (insns={insns}): lineno={:.2} B/insn | col={:.2} B/insn | total={debug_bytes_per_insn:.2} B/insn (dense baseline=20.00 B/insn)",
            lineno_bytes as f64 / insns as f64,
            col_bytes as f64 / insns as f64,
        );
        eprintln!(
            "FNCODE MEM (insns={insns}, names={total_names}): legacy={legacy_total_per_insn:.1} B/insn | cold={cold_total_per_insn:.1} B/insn (cache=0.0 B/insn) | warm={warm_total_per_insn:.1} B/insn (cache={warm_cache_per_insn:.1} B/insn)",
        );
    }

    #[test]
    fn vm_frame_view_and_frame_outcome_sizes_stay_compact() {
        use super::{FrameOutcome, TRAMP_ARENA_CAPACITY, TrampFrame, VmFrameView};
        use std::mem::size_of;

        assert!(
            size_of::<VmFrameView>() <= 56,
            "VmFrameView grew to {} B (guard <= 56 B; keep FrameOwner compact)",
            size_of::<VmFrameView>()
        );
        assert!(
            size_of::<FrameOutcome>() <= 24,
            "FrameOutcome grew to {} B (guard <= 24 B; keep GenSaveState boxed)",
            size_of::<FrameOutcome>()
        );
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(size_of::<VmFrameView>(), 48);
            assert_eq!(size_of::<FrameOutcome>(), 16);
            // The constructor flag (#3567) lives in a spare `dst` bit.
            assert_eq!(size_of::<TrampFrame>(), 88);
        }
        assert!(
            size_of::<TrampFrame>() <= 88,
            "TrampFrame grew to {} B (guard <= 88 B; park loop-iterator slots \
             out of line, #3377)",
            size_of::<TrampFrame>()
        );
        assert_eq!(TRAMP_ARENA_CAPACITY, 16 * 1024);
    }

    #[test]
    fn bound_method_arity_precheck_admits_only_eligible_under_supplied_calls() {
        use super::vm_tramp_arity_may_fit;
        use pyrust_core::UserFunction;

        // Exact arity and an under-supplied call to an eligible callee may
        // enter the gate (#3421); an over-supplied one and any call to an
        // ineligible callee must not.
        assert!(vm_tramp_arity_may_fit(3, 3));
        assert!(vm_tramp_arity_may_fit(3, 2));
        assert!(vm_tramp_arity_may_fit(3, 1));
        assert!(!vm_tramp_arity_may_fit(3, 4));
        assert!(!vm_tramp_arity_may_fit(
            UserFunction::TRAMPOLINE_INELIGIBLE,
            1
        ));
        assert!(!vm_tramp_arity_may_fit(
            UserFunction::TRAMPOLINE_INELIGIBLE,
            2
        ));
    }

    #[test]
    fn precomputed_trampoline_arity_matches_eligibility_rules() {
        use pyrust_core::{UserFunction, ValueKind};

        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
g = 0
def eligible0():
    return 1
def eligible2(a, b):
    return a + b
def eligible_default(a, b=10):
    return a + b
def has_args(*args):
    return args
def has_fixed_and_args(a, b=10, *args):
    return (a, b, args)
def has_args_and_kwargs(*args, **kwargs):
    return (args, kwargs)
def has_fixed_args_kwargs(a, b=10, *args, **kwargs):
    return (a, b, args, kwargs)
def has_args_and_kwonly(*args, k=1):
    return (args, k)
def has_args_kwonly_kwargs(*args, k=1, **kwargs):
    return (args, k, kwargs)
def has_kwargs(**kwargs):
    return kwargs
def has_fixed_and_kwargs(a, b=10, **kwargs):
    return (a, b, kwargs)
def has_kwonly(a, *, b):
    return a + b
def uses_global(x):
    global g
    g = x
    return x
def is_gen(x):
    yield x
async def is_coro(x):
    return x
def has_loop(xs):
    s = 0
    for x in xs:
        s += x
    return s
def has_nested_loops(xs, ys):
    out = []
    for x in xs:
        for y in ys:
            out.append((x, y))
    return out
def has_loop_in_try(xs):
    try:
        for x in xs:
            pass
    finally:
        pass
    return xs
def has_try(x):
    try:
        return 1 // x
    except ZeroDivisionError:
        return 0
def has_own_cell(x):
    def inner(y):
        return x + y
    return inner
closure_no_own_cells = has_own_cell(5)
class C:
    @staticmethod
    def sm(x):
        return x
    @classmethod
    def cm(cls, x):
        return x
sm_fn = C.__dict__['sm']
cm_fn = C.__dict__['cm']
"#,
                None,
                None,
            )
            .expect("definitions must execute");

        let arity_of = |name: &str| -> u16 {
            let val = interp
                .lookup_name(name)
                .expect("lookup succeeds")
                .unwrap_or_else(|| panic!("missing binding {name}"));
            let ValueKind::UserFunction(f) = val.kind() else {
                panic!("{name} must be a UserFunction");
            };
            f.trampoline_arity.get()
        };

        assert_eq!(arity_of("eligible0"), 0);
        assert_eq!(arity_of("eligible2"), 2);
        assert_eq!(arity_of("eligible_default"), 2);
        assert_eq!(arity_of("closure_no_own_cells"), 1);
        assert_eq!(arity_of("has_args"), UserFunction::TRAMPOLINE_VARARGS_FLAG);
        assert_eq!(
            arity_of("has_fixed_and_args"),
            UserFunction::TRAMPOLINE_VARARGS_FLAG | 2
        );
        assert_eq!(
            arity_of("has_args_and_kwargs"),
            UserFunction::TRAMPOLINE_VARARGS_FLAG | UserFunction::TRAMPOLINE_VARKW_FLAG
        );
        assert_eq!(
            arity_of("has_fixed_args_kwargs"),
            UserFunction::TRAMPOLINE_VARARGS_FLAG | UserFunction::TRAMPOLINE_VARKW_FLAG | 2
        );
        assert_eq!(
            arity_of("has_args_and_kwonly"),
            UserFunction::TRAMPOLINE_INELIGIBLE
        );
        assert_eq!(
            arity_of("has_args_kwonly_kwargs"),
            UserFunction::TRAMPOLINE_INELIGIBLE
        );
        assert_eq!(arity_of("has_kwargs"), UserFunction::TRAMPOLINE_VARKW_FLAG);
        assert_eq!(
            arity_of("has_fixed_and_kwargs"),
            UserFunction::TRAMPOLINE_VARKW_FLAG | 2
        );
        assert_eq!(arity_of("has_kwonly"), UserFunction::TRAMPOLINE_INELIGIBLE);
        // A `global` declaration no longer disqualifies a callee (#3423).
        assert_eq!(arity_of("uses_global"), 1);
        assert_eq!(arity_of("is_gen"), UserFunction::TRAMPOLINE_INELIGIBLE);
        assert_eq!(arity_of("is_coro"), UserFunction::TRAMPOLINE_INELIGIBLE);
        // `for` loops no longer disqualify a callee (#3377); a loop wrapped in
        // exception handling still does.
        assert_eq!(arity_of("has_loop"), 1);
        assert_eq!(arity_of("has_nested_loops"), 2);
        assert_eq!(
            arity_of("has_loop_in_try"),
            UserFunction::TRAMPOLINE_INELIGIBLE
        );
        assert_eq!(arity_of("has_try"), UserFunction::TRAMPOLINE_INELIGIBLE);
        assert_eq!(
            arity_of("has_own_cell"),
            UserFunction::TRAMPOLINE_INELIGIBLE
        );
        assert_eq!(arity_of("sm_fn"), UserFunction::TRAMPOLINE_INELIGIBLE);
        assert_eq!(arity_of("cm_fn"), UserFunction::TRAMPOLINE_INELIGIBLE);
    }

    #[test]
    fn shared_tramp_arena_preserves_pointer_stability_across_reentrancy_and_unwind() {
        use super::TRAMP_ARENA_CAPACITY;

        let mut interp = Interpreter::default();
        assert_eq!(interp.tramp_arena.capacity(), 0);

        // 1. Re-entrant native <-> Python callbacks (map / sorted / __getattr__)
        //    with live outer trampolined frames sharing the single tramp_arena.
        interp
            .exec_source(
                r#"
def leaf(x):
    return x * 2 + 1

def deep_tramp(n):
    if n <= 0:
        return 1
    return 1 + deep_tramp(n - 1)

class AttrProxy:
    def __init__(self, bias):
        self.bias = bias
    def __getattr__(self, name):
        return deep_tramp(len(name)) + self.bias

def reentrant_outer(xs, proxy):
    # Outer frame is trampolined; calls into native map/sorted and __getattr__
    # which each open nested VM entries that trampoline onto the same arena.
    mapped = list(map(deep_tramp, xs))
    ordered = sorted(xs, key=leaf, reverse=True)
    attr_val = proxy.abcdef
    return (mapped, ordered, attr_val, deep_tramp(5))

res = reentrant_outer([3, 1, 4, 2], AttrProxy(10))
assert res == ([4, 2, 5, 3], [4, 3, 2, 1], 17, 6), res
"#,
                None,
                None,
            )
            .expect("re-entrant native callbacks must preserve live trampolined frames");

        assert_eq!(interp.tramp_arena.capacity(), TRAMP_ARENA_CAPACITY);
        assert!(interp.tramp_arena.is_empty());
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.gen_drive_stack.is_empty());
        let initial_arena_ptr = interp.tramp_arena.as_ptr();

        // 2. Exception unwinding across nested trampoline entries (caught and uncaught).
        interp
            .exec_source(
                r#"
def boom(n):
    if n <= 0:
        raise ValueError("boom")
    return boom(n - 1)

def key_fn(x):
    if x == 2:
        return boom(4)
    return leaf(x)

def outer_catch(xs):
    try:
        return sorted(xs, key=key_fn)
    except ValueError as e:
        return ("caught", str(e), deep_tramp(6))

caught_res = outer_catch([1, 2, 3])
assert caught_res == ("caught", "boom", 7), caught_res

def outer_tramp_with_inner_catch(x):
    return (x, outer_catch([1, 2, 3]), leaf(x))

assert outer_tramp_with_inner_catch(9) == (9, ("caught", "boom", 7), 19)
"#,
                None,
                None,
            )
            .expect("caught exception unwinding across nested trampoline entries must succeed");

        assert_eq!(interp.tramp_arena.as_ptr(), initial_arena_ptr);
        assert_eq!(interp.tramp_arena.capacity(), TRAMP_ARENA_CAPACITY);
        assert!(interp.tramp_arena.is_empty());
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.gen_drive_stack.is_empty());

        // Uncaught exception escaping nested trampoline entries must still unwind cleanly.
        let uncaught = interp.exec_source(
            r#"
def wrapper_uncaught(xs):
    return sorted(xs, key=key_fn)
wrapper_uncaught([1, 2, 3])
"#,
            None,
            None,
        );
        assert!(uncaught.is_err());
        assert_eq!(interp.tramp_arena.as_ptr(), initial_arena_ptr);
        assert!(interp.tramp_arena.is_empty());
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.gen_drive_stack.is_empty());

        // 3. Interleaved driven generator calling next() on another generator +
        //    trampolined calls + exception unwind (guards `gen_base` / `tramp_base`).
        interp
            .exec_source(
                r#"
def inner_gen(n):
    i = 0
    while i < n:
        yield leaf(i)
        i += 1

def outer_gen(n):
    g = inner_gen(n)
    i = 0
    while i < n:
        v = next(g)
        yield (v, deep_tramp(i))
        i += 1

collected = []
for pair in outer_gen(5):
    collected.append(pair)
assert collected == [(1, 1), (3, 2), (5, 3), (7, 4), (9, 5)], collected

def raising_inner_gen():
    yield leaf(1)
    boom(3)

def outer_gen_err():
    g = raising_inner_gen()
    yield next(g)
    yield next(g)

got = []
try:
    for item in outer_gen_err():
        got.append(item)
except ValueError as e:
    got.append(str(e))
assert got == [3, "boom"], got
"#,
                None,
                None,
            )
            .expect("interleaved driven generators and nested next() must respect gen_base");

        assert_eq!(interp.tramp_arena.as_ptr(), initial_arena_ptr);
        assert!(interp.tramp_arena.is_empty());
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.gen_drive_stack.is_empty());

        // 4. Deep recursion that exhausts TRAMP_ARENA_CAPACITY and falls back to
        //    native frames without reallocating tramp_arena, plus RecursionError.
        //    Keep ~40 live registers across the recursive call so the arena
        //    fills well before the debug-build native stack limit.
        interp
            .exec_source(
                r#"
def wide_rec(n):
    a0 = n + 1
    a1 = n + 2
    a2 = n + 3
    a3 = n + 4
    a4 = n + 5
    a5 = n + 6
    a6 = n + 7
    a7 = n + 8
    a8 = n + 9
    a9 = n + 10
    b0 = a0 + a1
    b1 = a2 + a3
    b2 = a4 + a5
    b3 = a6 + a7
    b4 = a8 + a9
    c0 = b0 + b1
    c1 = b2 + b3
    c2 = c0 + c1 + b4
    d0 = c2 + a0
    d1 = d0 + a1
    d2 = d1 + a2
    d3 = d2 + a3
    d4 = d3 + a4
    d5 = d4 + a5
    d6 = d5 + a6
    d7 = d6 + a7
    d8 = d7 + a8
    d9 = d8 + a9
    if n <= 0:
        return 0
    sub = wide_rec(n - 1)
    check = (
        a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7 + a8 + a9
        + b0 + b1 + b2 + b3 + b4 + c0 + c1 + c2
        + d0 + d1 + d2 + d3 + d4 + d5 + d6 + d7 + d8 + d9
    )
    return sub + (1 if check >= 0 else 0)
"#,
                None,
                None,
            )
            .expect("wide_rec definition must execute");

        let wide_rec_num_regs = {
            let val = interp
                .lookup_name("wide_rec")
                .expect("lookup succeeds")
                .expect("wide_rec defined");
            let pyrust_core::ValueKind::UserFunction(f) = val.kind() else {
                panic!("wide_rec must be a UserFunction");
            };
            assert_eq!(
                f.trampoline_arity.get(),
                1,
                "wide_rec must be trampoline-eligible"
            );
            f.precompiled_code
                .as_deref()
                .and_then(|any| any.downcast_ref::<FnCode>())
                .expect("wide_rec must have precompiled FnCode")
                .num_regs as usize
        };
        let arena_frames = TRAMP_ARENA_CAPACITY / wide_rec_num_regs;
        let overflow_depth = arena_frames + 5;
        let limit = overflow_depth + 5;
        let too_deep = limit + 20;
        assert!(
            overflow_depth * wide_rec_num_regs > TRAMP_ARENA_CAPACITY,
            "test must actually overflow TRAMP_ARENA_CAPACITY"
        );

        interp
            .exec_source(
                &format!(
                    r#"
import sys
old_limit = sys.getrecursionlimit()
sys.setrecursionlimit({limit})
try:
    assert wide_rec({overflow_depth}) == {overflow_depth}

    # Exceed recursion limit across the trampoline + native fallback boundary.
    hit_rec_err = False
    try:
        wide_rec({too_deep})
    except RecursionError:
        hit_rec_err = True
    assert hit_rec_err
finally:
    sys.setrecursionlimit(old_limit)
"#
                ),
                None,
                None,
            )
            .expect("deep recursion overflowing tramp_arena must fall back without reallocating");

        assert_eq!(
            interp.tramp_arena.as_ptr(),
            initial_arena_ptr,
            "tramp_arena must never reallocate once reserved"
        );
        assert_eq!(interp.tramp_arena.capacity(), TRAMP_ARENA_CAPACITY);
        assert!(interp.tramp_arena.is_empty());
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.gen_drive_stack.is_empty());
    }

    /// #3567: `Cls(*args)` on a cached plain-class plan runs its Python
    /// `__init__` on the call trampoline, delivers the allocated instance even
    /// when `__init__` rebinds `self`, raises in the caller for a non-`None`
    /// result, and leaves the arena and frame stack balanced on every exit.
    #[test]
    fn plain_class_init_runs_on_the_call_trampoline() {
        use super::TRAMP_ARENA_CAPACITY;

        let mut interp = Interpreter::default();
        assert_eq!(interp.tramp_arena.capacity(), 0);

        // 1. The only calls here are constructions at one site: the first
        //    installs the plan natively, the later ones must reserve the
        //    arena by entering the trampoline.
        interp
            .exec_source(
                r#"
class Rebind:
    def __init__(self, v):
        self.v = v
        self = 42

made = []
for v in (1, 2, 3):
    made.append(Rebind(v))
"#,
                None,
                None,
            )
            .expect("a planned __init__ must run");
        assert_eq!(
            interp.tramp_arena.capacity(),
            TRAMP_ARENA_CAPACITY,
            "a planned Python __init__ must enter the call trampoline"
        );
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());

        // 2. Rebinding `self`, a non-`None` result, an error inside
        //    `__init__` (which must drop the half-built instance), and
        //    recursive construction all leave the stacks balanced.
        interp
            .exec_source(
                r#"
assert [type(o).__name__ for o in made] == ["Rebind"] * 3, made
assert [o.v for o in made] == [1, 2, 3]

class Bad:
    def __init__(self):
        return 7

def make_bad():
    return Bad()

for _ in range(3):
    try:
        make_bad()
    except TypeError as e:
        assert str(e) == "__init__() should return None, not 'int'", e
    else:
        raise AssertionError("non-None __init__ result must raise")

dropped = []

class Half:
    def __init__(self, tag):
        self.tag = tag
        raise ValueError(tag)

    def __del__(self):
        dropped.append(self.tag)

def make_half(tag):
    return Half(tag)

for tag in range(3):
    try:
        make_half(tag)
    except ValueError:
        pass

class Node:
    def __init__(self, depth):
        self.next = Node(depth - 1) if depth else None

def length(node):
    n = 0
    while node is not None:
        n += 1
        node = node.next
    return n

assert length(Node(100)) == 101

class Summed:
    def __init__(self, rows):
        self.total = 0
        for row in rows:
            for v in row:
                if v < 0:
                    raise ValueError(v)
                self.total += v

def make_sums():
    out = []
    for rows in ([[1, 2], [3]], [], [[4]]):
        out.append(Summed(rows).total)
    return out

assert make_sums() == [6, 0, 4], make_sums()

def make_bad_sum():
    for rows in ([[1]], [[2, -1]]):
        Summed(rows)

try:
    make_bad_sum()
except ValueError as e:
    assert e.args == (-1,), e
dropped_count = len(dropped)
"#,
                None,
                None,
            )
            .expect("constructor trampoline edge cases must hold");
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());
        assert_eq!(
            interp.cold.parked_iter_slots.len(),
            0,
            "a loop-bearing __init__ must hand its caller's iterator slots back"
        );
        let dropped_count = interp
            .lookup_name("dropped_count")
            .expect("lookup succeeds")
            .expect("dropped_count defined");
        assert_eq!(
            dropped_count.as_int(),
            Some(3),
            "an __init__ that raised must release its half-built instance"
        );
    }

    /// #3591: keyword calls to a plain function (`f(a=1)`), a keyword-only
    /// callee, a fused method call (`o.m(a=1)`) and a bound method
    /// (`m = o.m; m(a=1)`) enter the call trampoline once their site's keyword
    /// plan is cached, bind defaults and keyword-only parameters, and leave
    /// the arena and frame stack balanced, also after an error unwinds out
    /// of a keyword-called frame.
    #[test]
    fn keyword_calls_run_on_the_call_trampoline() {
        use super::TRAMP_ARENA_CAPACITY;

        let programs = [
            r#"
def f(a, b=10, *, k=5):
    return a + b + k

out = []
for v in (1, 2, 3):
    out.append(f(a=v))
assert out == [16, 17, 18], out
"#,
            r#"
class P:
    base = 100

    def m(self, a, b=2):
        return self.base + a + b

p = P()
out = []
for v in (1, 2, 3):
    out.append(p.m(a=v))
assert out == [103, 104, 105], out
"#,
            r#"
class P:
    def m(self, a, *, scale=1):
        return a * scale

bound = P().m
out = []
for v in (1, 2, 3):
    out.append(bound(a=v, scale=2))
assert out == [2, 4, 6], out
"#,
        ];
        for source in programs {
            let mut interp = Interpreter::default();
            interp
                .exec_source(source, None, None)
                .expect("keyword calls must run");
            assert_eq!(
                interp.tramp_arena.capacity(),
                TRAMP_ARENA_CAPACITY,
                "a cached keyword call must enter the call trampoline:\n{source}"
            );
            assert!(interp.tramp_stack.is_empty());
            assert!(interp.tramp_arena.is_empty());
        }

        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
def boom(a, b=0):
    return a // b

caught = 0
for v in range(4):
    try:
        boom(a=v, b=v % 2)
    except ZeroDivisionError:
        caught += 1
assert caught == 2, caught

def down(n):
    return down(n=n + 1)

try:
    down(n=0)
except RecursionError:
    caught += 1
assert caught == 3, caught
"#,
                None,
                None,
            )
            .expect("errors out of keyword-called frames must unwind");
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());
    }

    /// #3637: positional and keyword calls into `*args` / `**kwargs` callees
    /// (plain functions, fused method calls and bound methods) enter the call
    /// trampoline, give every call a fresh `**kwargs` dict, and leave the
    /// arena and frame stack balanced, also after errors and the recursion
    /// limit unwind out of variadic frames.
    #[test]
    fn variadic_calls_run_on_the_call_trampoline() {
        use super::TRAMP_ARENA_CAPACITY;

        let programs = [
            r#"
def f(*a, **k):
    k["n"] = len(a)
    return k

out = []
for v in (1, 2, 3):
    out.append(f(v, v))
assert out == [{"n": 2}] * 3, out
assert out[0] is not out[1]
"#,
            r#"
def f(x, /, *a, y=1, **k):
    return (x, a, y, k)

out = []
for v in (1, 2):
    out.append(f(v, x=-v))
assert out == [(1, (), 1, {"x": -1}), (2, (), 1, {"x": -2})], out
"#,
            r#"
class P:
    def m(self, *a, **k):
        return (len(a), k)

p = P()
out = []
for v in (1, 2):
    out.append(p.m(v, v))
    out.append(p.m(v, z=v))
assert out == [(2, {}), (1, {"z": 1}), (2, {}), (1, {"z": 2})], out
"#,
            r#"
class P:
    def m(self, a, **k):
        return (a, k)

bound = P().m
out = []
for v in (1, 2):
    out.append(bound(v, q=v))
assert out == [(1, {"q": 1}), (2, {"q": 2})], out
"#,
        ];
        for source in programs {
            let mut interp = Interpreter::default();
            interp
                .exec_source(source, None, None)
                .expect("variadic calls must run");
            assert_eq!(
                interp.tramp_arena.capacity(),
                TRAMP_ARENA_CAPACITY,
                "a variadic call must enter the call trampoline:\n{source}"
            );
            assert!(interp.tramp_stack.is_empty());
            assert!(interp.tramp_arena.is_empty());
        }

        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
def boom(a, *rest, **k):
    return a // k["d"]

caught = 0
for v in range(4):
    try:
        boom(v, d=v % 2)
    except ZeroDivisionError:
        caught += 1
assert caught == 2, caught

def down(*a, **k):
    return down(1, x=1)

try:
    down()
except RecursionError:
    caught += 1
assert caught == 3, caught
"#,
                None,
                None,
            )
            .expect("errors out of variadic frames must unwind");
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());
    }

    /// #3592: keyword construction `Cls(a=..., b=...)` on a cached plain-class
    /// plan runs its Python `__init__` on the call trampoline (keyword-only
    /// parameters and defaults included), delivers the allocated instance
    /// even when `__init__` rebinds `self`, raises in the caller for a
    /// non-`None` result, and leaves the arena and frame stack balanced.
    #[test]
    fn keyword_plain_class_init_runs_on_the_call_trampoline() {
        use super::TRAMP_ARENA_CAPACITY;

        let programs = [
            r#"
class C:
    def __init__(self, a, b):
        self.a = a
        self.b = b

out = []
for v in (1, 2, 3):
    out.append(C(b=v, a=-v))
assert (out[0].a, out[0].b, out[2].a, out[2].b) == (-1, 1, -3, 3)
"#,
            r#"
class S:
    __slots__ = ("x", "y", "k")

    def __init__(self, x, y=10, *, k=5):
        self.x = x
        self.y = y
        self.k = k
        self = None

out = []
for v in (1, 2, 3):
    out.append(S(v, k=v * 2))
assert (out[0].x, out[0].y, out[0].k, out[2].x, out[2].k) == (1, 10, 2, 3, 6)
"#,
        ];
        for source in programs {
            let mut interp = Interpreter::default();
            interp
                .exec_source(source, None, None)
                .expect("keyword constructions must run");
            assert_eq!(
                interp.tramp_arena.capacity(),
                TRAMP_ARENA_CAPACITY,
                "a cached keyword construction must enter the call trampoline:\n{source}"
            );
            assert!(interp.tramp_stack.is_empty());
            assert!(interp.tramp_arena.is_empty());
        }

        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
class Bad:
    def __init__(self, v):
        return v

def make_bad(v):
    return Bad(v=v)

for _ in range(3):
    try:
        make_bad(7)
    except TypeError as e:
        assert str(e) == "__init__() should return None, not 'int'", e
    else:
        raise AssertionError("non-None __init__ result must raise")
assert type(make_bad(None)).__name__ == "Bad"

dropped = []

class Half:
    def __init__(self, tag):
        self.tag = tag
        raise ValueError(tag)

    def __del__(self):
        dropped.append(self.tag)

def make_half(tag):
    return Half(tag=tag)

for tag in range(3):
    try:
        make_half(tag)
    except ValueError:
        pass
assert sorted(dropped) == [0, 1, 2], dropped
"#,
                None,
                None,
            )
            .expect("keyword constructor frames must unwind and return");
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());
    }

    /// #3377: a callee containing `for` loops runs on the trampoline with its
    /// own iterator slots, and every exit (return, early return out of a live
    /// loop, error unwind, generator-drive unwind) hands the caller's slots
    /// back and leaves the shared stacks balanced.
    #[test]
    fn trampolined_for_loop_callees_swap_iterator_slots() {
        use super::TRAMP_ARENA_CAPACITY;

        let mut interp = Interpreter::default();
        assert_eq!(interp.tramp_arena.capacity(), 0);

        // 1. The arena is reserved only once a call passes the trampoline
        //    gate. The sole call here targets a loop-bearing callee, so a
        //    reserved arena proves that callee was trampolined, not run on the
        //    native fallback.
        interp
            .exec_source(
                r#"
def total(xs):
    s = 0
    for x in xs:
        s += x
    return s

first = total([1, 2, 3])
"#,
                None,
                None,
            )
            .expect("a loop-bearing callee must run on the trampoline");
        assert_eq!(
            interp.tramp_arena.capacity(),
            TRAMP_ARENA_CAPACITY,
            "a callee containing a for-loop must enter the call trampoline"
        );
        let first = interp
            .lookup_name("first")
            .expect("lookup succeeds")
            .expect("first defined");
        assert_eq!(first.as_int(), Some(6));
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());
        assert_eq!(interp.cold.parked_iter_slots.len(), 0);

        // 2. Caller and callee both sit in iterator slot 0 (and the callee
        //    spills to a second slot), so a missing hand-off would resume the
        //    caller's loop on the callee's iterator or on an emptied slot.
        interp
            .exec_source(
                r#"
def pairs(xs, ys):
    out = []
    for x in xs:
        for y in ys:
            out.append((x, y))
    return out

def caller(rows):
    out = []
    for row in rows:
        out.append(total(row))
        for v in row:
            out.append(len(pairs(row, range(v))))
    return out

assert caller([[1, 2], [], [3]]) == [3, 2, 4, 0, 3, 3], caller([[1, 2], [], [3]])

def flatten(tree):
    out = []
    for node in tree:
        if isinstance(node, list):
            for leaf in flatten(node):
                out.append(leaf)
        else:
            out.append(node)
    return out

assert flatten([1, [2, [3, [4]], 5], [[6]]]) == [1, 2, 3, 4, 5, 6]

# Early return out of a live loop drops the callee's iterator and must not
# disturb the caller's.
def first_match(xs, want):
    for x in xs:
        for y in xs:
            if x + y == want:
                return (x, y)
    return None

def scan(targets):
    out = []
    for t in targets:
        out.append(first_match([1, 2, 3], t))
    return out

assert scan([4, 9, 6]) == [(1, 3), None, (3, 3)], scan([4, 9, 6])

# User-defined iterators exercise the per-slot `__next__` cache: caller and
# callee iterate different classes through the same slot index.
class Up:
    def __init__(self, n):
        self.i = 0
        self.n = n
    def __iter__(self):
        return self
    def __next__(self):
        if self.i >= self.n:
            raise StopIteration
        self.i += 1
        return self.i

class Down:
    def __init__(self, n):
        self.n = n
    def __iter__(self):
        return self
    def __next__(self):
        if self.n <= 0:
            raise StopIteration
        self.n -= 1
        return -self.n

def drain_down(n):
    out = []
    for v in Down(n):
        out.append(v)
    return out

def up_calling_down(n):
    out = []
    for v in Up(n):
        out.append((v, drain_down(v)))
    return out

assert up_calling_down(3) == [(1, [0]), (2, [-1, 0]), (3, [-2, -1, 0])]
"#,
                None,
                None,
            )
            .expect("caller loops must resume on their own iterator slots");
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());
        assert_eq!(interp.cold.parked_iter_slots.len(), 0);
        assert!(interp.gen_drive_stack.is_empty());

        // 3. Generators driven from inside a trampolined loop, and an error
        //    that unwinds trampolined loop frames up to a generator consumer
        //    which catches it and keeps iterating on its own slots.
        interp
            .exec_source(
                r#"
def countdown(n):
    for i in range(n, 0, -1):
        yield total([i, i])

def drain(gen):
    out = []
    for v in gen:
        out.append(v)
    return out

def drain_many(sizes):
    out = []
    for n in sizes:
        out.append(drain(countdown(n)))
    return out

assert drain_many([0, 1, 3]) == [[], [2], [6, 4, 2]], drain_many([0, 1, 3])

def explode_at(xs, bad):
    for x in xs:
        if x == bad:
            raise ValueError(x)
    return len(xs)

def exploding_gen(rows, bad):
    for row in rows:
        yield explode_at(row, bad)

def resume_after_unwind(rows):
    log = []
    for bad in (2, 99, 4):
        try:
            for n in exploding_gen(rows, bad):
                log.append(n)
        except ValueError as exc:
            log.append(("caught", exc.args[0]))
        log.append(total([bad, 1]))
    return log

expected = [1, ("caught", 2), 3, 1, 2, 1, 100, 1, 2, ("caught", 4), 5]
assert resume_after_unwind([[1], [2, 3], [4]]) == expected

def gen_that_raises(n):
    for i in range(n):
        yield i
    raise KeyError(n)

def drain_raising(n):
    out = []
    for v in gen_that_raises(n):
        out.append(v)
    return out

def outer_over_raising(sizes):
    out = []
    for n in sizes:
        out.append(drain_raising(n))
    return out
"#,
                None,
                None,
            )
            .expect("generator drives inside trampolined loops must keep slots straight");
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());
        assert_eq!(interp.cold.parked_iter_slots.len(), 0);
        assert!(interp.gen_drive_stack.is_empty());

        // 4. An error escaping every trampolined loop frame (two of them mid
        //    loop, one of those a generator consumer) must unwind cleanly and
        //    leave the interpreter reusable.
        let escaped = interp.exec_source("outer_over_raising([1, 2])\n", None, None);
        assert!(escaped.is_err());
        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());
        assert_eq!(interp.cold.parked_iter_slots.len(), 0);
        assert!(interp.gen_drive_stack.is_empty());
        interp
            .exec_source(
                "assert caller([[4], [5, 6]]) == [4, 4, 11, 10, 12], caller([[4], [5, 6]])\n",
                None,
                None,
            )
            .expect("trampolined loop callees must still work after an escaped error");
    }

    #[test]
    fn load_const_interns_short_strings_at_fncode_build() {
        let src = r#"
def first():
    return "shared_short_key_3157"

def second():
    return "shared_short_key_3157"

assert first() is second()
assert first() == "shared_short_key_3157"
"#;
        let tokens = crate::lexer::Lexer::new(src).unwrap().into_tokens();
        let mut parser = crate::parser::Parser::new(tokens);
        let stmts = parser.parse_program().unwrap();
        let code = crate::compiler::compile_script_with_linenos(
            &stmts,
            std::rc::Rc::new(std::collections::HashMap::new()),
            false,
            &[],
            "<intern-test>",
        )
        .unwrap();
        let optimized = crate::optimizer::optimize(code);
        let first_const = optimized
            .fn_protos
            .iter()
            .find(|p| p.name.as_ref() == "first")
            .and_then(|p| {
                p.code
                    .consts
                    .iter()
                    .find(|v| v.as_str() == Some("shared_short_key_3157"))
            })
            .expect("first() must keep string constant");
        let second_const = optimized
            .fn_protos
            .iter()
            .find(|p| p.name.as_ref() == "second")
            .and_then(|p| {
                p.code
                    .consts
                    .iter()
                    .find(|v| v.as_str() == Some("shared_short_key_3157"))
            })
            .expect("second() must keep string constant");
        assert_eq!(
            first_const.value_id(),
            second_const.value_id(),
            "short string constants across FnCode pools must be pre-interned at build time"
        );

        let mut interp = Interpreter::default();
        interp
            .exec_source(src, None, None)
            .expect("pre-interned LoadConst identity check must succeed");
    }

    fn run_script_with_tracebacks(src: &str, filename: &str) -> crate::error::Result<()> {
        let (tokens, line_nos, cols, cols_end) = crate::lexer::Lexer::new(src)
            .unwrap()
            .into_tokens_with_pos();
        let mut parser = crate::parser::Parser::new_with_pos(tokens, line_nos, cols, cols_end);
        let (stmts, linenos) = parser.parse_program_with_linenos().unwrap();
        let mut interp = Interpreter::default();
        interp.cold.script_filename = Some(std::sync::Arc::from(filename));
        interp.exec_program_with_linenos(&stmts, &linenos, src, false)
    }

    #[test]
    fn lazy_line_resolution_preserves_f_lineno_and_generator_suspended_line() {
        let src = "\
import sys

def tramp_callee(x):
    a = sys._getframe().f_lineno
    gf = sys._getframe
    b = gf().f_lineno
    return (a, b)

def gen_throw_caught():
    try:
        yield 1
    except ValueError as e:
        yield e.__traceback__.tb_lineno

def gen_throw_uncaught():
    yield 10

def sub_gen():
    yield 100

def delegator():
    yield from sub_gen()

# 1. sys._getframe().f_lineno via both CallMethod and Call inside a trampolined callee.
a, b = tramp_callee(1)
assert a == 4, f'expected line 4, got {a}'
assert b == 6, f'expected line 6, got {b}'

# 2. generator.gi_frame.f_lineno before first next() and while suspended.
g_unstarted = gen_throw_uncaught()
assert g_unstarted.gi_frame.f_lineno == 15, g_unstarted.gi_frame.f_lineno
assert next(g_unstarted) == 10
assert g_unstarted.gi_frame.f_lineno == 16, g_unstarted.gi_frame.f_lineno

# 3. generator.throw() caught inside generator reports the yield line (#2445).
g = gen_throw_caught()
assert next(g) == 1
caught_line = g.throw(ValueError('boom'))
assert caught_line == 11, f'expected yield line 11, got {caught_line}'

# 4. generator.throw() escaping generator reports the yield line (#2445).
g2 = gen_throw_uncaught()
assert next(g2) == 10
try:
    g2.throw(RuntimeError('escape'))
except RuntimeError as e:
    tb = e.__traceback__
    lines = []
    while tb is not None:
        lines.append(tb.tb_lineno)
        tb = tb.tb_next
    assert lines[-1] == 16, f'expected yield line 16 at inner frame, got {lines}'

# 5. yield from suspended line parity.
d = delegator()
assert next(d) == 100
assert d.gi_frame.f_lineno == 22, d.gi_frame.f_lineno
";
        run_script_with_tracebacks(src, "<lazy-line-test>")
            .expect("lazy f_lineno and generator suspended_line parity must hold");
    }

    #[test]
    fn lazy_line_and_sparse_col_preserve_pep657_carets_across_trampoline_and_generators() {
        // 1. Trampolined call chain preserves both caller call-site and inner BinOp carets (#2411/#2443).
        let tramp_src = "\
def boom(a, b):
    return a / b

def caller(x):
    return boom(x, 0)

caller(10)
";
        let err = run_script_with_tracebacks(tramp_src, "<pep657-tramp>")
            .expect_err("must raise ZeroDivisionError");
        let rendered = err.to_string();
        assert!(
            rendered.contains("line 7")
                && rendered.contains("line 5")
                && rendered.contains("line 2"),
            "all traceback lines must be preserved:\n{rendered}"
        );
        assert!(
            rendered.contains("~~~~^~~~~") || rendered.contains("~~^~~") || rendered.contains("^"),
            "PEP 657 carets must be rendered across trampolined frames:\n{rendered}"
        );
        assert!(
            rendered.contains("caller(10)") && rendered.contains("boom(x, 0)"),
            "caller source lines must appear in traceback:\n{rendered}"
        );

        // 2. Generator driven via `for` (gen-drive trampoline) preserves yield-body PEP 657 caret (#2904).
        let gen_src = "\
def gen():
    yield 1 / 0

def drive():
    for v in gen():
        pass

drive()
";
        let err2 = run_script_with_tracebacks(gen_src, "<pep657-gen>")
            .expect_err("must raise ZeroDivisionError");
        let rendered2 = err2.to_string();
        assert!(
            rendered2.contains("line 2")
                && rendered2.contains("line 5")
                && rendered2.contains("line 8"),
            "generator-drive traceback lines must be preserved:\n{rendered2}"
        );
        assert!(
            rendered2.contains("~~^~~"),
            "generator yield 1 / 0 must preserve PEP 657 caret:\n{rendered2}"
        );

        // 3. Inlined list comprehension preserves PEP 657 caret without synthetic <listcomp> frame (#2993).
        let comp_src = "\
def f():
    return [1 / x for x in [0]]

f()
";
        let err3 = run_script_with_tracebacks(comp_src, "<pep657-comp>")
            .expect_err("must raise ZeroDivisionError");
        let rendered3 = err3.to_string();
        assert!(
            !rendered3.contains("<listcomp>"),
            "inlined comprehension must omit synthetic <listcomp> frame:\n{rendered3}"
        );
        assert!(
            rendered3.contains("line 2") && rendered3.contains("~~^~~"),
            "inlined comprehension must preserve line and PEP 657 caret:\n{rendered3}"
        );
    }

    #[test]
    fn bound_builtin_method_call_site_populates_and_hits_cache() {
        assert!(
            std::mem::size_of::<crate::interpreter::DirectBoundMethod>() <= 8,
            "DirectBoundMethod must stay <= 8 B (got {})",
            std::mem::size_of::<crate::interpreter::DirectBoundMethod>()
        );
        assert!(
            std::mem::size_of::<BuiltinCallProbe>() <= 16,
            "BuiltinCallProbe must stay <= 16 B (got {})",
            std::mem::size_of::<BuiltinCallProbe>()
        );
        assert!(
            std::mem::size_of::<crate::interpreter::CallBuiltinCacheEntry>() <= 16,
            "CallBuiltinCacheEntry must stay <= 16 B (got {})",
            std::mem::size_of::<crate::interpreter::CallBuiltinCacheEntry>()
        );
        let xs = Value::list(vec![Value::int(1)]);
        let ap1 = pyrust_builtins::bound_method::bound_method("append", xs.clone());
        let code = call_code(1);

        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&code, 0, &ap1, &[Value::int(2)]),
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::BoundMethod)
        ));
        let first = execute_call(&code, ap1.clone(), vec![Value::int(2)])
            .expect("cold bound list.append call must succeed");
        assert_eq!(first, Value::none());
        assert!(matches!(
            code.call_builtin_cache.borrow().get(0),
            Some(crate::interpreter::CallBuiltinCacheEntry::BoundMethod(_))
        ));

        // Same bound method object hits by state_ptr identity.
        let warm_same = Interpreter::probe_builtin_vectorcall(&code, 0, &ap1, &[Value::int(3)]);
        assert!(matches!(warm_same, BuiltinCallProbe::BoundMethod(_)));
        let res = execute_call_with_probe(&code, ap1.clone(), vec![Value::int(3)], warm_same)
            .expect("warm bound list.append hit must succeed");
        assert_eq!(res, Value::none());
        assert_eq!(xs.list_with(|items| items.len()), Some(3));

        // A second distinct list's bound `.append` hits by shape without missing.
        let ys = Value::list(Vec::new());
        let ap2 = pyrust_builtins::bound_method::bound_method("append", ys.clone());
        let warm_other = Interpreter::probe_builtin_vectorcall(&code, 0, &ap2, &[Value::int(9)]);
        assert!(matches!(warm_other, BuiltinCallProbe::BoundMethod(_)));
        let res2 = execute_call_with_probe(&code, ap2, vec![Value::int(9)], warm_other)
            .expect("shape-matched bound list.append hit must mutate second receiver");
        assert_eq!(res2, Value::none());
        assert_eq!(ys.list_with(|items| items.len()), Some(1));
        assert_eq!(xs.list_with(|items| items.len()), Some(3));

        // Bound `__len__` populates and hits the direct len handle.
        let len_fn = pyrust_builtins::bound_method::bound_method("__len__", xs.clone());
        let len_code = call_code(0);
        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&len_code, 0, &len_fn, &[]),
            BuiltinCallProbe::EligibleMiss(BuiltinCallCacheMiss::BoundMethod)
        ));
        let len1 = execute_call(&len_code, len_fn.clone(), Vec::new())
            .expect("cold bound list.__len__ call must succeed");
        assert_eq!(len1, Value::int(3));
        assert!(matches!(
            Interpreter::probe_builtin_vectorcall(&len_code, 0, &len_fn, &[]),
            BuiltinCallProbe::BoundMethod(_)
        ));

        // Explicit descriptor bindings (`target_descriptor.is_some()`) stay uncached.
        let desc_bound = pyrust_builtins::bound_method::bound_method_for_descriptor(
            "append",
            xs.clone(),
            "list.append",
        );
        let desc_code = call_code(1);
        let res_desc = execute_call(&desc_code, desc_bound, vec![Value::int(4)])
            .expect("explicit descriptor bound method must execute on generic path");
        assert_eq!(res_desc, Value::none());
        assert!(matches!(
            desc_code.call_builtin_cache.borrow().get(0),
            None | Some(crate::interpreter::CallBuiltinCacheEntry::Empty)
        ));
        assert_eq!(xs.list_with(|items| items.len()), Some(4));
    }

    #[test]
    fn bound_builtin_method_call_sites_preserve_cpython_semantics() {
        let src = r#"
from collections import deque
import sys

# 1. Hoisted exact-container and deque bound methods + receiver identity on rebind.
orig = []
ap = orig.append
orig = []
for i in range(5):
    ap(i)
assert orig == [], f"rebound variable must not be mutated: {orig}"
assert ap.__self__ == [0, 1, 2, 3, 4]

pop = ap.__self__.pop
assert pop() == 4
assert pop() == 3
assert pop(0) == 0
assert ap.__self__ == [1, 2]
assert pop() == 2
assert pop() == 1
try:
    pop()
    assert False, "expected IndexError on empty list.pop()"
except IndexError as e:
    assert "pop from empty list" in str(e)

# dict.get (1-arg, 2-arg, dynamic __eq__/__hash__ key)
class CustomKey:
    def __init__(self, v):
        self.v = v
    def __hash__(self):
        return hash(self.v)
    def __eq__(self, other):
        if isinstance(other, CustomKey):
            return self.v == other.v
        return self.v == other

d = {1: "one", "a": 10}
g = d.get
for _ in range(5):
    assert g(1) == "one"
    assert g(2) is None
    assert g(2, "missing") == "missing"
    assert g("a", 0) == 10
d2 = {CustomKey(7): "seven"}
g2 = d2.get
for _ in range(3):
    assert g2(CustomKey(7)) == "seven"
    assert g2(7) == "seven"
    assert g2(8, "no") == "no"

# set.add (int, str, tuple)
s = set()
sa = s.add
for i in range(4):
    sa(i)
    sa(f"k{i}")
    sa((i, i + 1))
assert len(s) == 12 and 3 in s and "k2" in s and (1, 2) in s

# str.split / str.join
text = "a,b,c"
sp = text.split
for _ in range(4):
    assert sp(",") == ["a", "b", "c"]
ws = "  x  y  "
wsp = ws.split
for _ in range(4):
    assert wsp() == ["x", "y"]
jn = "-".join
for _ in range(4):
    assert jn(["a", "b"]) == "a-b"
    assert jn(("c", "d")) == "c-d"
    assert jn(ch for ch in "ef") == "e-f"

# __len__ across all cached exact types
dq = deque([10, 20, 30])
for obj, expected in [
    ([1, 2, 3], 3),
    ((1, 2), 2),
    ({"a": 1, "b": 2, "c": 3, "d": 4}, 4),
    ({1, 2, 3}, 3),
    ("héllo", 5),
    (b"abcd", 4),
    (range(10), 10),
    (dq, 3),
]:
    f = obj.__len__
    for _ in range(4):
        assert f() == expected, f"wrong __len__ for {obj!r}"

# deque.append / appendleft / pop / popleft including maxlen eviction & empty IndexError
dq2 = deque(maxlen=3)
da = dq2.append
dal = dq2.appendleft
dp = dq2.pop
dpl = dq2.popleft
for i in range(5):
    da(i)
assert list(dq2) == [2, 3, 4]
dal(99)
assert list(dq2) == [99, 2, 3]
assert dpl() == 99
assert dp() == 3
assert dpl() == 2
try:
    dpl()
    assert False, "expected IndexError on empty deque.popleft()"
except IndexError as e:
    assert str(e) == "pop from an empty deque"

# 2. Subclass receivers (overridden & inherited) keep subclass behavior.
class SubListOver(list):
    def append(self, x):
        super().append(x * 10)
    def __len__(self):
        return 777

class SubListInh(list):
    pass

class SubDequeOver(deque):
    def append(self, x):
        super().append(x + 100)

class SubDequeInh(deque):
    pass

slo = SubListOver()
ap_slo = slo.append
len_slo = slo.__len__
for i in range(3):
    ap_slo(i)
    assert len_slo() == 777
assert list(slo) == [0, 10, 20]

sli = SubListInh()
ap_sli = sli.append
len_sli = sli.__len__
for i in range(3):
    ap_sli(i)
assert list(sli) == [0, 1, 2]
assert len_sli() == 3

sdo = SubDequeOver()
da_sdo = sdo.append
for i in range(3):
    da_sdo(i)
assert list(sdo) == [100, 101, 102]

sdi = SubDequeInh()
da_sdi = sdi.append
dpl_sdi = sdi.popleft
for i in range(3):
    da_sdi(i)
assert dpl_sdi() == 0
assert list(sdi) == [1, 2]

# 3. Polymorphic call site switching across bound methods, Python functions, builtins, classes.
def poly_call(fn, x):
    return fn(x)

p_list = []
p_set = set()
p_dq = deque()
class Box:
    def __init__(self, v):
        self.v = v

assert poly_call(p_list.append, 1) is None
assert poly_call(p_list.append, 2) is None
assert poly_call(p_set.add, 3) is None
assert poly_call(p_dq.append, 4) is None
assert poly_call(lambda z: z + 5, 6) == 11
assert poly_call(len, [1, 2, 3]) == 3
assert poly_call(Box, 9).v == 9
assert poly_call(p_list.append, 5) is None
assert p_list == [1, 2, 5] and p_set == {3} and list(p_dq) == [4]

# 4. Exact arity error parity (matching uncached / CallMethod and CPython TypeErrors).
def capture_err(thunk):
    try:
        thunk()
    except Exception as e:
        return (type(e).__name__, str(e))
    assert False, "expected exception"

def warm_then_err(fn, good_args, bad_args, expected_type, expected_substr):
    for _ in range(3):
        fn(*good_args)
    if len(bad_args) == 0:
        got = capture_err(lambda: fn())
    elif len(bad_args) == 1:
        got = capture_err(lambda: fn(bad_args[0]))
    elif len(bad_args) == 2:
        got = capture_err(lambda: fn(bad_args[0], bad_args[1]))
    else:
        got = capture_err(lambda: fn(bad_args[0], bad_args[1], bad_args[2]))
    assert got[0] == expected_type, f"got {got!r}, expected type {expected_type!r}"
    assert expected_substr in got[1], f"got {got!r}, expected substring {expected_substr!r}"
    return got

t_list = []
t_dict = {1: 2}
t_set = set()
t_dq = deque([1, 2, 3, 4])

warm_then_err(t_list.append, (1,), (1, 2), "TypeError", "list.append() takes exactly one argument (2 given)")
warm_then_err(t_list.__len__, (), (1,), "TypeError", "expected 0 arguments, got 1")
warm_then_err((1, 2).__len__, (), (1,), "TypeError", "expected 0 arguments, got 1")
warm_then_err(t_dict.__len__, (), (1,), "TypeError", "expected 0 arguments, got 1")
warm_then_err(t_set.__len__, (), (1,), "TypeError", "expected 0 arguments, got 1")
warm_then_err("ab".__len__, (), (1,), "TypeError", "expected 0 arguments, got 1")
warm_then_err(b"ab".__len__, (), (1,), "TypeError", "expected 0 arguments, got 1")
warm_then_err(range(3).__len__, (), (1,), "TypeError", "expected 0 arguments, got 1")
warm_then_err(t_dq.append, (1,), (), "TypeError", "append() takes")
warm_then_err(t_dq.append, (1,), (1, 2), "TypeError", "append() takes")
warm_then_err(t_dq.popleft, (), (1,), "TypeError", "popleft() takes no arguments")
warm_then_err(t_dict.get, (1,), (1, 2, 3), "TypeError", "get expected at most 2 arguments, got 3")
warm_then_err(t_set.add, (1,), (1, 2), "TypeError", "set.add() takes exactly one argument (2 given)")

# Arity errors on warmed bound methods must match direct CallMethod byte-for-byte.
ap0 = t_list.append
for i in range(3):
    ap0(i)
assert capture_err(lambda: ap0()) == capture_err(lambda: t_list.append())
assert capture_err(lambda: ap0(1, 2)) == capture_err(lambda: t_list.append(1, 2))
g0 = t_dict.get
for _ in range(3):
    g0(1)
assert capture_err(lambda: g0()) == capture_err(lambda: t_dict.get())
assert capture_err(lambda: g0(1, 2, 3)) == capture_err(lambda: t_dict.get(1, 2, 3))
sa0 = t_set.add
for i in range(3):
    sa0(i)
assert capture_err(lambda: sa0()) == capture_err(lambda: t_set.add())
assert capture_err(lambda: sa0(1, 2)) == capture_err(lambda: t_set.add(1, 2))
da0 = t_dq.append
for i in range(3):
    da0(i)
assert capture_err(lambda: da0()) == capture_err(lambda: t_dq.append())
assert capture_err(lambda: da0(1, 2)) == capture_err(lambda: t_dq.append(1, 2))
dpl0 = t_dq.popleft
dpl0()
assert capture_err(lambda: dpl0(1)) == capture_err(lambda: t_dq.popleft(1))

# 5. Profiling hook active does not break warmed bound builtin method call sites.
prof_out = []
prof_ap = prof_out.append
def run_prof(n):
    for i in range(n):
        prof_ap(i)

run_prof(3)
events = []
sys.setprofile(lambda frame, event, arg: events.append(event))
try:
    run_prof(3)
finally:
    sys.setprofile(None)
assert prof_out == [0, 1, 2, 0, 1, 2]
"#;
        run_script_with_tracebacks(src, "<bound-builtin-call-cache>")
            .expect("bound builtin call site semantics must match CPython");
    }

    #[test]
    fn direct_unary_len_call_bypasses_call_builtin_cache_for_exact_containers() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let code = call_code(1);
        // Holding an exclusive borrow of `call_builtin_cache` proves that every
        // exact builtin container takes the zero-dispatch shortcut without even
        // probing the per-PC call cache (#3679).
        let _exclusive_cache_borrow = code.call_builtin_cache.borrow_mut();

        let dict = Value::dict(pyrust_core::PyDict::with_capacity_and_hasher(
            2,
            Default::default(),
        ));
        dict.dict_insert(pyrust_core::PyKey::str_from("a"), Value::int(1))
            .expect("dict insert");
        dict.dict_insert(pyrust_core::PyKey::str_from("b"), Value::int(2))
            .expect("dict insert");

        let mut set_items = pyrust_core::PySet::with_capacity_and_hasher(4, Default::default());
        for i in 0..4 {
            set_items.insert(pyrust_core::PyKey::Int(i));
        }
        let set = Value::set(set_items);

        let mut fs_items = pyrust_core::PySet::with_capacity_and_hasher(2, Default::default());
        fs_items.insert(pyrust_core::PyKey::Int(1));
        fs_items.insert(pyrust_core::PyKey::Int(2));

        let mut deque_class_attrs = indexmap::IndexMap::new();
        deque_class_attrs.insert(
            "__len__".to_string(),
            Value::builtin_function(pyrust_builtins::deque_storage::DEQUE_LEN_BUILTIN_NAME),
        );
        let deque_class = Rc::new(RefCell::new(pyrust_core::PyClass::new(
            "deque",
            "deque",
            Some(crate::interpreter::object_class_singleton()),
            deque_class_attrs,
        )));
        let mut deque_attrs = pyrust_core::InstanceAttrs::new();
        deque_attrs.insert_slot(
            "_items",
            pyrust_builtins::deque_storage::deque_storage(vec![
                Value::int(10),
                Value::int(20),
                Value::int(30),
                Value::int(40),
                Value::int(50),
                Value::int(60),
            ]),
        );
        let deque_val = Value::py_instance(Rc::new(RefCell::new(pyrust_core::PyInstance {
            class: deque_class,
            attrs: deque_attrs,
        })));

        let cases: Vec<(Value, i64)> = vec![
            (
                Value::list(vec![Value::int(1), Value::int(2), Value::int(3)]),
                3,
            ),
            (Value::tuple(Vec::new()), 0),
            (Value::tuple(vec![Value::int(1)]), 1),
            (Value::tuple(vec![Value::int(1), Value::int(2)]), 2),
            (
                Value::tuple(vec![Value::int(1), Value::int(2), Value::int(3)]),
                3,
            ),
            (
                Value::tuple(vec![
                    Value::int(1),
                    Value::int(2),
                    Value::int(3),
                    Value::int(4),
                    Value::int(5),
                ]),
                5,
            ),
            (Value::string("abc"), 3),
            (Value::string("abcdefghij"), 10),
            (Value::string("こんにちは世界"), 7),
            (Value::bytes(b"hello".to_vec()), 5),
            (dict, 2),
            (set, 4),
            (Value::range(0, 10, 2), 5),
            (Value::range(10, 0, 1), 0),
            (pyrust_builtins::bytearray::bytearray(b"abcdef".to_vec()), 6),
            (pyrust_builtins::frozenset::frozenset(fs_items), 2),
            (deque_val, 6),
        ];

        for (container, expected) in cases {
            let result = execute_call(&code, Value::builtin_function("len"), vec![container])
                .expect("zero-dispatch len() must succeed without touching call_builtin_cache");
            assert_eq!(result.as_int(), Some(expected));
        }
    }

    #[test]
    fn direct_unary_len_call_falls_back_on_overflow_and_non_containers() {
        let code = call_code(1);
        let overflow_range = Value::range(-(1_i64 << 62), 1_i64 << 62, 1);
        let err = execute_call(&code, Value::builtin_function("len"), vec![overflow_range])
            .expect_err("overflowing range length must fall back and raise OverflowError");
        assert!(err.class_name_is("OverflowError"));

        let err = execute_call(&code, Value::builtin_function("len"), vec![Value::int(42)])
            .expect_err("len(int) must fall back and raise TypeError");
        assert!(err.class_name_is("TypeError"));
    }

    /// The exact-dict `GetItem` / `SetItem` probes (#3722) answer only when no
    /// Python code can be involved, and decline every other register shape
    /// without touching it.
    #[test]
    fn exact_dict_item_probes_decline_shapes_needing_python_semantics() {
        use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, PyKey};
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut items = PyDict::default();
        items.insert(PyKey::Int(1), Value::string("one"));
        items.insert(PyKey::str_from("name"), Value::int(2));
        let dict = Value::dict(items);
        let unset = Value::unset();

        let hit = try_exact_dict_get_item(&dict, &Value::bool_(true));
        assert_eq!(hit.as_ref().and_then(Value::as_str), Some("one"));
        let hit = try_exact_dict_get_item(&dict, &Value::string("name"));
        assert_eq!(hit.and_then(|v| v.as_int()), Some(2));
        // A miss is left to the generic path, which raises KeyError(key).
        assert!(try_exact_dict_get_item(&dict, &Value::int(3)).is_none());
        assert!(try_exact_dict_get_item(&dict, &unset).is_none());
        assert!(try_exact_dict_get_item(&unset, &Value::int(1)).is_none());
        let list = Value::list(vec![Value::int(0)]);
        assert!(try_exact_dict_get_item(&list, &Value::int(0)).is_none());
        // Unhashable keys raise through the generic path.
        assert!(try_exact_dict_get_item(&dict, &Value::list(Vec::new())).is_none());

        assert!(try_exact_dict_set_item(
            &dict,
            &Value::int(5),
            &Value::int(50)
        ));
        assert!(!try_exact_dict_set_item(&dict, &Value::int(6), &unset));
        assert!(!try_exact_dict_set_item(&dict, &unset, &Value::int(6)));
        assert!(!try_exact_dict_set_item(
            &list,
            &Value::int(0),
            &Value::int(6)
        ));
        assert_eq!(dict.dict_len(), Some(3));

        // An Object key may be Python-equal to any primitive probe, so even a
        // native hit must go through `__eq__`.
        let class = Rc::new(RefCell::new(PyClass::new(
            "K",
            "K",
            None,
            Default::default(),
        )));
        let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
            class,
            attrs: InstanceAttrs::new(),
        })));
        let mut items = PyDict::default();
        items.insert(PyKey::Int(1), Value::int(10));
        items.insert(
            PyKey::Object {
                hash: 1,
                value: instance.clone(),
            },
            Value::int(20),
        );
        let mixed = Value::dict(items);
        assert!(try_exact_dict_get_item(&mixed, &Value::int(1)).is_none());
        assert!(!try_exact_dict_set_item(
            &mixed,
            &Value::int(1),
            &Value::int(11)
        ));
        assert!(try_exact_dict_get_item(&dict, &instance).is_none());
        assert!(!try_exact_dict_set_item(&dict, &instance, &Value::int(1)));
        assert_eq!(
            mixed.dict_with(|d| d.get(&PyKey::Int(1)).and_then(Value::as_int)),
            Some(Some(10))
        );
    }

    /// Issue #3800: float and mixed int/float comparisons in `CmpJumpIf*` and
    /// `CmpJumpIf*Const` stay on the fast path while preserving exact IEEE-754
    /// and CPython 3.12.3 semantics and declining shapes that need slow-path
    /// dispatch (`BigInt`, subclasses, `bool`, `Pow`, div-by-zero).
    #[test]
    fn float_and_mixed_cmp_jump_fast_path_semantics_3800() {
        use crate::ast::BinaryOp;
        use crate::value::{InstanceAttrs, PyBigInt, PyClass, PyInstance};
        use std::cell::RefCell;
        use std::rc::Rc;

        assert_eq!(std::mem::size_of::<Insn>(), 16);
        assert_eq!(std::mem::size_of::<super::TrampFrame>(), 88);

        let all_cmp = |l: &Value, r: &Value| {
            let ops = [
                BinaryOp::Eq,
                BinaryOp::Ne,
                BinaryOp::Lt,
                BinaryOp::Le,
                BinaryOp::Gt,
                BinaryOp::Ge,
            ];
            let reg: Vec<Option<bool>> = ops
                .iter()
                .map(|&op| super::try_integer_compare_fast(l, r, op))
                .collect();
            let cst: Vec<Option<bool>> = ops
                .iter()
                .map(|&op| super::try_constant_compare_fast(l, r, op))
                .collect();
            assert_eq!(reg, cst, "reg and const fast paths must agree");
            reg
        };

        // Plain float-float: ordering, equality, -0.0, NaN, +-inf.
        assert_eq!(
            all_cmp(&Value::float(1.5), &Value::float(2.5)),
            vec![
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(false),
                Some(false)
            ]
        );
        assert_eq!(
            all_cmp(&Value::float(2.5), &Value::float(1.5)),
            vec![
                Some(false),
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(true)
            ]
        );
        assert_eq!(
            all_cmp(&Value::float(-0.0), &Value::float(0.0)),
            vec![
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(false),
                Some(true)
            ]
        );
        for (l, r) in [
            (Value::float(f64::NAN), Value::float(f64::NAN)),
            (Value::float(f64::NAN), Value::float(1.0)),
            (Value::float(1.0), Value::float(f64::NAN)),
            (Value::float(f64::NAN), Value::float(f64::INFINITY)),
            (Value::int(1), Value::float(f64::NAN)),
            (Value::float(f64::NAN), Value::int(1)),
            (Value::int((1i64 << 53) + 1), Value::float(f64::NAN)),
            (Value::float(f64::NAN), Value::int((1i64 << 53) + 1)),
        ] {
            assert_eq!(
                all_cmp(&l, &r),
                vec![
                    Some(false),
                    Some(true),
                    Some(false),
                    Some(false),
                    Some(false),
                    Some(false)
                ]
            );
        }
        assert_eq!(
            all_cmp(
                &Value::float(f64::NEG_INFINITY),
                &Value::float(f64::INFINITY)
            ),
            vec![
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(false),
                Some(false)
            ]
        );
        assert_eq!(
            all_cmp(&Value::float(f64::INFINITY), &Value::float(f64::INFINITY)),
            vec![
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(false),
                Some(true)
            ]
        );

        // Mixed int-float and float-int, including exact precision past 2^53.
        assert_eq!(
            all_cmp(&Value::int(0), &Value::float(-0.0)),
            vec![
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(false),
                Some(true)
            ]
        );
        assert_eq!(
            all_cmp(&Value::float(-0.5), &Value::int(0)),
            vec![
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(false),
                Some(false)
            ]
        );
        let i53_plus_1 = Value::int((1i64 << 53) + 1);
        let f53 = Value::float((1i64 << 53) as f64);
        assert_eq!(
            all_cmp(&i53_plus_1, &f53),
            vec![
                Some(false),
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(true)
            ]
        );
        assert_eq!(
            all_cmp(&f53, &i53_plus_1),
            vec![
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(false),
                Some(false)
            ]
        );
        let neg_i53_minus_1 = Value::int(-(1i64 << 53) - 1);
        let neg_f53 = Value::float((-(1i64 << 53)) as f64);
        assert_eq!(
            all_cmp(&neg_i53_minus_1, &neg_f53),
            vec![
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(false),
                Some(false)
            ]
        );
        assert_eq!(
            all_cmp(
                &Value::int(i64::MAX),
                &Value::float(9_223_372_036_854_775_808.0)
            ),
            vec![
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(false),
                Some(false)
            ]
        );
        assert_eq!(
            all_cmp(
                &Value::int(i64::MAX),
                &Value::float(9_223_372_036_854_774_784.0)
            ),
            vec![
                Some(false),
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(true)
            ]
        );
        assert_eq!(
            all_cmp(&Value::int(i64::MIN), &Value::float(i64::MIN as f64)),
            vec![
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(false),
                Some(true)
            ]
        );
        assert_eq!(
            all_cmp(&Value::int(i64::MAX), &Value::float(f64::INFINITY)),
            vec![
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(false),
                Some(false)
            ]
        );
        assert_eq!(
            all_cmp(&Value::int(i64::MIN), &Value::float(f64::NEG_INFINITY)),
            vec![
                Some(false),
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(true)
            ]
        );

        // Float arithmetic truthiness still works and errors/Pow decline.
        assert_eq!(
            super::try_integer_compare_fast(&Value::float(1.5), &Value::float(1.5), BinaryOp::Sub),
            Some(false)
        );
        assert_eq!(
            super::try_integer_compare_fast(
                &Value::float(f64::NAN),
                &Value::float(1.0),
                BinaryOp::Add
            ),
            Some(true)
        );
        assert_eq!(
            super::try_integer_compare_fast(&Value::float(1.0), &Value::float(0.0), BinaryOp::Mod),
            None
        );
        assert_eq!(
            super::try_integer_compare_fast(&Value::float(-1.0), &Value::float(0.5), BinaryOp::Pow),
            None
        );

        // BigInt beyond i64, bool, and PyInstance (e.g. float subclass) decline to slow path.
        let huge = Value::bigint(PyBigInt::from(1u8) << 100);
        assert_eq!(all_cmp(&huge, &Value::float(f64::INFINITY)), vec![None; 6]);
        assert_eq!(all_cmp(&Value::float(1.0), &huge), vec![None; 6]);
        assert_eq!(
            all_cmp(&Value::bool_(true), &Value::float(1.0)),
            vec![None; 6]
        );
        assert_eq!(
            all_cmp(&Value::float(1.0), &Value::bool_(true)),
            vec![None; 6]
        );

        let class = Rc::new(RefCell::new(PyClass::new(
            "MyFloat",
            "MyFloat",
            None,
            Default::default(),
        )));
        let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
            class,
            attrs: InstanceAttrs::new(),
        })));
        assert_eq!(all_cmp(&inst, &Value::float(1.0)), vec![None; 6]);
        assert_eq!(all_cmp(&Value::float(1.0), &inst), vec![None; 6]);
        assert_eq!(all_cmp(&inst, &Value::int(1)), vec![None; 6]);
    }

    /// End-to-end VM execution of fused float `CmpJump` (including subclass
    /// fallback) via real compiled Python functions (#3800).
    #[test]
    fn float_cmp_jump_subclass_and_precision_end_to_end_3800() {
        let mut interp = Interpreter::default();
        let src = r#"
calls = []

class WeirdFloat(float):
    def __lt__(self, other):
        calls.append(("lt", float(self), other))
        return False
    def __le__(self, other):
        calls.append(("le", float(self), other))
        return False
    def __gt__(self, other):
        calls.append(("gt", float(self), other))
        return True
    def __ge__(self, other):
        calls.append(("ge", float(self), other))
        return True
    def __eq__(self, other):
        calls.append(("eq", float(self), other))
        return True
    def __ne__(self, other):
        calls.append(("ne", float(self), other))
        return False

def check_subclass(x, y):
    out = []
    out.append(1 if x < y else 0)
    out.append(1 if x <= y else 0)
    out.append(1 if x > y else 0)
    out.append(1 if x >= y else 0)
    out.append(1 if x == y else 0)
    out.append(1 if x != y else 0)
    out.append(1 if x < 10.0 else 0)
    out.append(1 if x > 10.0 else 0)
    out.append(1 if x == 10.0 else 0)
    return out

sub_out = check_subclass(WeirdFloat(1.0), 2.0)

def check_big_precision():
    i = (1 << 53) + 1
    f = float(1 << 53)
    res = []
    res.append(1 if i > f else 0)
    res.append(1 if i == f else 0)
    res.append(1 if f < i else 0)
    res.append(1 if i != f else 0)
    return res

prec_out = check_big_precision()
call_count = len(calls)
"#;
        let tokens = crate::lexer::Lexer::new(src).unwrap().into_tokens();
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        interp.exec_program(&program, false).unwrap();

        assert_eq!(
            interp.lookup_name("sub_out").unwrap(),
            Some(Value::list(
                [0, 0, 1, 1, 1, 0, 0, 1, 1]
                    .into_iter()
                    .map(Value::int)
                    .collect()
            ))
        );
        assert_eq!(
            interp.lookup_name("prec_out").unwrap(),
            Some(Value::list(
                [1, 0, 1, 1].into_iter().map(Value::int).collect()
            ))
        );
        assert_eq!(
            interp.lookup_name("call_count").unwrap(),
            Some(Value::int(9))
        );
    }

    /// Direct low-level coverage for `Value::extend_unset` and
    /// `Value::truncate_values` (#3819): every primitive/inline tag is skipped,
    /// every heap tag (`TAG_STR` heap Layout A & B, `TAG_TUPLE`, `TAG_LIST`,
    /// `TAG_OPAQUE`) is dropped exactly once, prefix elements are preserved,
    /// and pre-reserved capacity is never reallocated.
    #[test]
    fn bulk_extend_unset_and_truncate_values_exact_drop_3819() {
        use pyrust_core::{InstanceAttrs, PyBigInt, PyClass, PyInstance};
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut arena: Vec<Value> = Vec::with_capacity(64);
        let initial_ptr = arena.as_ptr();

        let tracked_class = Rc::new(RefCell::new(PyClass::new(
            "Tracked",
            "Tracked",
            None,
            Default::default(),
        )));
        let make_tracked = || {
            Rc::new(RefCell::new(PyInstance {
                class: Rc::clone(&tracked_class),
                attrs: InstanceAttrs::new(),
            }))
        };

        // Prefix slot that must survive truncation to `base = 1`.
        let prefix_inst = make_tracked();
        arena.push(Value::list(vec![Value::py_instance(Rc::clone(
            &prefix_inst,
        ))]));
        let base = arena.len();

        // Extend with zero slots is a no-op.
        Value::extend_unset(&mut arena, 0);
        assert_eq!(arena.len(), base);

        // Bulk extend within pre-reserved capacity must not reallocate.
        Value::extend_unset(&mut arena, 20);
        assert_eq!(arena.as_ptr(), initial_ptr);
        assert_eq!(arena.len(), base + 20);
        assert!(arena[base..].iter().all(Value::is_unset));

        // Populate every NaN-box family in the tail window, embedding tracked
        // `PyInstance`s inside each heap container so refcounts verify exact
        // single-drop of every heap tag.
        let list_inst = make_tracked();
        let tuple_inst = make_tracked();
        let small_tuple_inst = make_tracked();
        let direct_inst = make_tracked();
        let heap_str = Value::string("a_heap_allocated_string_payload");
        let heap_slice = heap_str.string_slice(2, 18);

        arena[base] = Value::none();
        arena[base + 1] = Value::bool_(true);
        arena[base + 2] = Value::int(-123_456);
        arena[base + 3] = Value::float(3.5);
        arena[base + 4] = Value::float(f64::NAN);
        arena[base + 5] = Value::not_implemented();
        arena[base + 6] = Value::ellipsis();
        arena[base + 7] = Value::string(""); // inline SSO len 0
        arena[base + 8] = Value::string("hello"); // inline SSO len 5
        arena[base + 9] = heap_str; // TAG_STR Layout A
        arena[base + 10] = heap_slice; // TAG_STR Layout B
        arena[base + 11] = Value::tuple(vec![
            Value::py_instance(Rc::clone(&tuple_inst)),
            Value::int(2),
            Value::int(3),
            Value::int(4),
        ]); // TAG_TUPLE
        arena[base + 12] = Value::list(vec![Value::py_instance(Rc::clone(&list_inst))]); // TAG_LIST
        arena[base + 13] = Value::py_instance(Rc::clone(&direct_inst)); // TAG_OPAQUE (PyInstance)
        arena[base + 14] = Value::tuple_from_slice(&[
            Value::py_instance(Rc::clone(&small_tuple_inst)),
            Value::int(8),
        ]); // TAG_OPAQUE (SmallTuple2)
        arena[base + 15] = Value::bigint(PyBigInt::from(1u8) << 100); // TAG_OPAQUE (BigInt)
        // Slots `base + 16..base + 20` remain UNSET.

        assert_eq!(Rc::strong_count(&prefix_inst), 2);
        assert_eq!(Rc::strong_count(&list_inst), 2);
        assert_eq!(Rc::strong_count(&tuple_inst), 2);
        assert_eq!(Rc::strong_count(&small_tuple_inst), 2);
        assert_eq!(Rc::strong_count(&direct_inst), 2);

        // Truncating to >= len is a no-op.
        let cur_len = arena.len();
        Value::truncate_values(&mut arena, cur_len);
        Value::truncate_values(&mut arena, cur_len + 5);
        assert_eq!(arena.len(), base + 20);
        assert_eq!(Rc::strong_count(&direct_inst), 2);

        // Truncate back to `base`: every heap slot in the tail drops once.
        Value::truncate_values(&mut arena, base);
        assert_eq!(arena.len(), base);
        assert_eq!(arena.as_ptr(), initial_ptr);
        assert_eq!(Rc::strong_count(&list_inst), 1);
        assert_eq!(Rc::strong_count(&tuple_inst), 1);
        assert_eq!(Rc::strong_count(&small_tuple_inst), 1);
        assert_eq!(Rc::strong_count(&direct_inst), 1);
        assert_eq!(Rc::strong_count(&prefix_inst), 2);

        // Growing past capacity works safely too.
        Value::extend_unset(&mut arena, 128);
        assert_eq!(arena.len(), base + 128);
        assert!(arena[base..].iter().all(Value::is_unset));
        Value::truncate_values(&mut arena, 0);
        assert!(arena.is_empty());
        assert_eq!(Rc::strong_count(&prefix_inst), 1);
    }

    /// End-to-end trampoline frame register teardown (#3819):
    /// 1. Heap locals & expression temps drop exactly once on plain, method,
    ///    constructor, keyword, and variadic trampolined returns (checked via
    ///    `weakref` callback counts).
    /// 2. Recursion-limit unwind drops every live trampolined frame's heap
    ///    locals/temps cleanly and leaves `tramp_arena` empty.
    /// 3. Exception unwind through nested trampolined frames holding lists and
    ///    weakref-tracked objects drops every temporary exactly once.
    #[test]
    fn trampoline_register_teardown_exact_drop_and_unwind_3819() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
import sys
import weakref

class Token:
    def __init__(self, tag):
        self.tag = tag

dead = []
refs = []

def track(tag):
    obj = Token(tag)
    refs.append(weakref.ref(obj, lambda _r, t=tag: dead.append(t)))
    return obj

# 1. Plain trampolined function with many locals, unexecuted branches,
#    inline primitives, heap containers, and anonymous expression temps.
def plain_with_temps(flag, x):
    a = 1
    b = 2.5
    c = "abc"
    d = "heap_allocated_string_value"
    t1 = track("plain_local_1")
    tmp_list = [track("plain_list_elem"), "another_heap_string", (1, 2, 3, 4)]
    # Anonymous expression temp holding a heap Token:
    _ = track("plain_expr_temp").tag
    if flag:
        u1 = u2 = u3 = u4 = u5 = u6 = u7 = u8 = 0
        u9 = u10 = u11 = u12 = u13 = u14 = u15 = u16 = 0
        return u1 + u16
    t2 = track("plain_local_2")
    return x + a + len(tmp_list) + len(c) + len(d) + int(b) + (1 if t1 is not t2 else 0)

res = plain_with_temps(False, 10)
assert res == 10 + 1 + 3 + 3 + 27 + 2 + 1
assert sorted(dead) == [
    "plain_expr_temp",
    "plain_list_elem",
    "plain_local_1",
    "plain_local_2",
], dead
assert len(dead) == 4

# Method, constructor, keyword, and variadic trampolined calls.
dead.clear()
class Holder:
    def __init__(self, label):
        self.label = label
        local_tok = track("ctor_" + label)
        self.seen = local_tok.tag

    def compute(self, k, extra="default_heap_string"):
        m_tok = track("meth_" + self.label)
        return len(m_tok.tag) + len(extra) + k

def kw_fn(a, b=1, c=2):
    k_tok = track("kw_local")
    return a + b + c + len(k_tok.tag)

def var_fn(head, *rest, **kw):
    v_tok = track("var_local")
    return head + len(rest) + len(kw) + len(v_tok.tag)

for _ in range(3):
    h = Holder("x")
    assert h.compute(1) > 0
    assert kw_fn(1, c=5, b=2) == 16
    assert var_fn(1, 2, 3) == 12
    assert var_fn(1, 2, extra=9) == 12

assert dead.count("ctor_x") == 3, dead
assert dead.count("meth_x") == 3, dead
assert dead.count("kw_local") == 3, dead
assert dead.count("var_local") == 6, dead
assert len(dead) == 15

# 2. Exception unwind across nested trampolined frames with live lists & temps.
dead.clear()
def boom(depth):
    local_list = [track(f"exc_list_{depth}"), track(f"exc_list2_{depth}")]
    local_tok = track(f"exc_local_{depth}")
    local_str = f"heap_string_at_depth_{depth}"
    if depth == 0:
        raise ValueError(f"{local_tok.tag}:{len(local_list)}:{len(local_str)}")
    return boom(depth - 1)

try:
    boom(5)
    assert False, "expected ValueError"
except ValueError as exc:
    assert exc.args[0].startswith("exc_local_0:2:")

# 6 frames (depth 5..0) * 3 tracked objects each = 18 exact drops.
assert len(dead) == 18, (len(dead), dead)
assert len(set(dead)) == 18, dead

# 3. Recursion-limit unwind with live heap temps on every trampolined frame.
dead.clear()
created = 0
old_limit = sys.getrecursionlimit()
sys.setrecursionlimit(45)
try:
    def recurse_to_limit(n):
        global created
        tag = f"rec_{n}"
        tok = track(tag)
        created += 1
        buf = [tok, "heap_payload_for_recursion_frame"]
        return 1 + recurse_to_limit(n + 1) + len(buf)

    try:
        recurse_to_limit(0)
        assert False, "expected RecursionError"
    except RecursionError:
        pass
finally:
    sys.setrecursionlimit(old_limit)

assert created > 5, created
assert len(dead) == created, (len(dead), created)
assert len(set(dead)) == created, (len(set(dead)), created)
"#,
                None,
                None,
            )
            .expect("trampoline register teardown must drop every heap slot exactly once");

        assert!(interp.tramp_stack.is_empty());
        assert!(interp.tramp_arena.is_empty());
        assert!(interp.gen_drive_stack.is_empty());
    }

    #[test]
    fn safepoint_table_conditional_writes_preserve_liveness_across_non_writing_paths() {
        use crate::ast::BinaryOp;
        use crate::bytecode::{
            CallInlineBinOpDesc, InsnDesc, MatchClassPositionalDesc, MatchExceptStarDesc,
        };

        // 1. ForIter / ForIterBack / ForIterBackInt only write `dst` on the
        //    non-exhausted branch, so a prior value in `dst` that is read after
        //    loop exit must remain live across the header/back-edge.
        let mut loop_code = empty_code(vec![
            Insn::LoadConst(1, 0),          // 0: r1 = prior value
            Insn::GetIter(0, 0),            // 1: iter0 = iter(local0)
            Insn::ForIter(1, 0, 3),         // 2: exhausted -> 6, else r1 = next
            Insn::JumpIfNotInt(1, 2),       // 3: guard -> 6
            Insn::Move(0, 1),               // 4: body reads r1 (r2 untouched here)
            Insn::ForIterBackInt(1, 0, -3), // 5: back -> 3 (or skip -> 4), exhausted -> 6
            Insn::Return(1),                // 6: reads r1 (prior value if 0 iterations)
        ]);
        loop_code.num_locals = 1;
        loop_code.num_regs = 2;
        loop_code.num_iters = 1;
        let loop_table = super::build_safepoint_table(&loop_code, 1, 2);
        // r1 must stay live at pc 2 (ForIter) and pc 5 (ForIterBackInt) because
        // the exhausted path reads r1 at pc 6 without overwriting it.
        assert!(loop_table.is_live_at(2, 1));
        assert!(loop_table.is_live_at(5, 1));
        assert!(loop_table.is_live_at(6, 1));

        // ForIterBack (without int fusion) also preserves liveness when `dst`
        // is live on exit, and triggers release when `dst` is dead on exit.
        let mut dead_loop_code = empty_code(vec![
            Insn::GetIter(0, 0),         // 0
            Insn::ForIter(1, 0, 2),      // 1: exhausted -> 4, else r1 = next
            Insn::Move(0, 1),            // 2: body reads r1
            Insn::ForIterBack(1, 0, -2), // 3: back -> 2, exhausted -> 4
            Insn::Return(0),             // 4: r1 is dead here
        ]);
        dead_loop_code.num_locals = 1;
        dead_loop_code.num_regs = 2;
        dead_loop_code.num_iters = 1;
        let dead_loop_table = super::build_safepoint_table(&dead_loop_code, 1, 2);
        assert!(dead_loop_table.is_live_at(2, 1));
        assert!(!dead_loop_table.is_live_at(4, 1));
        assert!(dead_loop_table.may_release(4));

        // 2. MatchExceptStar: `type_reg` and `src_group` are read (live-in),
        //    while `matched_dst` is a conditional write (live across no-match).
        let mut star_code = empty_code(vec![
            Insn::LoadConst(1, 0),       // 0: r1 = type
            Insn::LoadConst(2, 0),       // 1: r2 = exc group
            Insn::LoadConst(3, 0),       // 2: r3 = prior matched_dst
            Insn::MatchExceptStar(0, 1), // 3: no-match -> 5, match -> 4
            Insn::Move(0, 3),            // 4: matched arm reads r3
            Insn::Return(3),             // 5: no-match arm also reads r3
        ]);
        star_code
            .descs
            .push(InsnDesc::MatchExceptStar(MatchExceptStarDesc {
                type_reg: 1,
                src_group: 2,
                matched_dst: 3,
            }));
        star_code.num_locals = 1;
        star_code.num_regs = 4;
        let star_table = super::build_safepoint_table(&star_code, 1, 4);
        assert!(star_table.is_live_at(3, 1));
        assert!(star_table.is_live_at(3, 2));
        assert!(star_table.is_live_at(3, 3));
        assert!(!star_table.is_live_at(4, 1));
        assert!(!star_table.is_live_at(4, 2));
        assert!(star_table.may_release(4));
        assert!(star_table.may_release(5));

        // 3. CallInlineBinOp & MatchClassPositional conditional writes.
        let mut cond_code = empty_code(vec![
            Insn::LoadConst(1, 0),         // 0: r1 = callee/subj
            Insn::LoadConst(2, 0),         // 1: r2 = a/cls
            Insn::LoadConst(3, 0),         // 2: r3 = b
            Insn::LoadConst(4, 0),         // 3: r4 = prior dst
            Insn::CallInlineBinOp(0, 1),   // 4: inline hit -> 6, miss -> 5
            Insn::Move(0, 4),              // 5: miss path reads prior r4
            Insn::MatchClassPositional(1), // 6: conditionally writes r4..=r5
            Insn::Return(4),               // 7: reads r4
        ]);
        cond_code
            .descs
            .push(InsnDesc::CallInlineBinOp(CallInlineBinOpDesc {
                callee: 1,
                dst: 4,
                a: 2,
                op: BinaryOp::Add,
                b: 3,
                proto: 0,
            }));
        cond_code
            .descs
            .push(InsnDesc::MatchClassPositional(MatchClassPositionalDesc {
                dst_base: 4,
                subj: 1,
                cls: 2,
                n: 1,
                nkw: 0,
                kwnames_idx: 0,
            }));
        cond_code.num_locals = 1;
        cond_code.num_regs = 6;
        let cond_table = super::build_safepoint_table(&cond_code, 1, 6);
        // Prior r4 must remain live into both CallInlineBinOp (pc 4) and
        // MatchClassPositional (pc 6) because neither unconditionally writes it.
        assert!(cond_table.is_live_at(4, 4));
        assert!(cond_table.is_live_at(6, 4));
        // r3 dies after CallInlineBinOp (pc 4); r5 (found flag) dies at pc 7.
        assert!(!cond_table.is_live_at(5, 3));
        assert!(!cond_table.is_live_at(7, 5));
        assert!(cond_table.may_release(5));
        assert!(cond_table.may_release(7));
    }

    #[test]
    fn safepoint_table_tracks_calls_builders_yield_from_and_fused_globals() {
        use crate::bytecode::{DictKeyKindHint, InsnDesc, MakeClassDesc, NO_METACLASS};

        // Call, CallKw, CallMethod, BuildList, BuildTuple, BuildDict,
        // YieldFrom, TypeIsGlobalJump, CallGlobalUnary, IsInstanceGlobal,
        // MakeClass (verifying exact `kwarg_n`, not `2 * kwarg_n`).
        let mut code = empty_code(vec![
            Insn::LoadConst(1, 0), // 0: r1 (func)
            Insn::LoadConst(2, 0), // 1: r2 (arg0)
            Insn::Call(1, 1),      // 2: reads r1..=r2, writes r1
            Insn::LoadConst(3, 0), // 3: r3 (kw arg)
            Insn::CallKw {
                // 4: reads r1..=r3, writes r1
                func: 1,
                total: 2,
                nkw: 1,
                kwnames_idx: 0,
            },
            Insn::CallMethod {
                // 5: reads r1, r2..r3; writes r4
                dst: 4,
                obj: 1,
                name_idx: 0,
                args_base: 2,
                nargs: 1,
            },
            Insn::BuildList(5, 1, 2),  // 6: reads r1..r3; writes r5
            Insn::BuildTuple(6, 4, 2), // 7: reads r4..r6; writes r6
            Insn::BuildDict(7, 5, 1, DictKeyKindHint::Unknown), // 8: reads r5..r7; writes r7
            Insn::YieldFrom {
                // 9: reads r6, r7; writes r8, r7
                iter_reg: 6,
                sent_reg: 7,
                result_reg: 8,
            },
            Insn::CallGlobalUnary {
                // 10: reads r8; writes r9
                dst: 9,
                arg: 8,
                name_idx: 0,
                expected_tag: Insn::UNARY_BUILTIN_LEN,
            },
            Insn::IsInstanceGlobal {
                // 11: reads r9; writes r10
                dst: 10,
                arg: 9,
                fn_name_idx: 0,
                t0_idx: 0,
                t1_idx: u16::MAX,
            },
            Insn::TypeIsGlobalJump {
                // 12: reads r10; jump -> 14
                arg: 10,
                type_name_idx: 0,
                target_name_idx: 0,
                jump_if_match: true,
                offset: 1,
            },
            Insn::MakeClass(0), // 13: bases r1..r2, kwargs r2..r3 (n=1), dst r0
            Insn::Return(0),    // 14
        ]);
        code.descs.push(InsnDesc::MakeClass(MakeClassDesc {
            dst: 0,
            proto_idx: 0,
            bases_base: 1,
            bases_n: 1,
            name_idx: 0,
            kwarg_base: 2,
            kwarg_n: 1,
            meta_reg: NO_METACLASS,
        }));
        code.num_locals = 1;
        code.num_regs = 11;

        let table = super::build_safepoint_table(&code, 1, 11);
        // Call (pc 2) reads r1 & r2 (and r1, r2 stay live into CallKw/CallMethod/MakeClass).
        assert!(table.is_live_at(2, 1));
        assert!(table.is_live_at(2, 2));
        // CallKw (pc 4) reads r3; r3 dies after pc 4 (not read by MakeClass at pc 13!).
        assert!(table.is_live_at(4, 3));
        assert!(
            !table.is_live_at(5, 3),
            "MakeClass kwarg_n=1 must read only kwarg_base..kwarg_base+1 (r2), not r3"
        );
        assert!(table.may_release(5));
        // CallMethod (pc 5) writes r4; BuildList (pc 6) writes r5; BuildTuple (pc 7) reads r4, r5.
        assert!(table.is_live_at(7, 4));
        assert!(table.is_live_at(7, 5));
        assert!(!table.is_live_at(8, 4));
        // BuildDict (pc 8) reads r5, r6 (1 key-value pair) and writes r7.
        assert!(table.is_live_at(8, 5));
        assert!(table.is_live_at(8, 6));
        assert!(!table.is_live_at(9, 5));
        // YieldFrom (pc 9) reads r6, r7 and writes r8 (r6, r7 die at pc 10).
        assert!(table.is_live_at(9, 6));
        assert!(table.is_live_at(9, 7));
        assert!(!table.is_live_at(10, 6));
        assert!(!table.is_live_at(10, 7));
        // CallGlobalUnary (pc 10) reads r8, writes r9; r8 dies at pc 11.
        assert!(table.is_live_at(10, 8));
        assert!(!table.is_live_at(11, 8));
        // IsInstanceGlobal (pc 11) reads r9, writes r10; r9 dies at pc 12.
        assert!(table.is_live_at(11, 9));
        assert!(!table.is_live_at(12, 9));
        // TypeIsGlobalJump (pc 12) reads r10; r10 dies on both pc 13 and pc 14.
        assert!(table.is_live_at(12, 10));
        assert!(!table.is_live_at(13, 10));
        assert!(!table.is_live_at(14, 10));
        assert!(table.may_release(13));
        assert!(table.may_release(14));
        // MakeClass (pc 13) reads r1 (bases) and r2 (kwargs), not r3.
        assert!(table.is_live_at(13, 1));
        assert!(table.is_live_at(13, 2));
        assert!(!table.is_live_at(13, 3));
    }

    #[test]
    fn safepoint_table_exc_table_and_trace_jump_normal_successors_match_meta() {
        // Zero-cost exc_table handler edge keeps r1 live across the try body,
        // while r2 dies on entry to the handler.
        let mut code = empty_code(vec![
            Insn::LoadConst(1, 0), // 0: r1 = used in handler
            Insn::LoadConst(2, 0), // 1: r2 = used only in normal path
            Insn::Move(0, 2),      // 2: protected by handler at pc 4
            Insn::Return(0),       // 3: normal exit
            Insn::Move(0, 1),      // 4: handler reads r1 (r2 dead)
            Insn::EndExcept,       // 5
            Insn::Return(0),       // 6
        ]);
        code.num_locals = 1;
        code.num_regs = 3;
        code.exc_table = vec![
            crate::bytecode::EXC_NO_HANDLER,
            crate::bytecode::EXC_NO_HANDLER,
            4,
            crate::bytecode::EXC_NO_HANDLER,
            crate::bytecode::EXC_NO_HANDLER,
            crate::bytecode::EXC_NO_HANDLER,
            crate::bytecode::EXC_NO_HANDLER,
        ];
        let table = super::build_safepoint_table(&code, 1, 3);
        assert!(table.is_live_at(2, 1));
        assert!(table.is_live_at(2, 2));
        assert!(table.is_live_at(4, 1));
        assert!(!table.is_live_at(4, 2));
        assert!(table.may_release(4));

        // Verify `trace_jump_normal_successors` vs `for_each_successor`:
        // - `SetupExcept` jumps to its handler in `for_each_successor`, but
        //   only falls through in `trace_jump_normal_successors`.
        // - Terminators (`Return`, `RaiseExceptStarResidual`) have no normal
        //   successors; `Jump` has only its jump target (no fallthrough).
        let cfg_code = empty_code(vec![
            Insn::SetupExcept(2),             // 0: fallthrough 1, handler 3
            Insn::Jump(2),                    // 1: unconditional -> 4
            Insn::RaiseExceptStarResidual(0), // 2: terminator -> []
            Insn::PopExcept,                  // 3: handler -> 4
            Insn::ReturnNone,                 // 4: terminator -> []
        ]);
        let mut succ0 = Vec::new();
        super::for_each_successor(&cfg_code, 0, |s| succ0.push(s));
        assert_eq!(succ0, vec![1, 3]);
        assert_eq!(
            super::trace_jump_normal_successors(&cfg_code.insns, 0).as_slice(),
            &[1]
        );
        assert_eq!(
            super::trace_jump_normal_successors(&cfg_code.insns, 1).as_slice(),
            &[4]
        );
        assert!(super::trace_jump_normal_successors(&cfg_code.insns, 2).is_empty());
        assert!(super::trace_jump_normal_successors(&cfg_code.insns, 4).is_empty());
    }

    #[test]
    fn safepoint_deterministic_del_and_weakref_release_across_opcodes() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
import weakref

events = []

class Obj:
    def __init__(self, tag):
        self.tag = tag
    def __del__(self):
        events.append(("del", self.tag))

def make_tracked(tag):
    o = Obj(tag)
    w = weakref.ref(o, lambda _r, t=tag: events.append(("wr", t)))
    return o, w

def check_straight_line_and_builders():
    events.clear()
    # Temp list/tuple/dict and fused unary/isinstance/type-is checks
    o1, w1 = make_tracked("list_tmp")
    n = len([o1])
    del o1
    assert n == 1 and w1() is None
    assert ("wr", "list_tmp") in events and ("del", "list_tmp") in events

    events.clear()
    o2, w2 = make_tracked("dict_tmp")
    d_len = len({"k": o2})
    del o2
    assert d_len == 1 and w2() is None
    assert ("wr", "dict_tmp") in events and ("del", "dict_tmp") in events

    events.clear()
    o3, w3 = make_tracked("type_is")
    is_obj = type(o3) is Obj
    is_inst = isinstance(o3, (int, Obj))
    del o3
    assert is_obj and is_inst and w3() is None
    assert ("wr", "type_is") in events and ("del", "type_is") in events

def check_for_iter_and_break():
    events.clear()
    # 0-iteration loop must not clobber a live value before ForIter.
    kept = Obj("kept")
    for kept in ():
        pass
    assert kept.tag == "kept"
    assert events == []
    del kept
    assert events == [("del", "kept")]

    # Early break must drop the loop iterator promptly before next statement.
    events.clear()
    def gen():
        try:
            yield 1
            yield 2
        finally:
            events.append(("gen_closed",))

    for x in gen():
        if x == 1:
            break
    assert ("gen_closed",) in events

def check_yield_from():
    events.clear()
    def inner():
        o = Obj("yf_inner")
        yield o.tag
        return "done"
    def outer():
        return (yield from inner())

    g = outer()
    assert next(g) == "yf_inner"
    try:
        next(g)
        assert False
    except StopIteration as e:
        assert e.value == "done"
    assert ("del", "yf_inner") in events

def check_try_except_star():
    events.clear()
    def run():
        o, w = make_tracked("star_tmp")
        try:
            raise ExceptionGroup("eg", [ValueError(o.tag)])
        except* ValueError:
            pass
        finally:
            del o
        assert w() is None
    run()
    assert ("wr", "star_tmp") in events and ("del", "star_tmp") in events

def check_calls():
    events.clear()
    def f(a, b=None):
        return a.tag if b is None else f"{a.tag}:{b.tag}"
    class Box:
        def m(self, x):
            return x.tag
    r1 = f(Obj("call_pos"))
    assert r1 == "call_pos" and ("del", "call_pos") in events
    events.clear()
    r2 = f(Obj("kw_a"), b=Obj("kw_b"))
    assert r2 == "kw_a:kw_b"
    assert ("del", "kw_a") in events and ("del", "kw_b") in events
    events.clear()
    r3 = Box().m(Obj("meth_arg"))
    assert r3 == "meth_arg" and ("del", "meth_arg") in events

check_straight_line_and_builders()
check_for_iter_and_break()
check_yield_from()
check_try_except_star()
check_calls()
"#,
                None,
                None,
            )
            .expect("deterministic __del__ and weakref release must match CPython");
    }
}
