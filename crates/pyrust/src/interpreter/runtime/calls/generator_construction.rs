impl Interpreter {
    /// Construct the generator frame shared by all user-function binding paths.
    ///
    /// A generator whose body has a `try` / `with` region may run code when
    /// it is dropped unfinished (issue #3739): it is counted as a finalizable
    /// object, so the VM releases dead temporaries and polls the finalizer
    /// queue per instruction while it is alive, as for a `__del__` instance.
    fn build_generator_value(
        &mut self,
        code: &Rc<crate::bytecode::FnCode>,
        regs: RegsBuf,
        cells: CellsBuf,
        function: &Rc<UserFunction>,
    ) -> Value {
        let num_iters = code.num_iters as usize;
        let is_coroutine = code.is_coroutine;
        let fn_name: std::sync::Arc<str> = std::sync::Arc::from(&function.name[..]);
        let qualname: std::sync::Arc<str> =
            std::sync::Arc::from(function.effective_qualname().as_str());
        let is_iterable_coroutine = function.iterable_coroutine.get();
        // The Python-visible type of this object, recorded outside the state
        // cell so `type()` / `repr()` / `dir()` can answer while the body is
        // running and the cell is checked out (#2978).  `async def` + `yield`
        // is an async generator; `async def` alone is a coroutine.
        let kind = match (is_coroutine, code.is_generator) {
            (true, true) => GeneratorKind::AsyncGenerator,
            (true, false) => GeneratorKind::Coroutine,
            (false, _) => GeneratorKind::Generator,
        };
        let cr_origin = if kind == GeneratorKind::Coroutine {
            let depth = self.features().coroutine_origin_tracking_depth();
            if depth > 0 {
                Some(self.capture_coroutine_origin(depth))
            } else {
                None
            }
        } else {
            None
        };
        let display_names = Rc::new(std::cell::RefCell::new(pyrust_core::GeneratorNames {
            name: std::sync::Arc::clone(&fn_name),
            qualname,
            cr_origin,
        }));
        let boxed_cells: Box<[pyrust_core::CellSlot]> = if cells.is_empty() {
            Box::new([])
        } else {
            cells.into_vec().into_boxed_slice()
        };
        let finalizer_counted = GeneratorFrame::wants_finalizer_polling(code);
        if finalizer_counted {
            self.note_finalizable_generator();
        }
        let frame = GeneratorFrame {
            code: Rc::clone(code),
            regs: regs.into_vec(),
            cells: boxed_cells,
            iters: smallvec![None; num_iters],
            pc: 0,
            last_return_value: None,
            fn_name,
            function: Rc::clone(function),
            display_names: Rc::clone(&display_names),
            cold: std::cell::RefCell::new(None),
            yield_dst: 0,
            suspended_pc: 0,
            done: false,
            is_coroutine,
            finalizer_counted,
            finalized: false,
            fast_resumable: std::cell::Cell::new(0),
        };
        // The frame keeps `fn_name` as its *compile-time* identity behind
        // tracebacks and `co_name`, while `display_names` is shared with the
        // cell so user `__qualname__` updates are visible both while running
        // (#2978) and in the never-awaited coroutine warning (#2981).
        Value::generator_frame(
            Box::new(frame),
            kind,
            display_names,
            is_iterable_coroutine,
            Rc::clone(function),
        )
    }
}
