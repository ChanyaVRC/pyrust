// Python-visible generator method dispatch and argument validation.

impl Interpreter {
    /// Dispatch a method call on a `Generator` value (`g.close()`, `g.throw()`,
    /// `g.__next__()`, `g.__iter__()`).  Other names raise `AttributeError`.
    pub(crate) fn call_generator_method(
        &mut self,
        receiver: Value,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value> {
        // Async-generator protocol (#2280): `__aiter__` returns the async
        // generator itself; `__anext__`/`asend`/`athrow`/`aclose` return an
        // awaitable (`AsyncGenASend`) that the `await` machinery drives.
        match method {
            "__aiter__" => {
                if !args.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "__aiter__() takes no arguments ({} given)",
                        args.len()
                    ));
                }
                return Ok(receiver);
            }
            "__anext__" => {
                if !args.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "__anext__() takes no arguments ({} given)",
                        args.len()
                    ));
                }
                return self.make_async_gen_asend(&receiver, None, None, false);
            }
            "asend" => {
                if args.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "asend() takes exactly one argument ({} given)",
                        args.len()
                    ));
                }
                let v = args.into_iter().next().unwrap();
                return self.make_async_gen_asend(&receiver, Some(v), None, false);
            }
            "athrow" => {
                if args.is_empty() || args.len() > 3 {
                    return Err(pyrust_core::type_err!("athrow() takes 1 to 3 arguments"));
                }
                if args.len() >= 2 {
                    self.warn_deprecated_throw("athrow")?;
                }
                if args.len() == 3
                    && !args[2].is_none()
                    && !pyrust_builtins::traceback::is_traceback(&args[2])
                {
                    return Err(pyrust_core::type_err!(
                        "throw() third argument must be a traceback object"
                    ));
                }
                let exc_arg = self.extract_throw_exception_arg(args)?;
                let exc_val = self.coerce_throw_exception(exc_arg)?;
                return self.make_async_gen_asend(
                    &receiver,
                    None,
                    Some(PyError::raised(exc_val)),
                    false,
                );
            }
            "aclose" => {
                if !args.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "aclose() takes no arguments ({} given)",
                        args.len()
                    ));
                }
                let inject = pyrust_core::py_err!("GeneratorExit", String::new());
                return self.make_async_gen_asend(&receiver, None, Some(inject), true);
            }
            _ => {}
        }
        match method {
            "__await__" => {
                let is_coroutine = matches!(
                    receiver.kind(),
                    ValueKind::Generator(rc) if rc.kind() == GeneratorKind::Coroutine
                );
                if is_coroutine {
                    if !args.is_empty() {
                        return Err(pyrust_core::type_err!(
                            "expected 0 arguments, got {}",
                            args.len()
                        ));
                    }
                    return Ok(pyrust_builtins::coroutine_wrapper::coroutine_wrapper(
                        receiver,
                    ));
                }
                let is_anext_aw = matches!(
                    receiver.kind(),
                    ValueKind::Generator(rc)
                        if rc
                            .try_borrow()
                            .is_ok_and(|b| b.downcast_ref::<AnextAwaitable>().is_some())
                );
                if is_anext_aw {
                    if !args.is_empty() {
                        return Err(pyrust_core::type_err!(
                            "anext_awaitable.__await__() takes no arguments ({} given)",
                            args.len()
                        ));
                    }
                    return Ok(receiver);
                }
                Err(PyError::attribute_error(
                    format!(
                        "'{}' object has no attribute '__await__'",
                        full_type_name_str(&receiver)
                    ),
                    Some("__await__".to_string()),
                    Some(receiver),
                ))
            }
            "__iter__" => {
                if !args.is_empty() {
                    return Err(generator_slot_arity_error(&receiver, method, args.len()));
                }
                Ok(receiver)
            }
            "__next__" => {
                if !args.is_empty() {
                    return Err(generator_slot_arity_error(&receiver, method, args.len()));
                }
                self.call_next(&receiver, None)
            }
            "__copy__"
                if matches!(receiver.kind(), ValueKind::Generator(cell)
                if cell.try_borrow().is_ok_and(|state| {
                    state
                        .downcast_ref::<crate::interpreter::ProviderIterator>()
                        .is_some_and(crate::interpreter::ProviderIterator::exposes_copy_method)
                })) =>
            {
                if !args.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "__copy__() takes no arguments ({} given)",
                        args.len()
                    ));
                }
                let mut id_copy = |v: Value| Ok(v);
                let mut no_memo_get = |_: i64| None;
                let mut no_memo_insert = |_: i64, _: Value| {};
                crate::interpreter::copy_provider_iterator(
                    &receiver,
                    false,
                    &mut id_copy,
                    &mut no_memo_get,
                    &mut no_memo_insert,
                    None,
                )?
                .ok_or_else(|| PyError::runtime("provider __copy__ unavailable".to_string()))
            }
            // Issue #2920: the built-in iterators' remaining-element count.
            // The iteration domain owns the per-cursor arithmetic; this arm
            // only presents it under CPython's method name and arity.
            "__length_hint__" => {
                let hint_target = if is_reversed_iterator(&receiver) {
                    match receiver.kind() {
                        ValueKind::PyInstance(instance) => {
                            instance_builtin_data(instance).unwrap_or_else(|| receiver.clone())
                        }
                        _ => receiver.clone(),
                    }
                } else {
                    receiver.clone()
                };
                if !value_has_length_hint(&hint_target) {
                    return Err(PyError::attribute_error(
                        format!(
                            "'{}' object has no attribute '__length_hint__'",
                            full_type_name_str(&receiver)
                        ),
                        Some(method.to_string()),
                        Some(receiver.clone()),
                    ));
                }
                if !args.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "{}.__length_hint__() takes no arguments ({} given)",
                        full_type_name_str(&receiver),
                        args.len()
                    ));
                }
                // The check above proved the slot is present; a state that
                // cannot report a count degrades to `NotImplemented`, which is
                // exactly what CPython's `seqiter` returns for a sequence with
                // no length.
                self.builtin_iterator_length_hint_value(&hint_target)
                    .map(|hint| hint.unwrap_or_else(Value::not_implemented))
            }
            "__reduce__" => {
                if let ValueKind::Generator(cell) = receiver.kind()
                    && let Some(noun) = cell.kind().frame_type_name()
                {
                    if !args.is_empty() {
                        return Err(pyrust_core::type_err!(
                            "object.__reduce__() takes no arguments ({} given)",
                            args.len()
                        ));
                    }
                    return Err(pyrust_core::type_err!("cannot pickle '{noun}' object"));
                }
                if !args.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "{}.__reduce__() takes no arguments ({} given)",
                        full_type_name_str(&receiver),
                        args.len()
                    ));
                }
                if is_reversed_iterator(&receiver) {
                    return reversed_iterator_reduce(&receiver);
                }
                if is_getitem_iterator(&receiver) {
                    return getitem_iterator_reduce(&receiver);
                }
                if let Some(reduction) = builtin_iterator_pickle_reduce(&receiver)? {
                    return Ok(reduction);
                }
                let kind = native_iterator_class(&receiver).ok_or_else(|| {
                    PyError::attribute_error(
                        format!(
                            "'{}' object has no attribute '__reduce__'",
                            full_type_name_str(&receiver)
                        ),
                        Some("__reduce__".to_string()),
                        Some(receiver.clone()),
                    )
                })?;
                native_iterator_reduce(&receiver, kind)
            }
            "__reduce_ex__" => {
                if let ValueKind::Generator(cell) = receiver.kind()
                    && let Some(noun) = cell.kind().frame_type_name()
                {
                    if args.len() != 1 {
                        return Err(pyrust_core::type_err!(
                            "object.__reduce_ex__() takes exactly one argument ({} given)",
                            args.len()
                        ));
                    }
                    let protocol =
                        self.value_to_isize(&args[0], "Python int too large to convert to C int")?;
                    i32::try_from(protocol).map_err(|_| {
                        pyrust_core::overflow_err!("Python int too large to convert to C int")
                    })?;
                    return Err(pyrust_core::type_err!("cannot pickle '{noun}' object"));
                }
                if args.len() != 1 {
                    // These iterators inherit `__reduce_ex__` from `object`, so
                    // CPython names `object` in the arity error.
                    let owner = if builtin_iterator_pickle_surface(&receiver).is_some()
                        || native_iterator_class(&receiver).is_some()
                    {
                        std::borrow::Cow::Borrowed("object")
                    } else {
                        full_type_name_str(&receiver)
                    };
                    return Err(pyrust_core::type_err!(
                        "{owner}.__reduce_ex__() takes exactly one argument ({} given)",
                        args.len()
                    ));
                }
                let protocol =
                    self.value_to_isize(&args[0], "Python int too large to convert to C int")?;
                i32::try_from(protocol).map_err(|_| {
                    pyrust_core::overflow_err!("Python int too large to convert to C int")
                })?;
                if is_reversed_iterator(&receiver)
                    && matches!(receiver.kind(), ValueKind::PyInstance(_))
                {
                    let reducer = self.get_attr(&receiver, "__reduce__")?;
                    return self.call_function_expanded(reducer, &[]);
                }
                if is_reversed_iterator(&receiver) {
                    return reversed_iterator_reduce(&receiver);
                }
                if is_getitem_iterator(&receiver) {
                    return getitem_iterator_reduce(&receiver);
                }
                if let Some(reduction) = builtin_iterator_pickle_reduce(&receiver)? {
                    return Ok(reduction);
                }
                let kind = native_iterator_class(&receiver).ok_or_else(|| {
                    PyError::attribute_error(
                        format!(
                            "'{}' object has no attribute '__reduce_ex__'",
                            full_type_name_str(&receiver)
                        ),
                        Some("__reduce_ex__".to_string()),
                        Some(receiver.clone()),
                    )
                })?;
                native_iterator_reduce(&receiver, kind)
            }
            "__setstate__"
                if matches!(
                    native_iterator_class(&receiver),
                    Some(NativeIteratorClass::Bytearray) | Some(NativeIteratorClass::Reversed)
                ) || is_getitem_iterator(&receiver)
                    || is_reversed_iterator(&receiver) =>
            {
                if args.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "{}.__setstate__() takes exactly one argument ({} given)",
                        full_type_name_str(&receiver),
                        args.len()
                    ));
                }
                let position = setstate_ssize_index(self, &args[0])?;
                if is_reversed_iterator(&receiver) {
                    reversed_iterator_setstate(self, &receiver, position)
                } else if is_getitem_iterator(&receiver) {
                    getitem_iterator_setstate(self, &receiver, position)
                } else {
                    native_bytearray_iterator_setstate(&receiver, position.max(0) as usize)
                }
            }
            "__setstate__"
                if matches!(
                    builtin_iterator_pickle_surface(&receiver),
                    Some(IteratorPickleSurface::ReduceAndSetstate)
                ) =>
            {
                if args.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "{}.__setstate__() takes exactly one argument ({} given)",
                        full_type_name_str(&receiver),
                        args.len()
                    ));
                }
                builtin_iterator_pickle_setstate(self, &receiver, &args[0])?;
                Ok(Value::none())
            }
            "__getattribute__"
                if native_iterator_class(&receiver).is_some()
                    || is_getitem_iterator(&receiver)
                    || is_reversed_iterator(&receiver) =>
            {
                if args.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        args.len()
                    ));
                }
                let name = args[0].as_str().ok_or_else(|| {
                    pyrust_core::type_err!(
                        "attribute name must be string, not '{}'",
                        full_type_name_str(&args[0])
                    )
                })?;
                match receiver.kind() {
                    ValueKind::PyInstance(instance) => {
                        self.get_attr_instance_raw(Rc::clone(instance), name)
                    }
                    _ => self.get_attr(&receiver, name),
                }
            }
            "close" => {
                if !args.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "generator.close() takes no arguments"
                    ));
                }
                self.generator_close(receiver)
            }
            "throw" => {
                if let ValueKind::Generator(rc) = receiver.kind()
                    && rc
                        .try_borrow()
                        .is_ok_and(|b| b.downcast_ref::<AnextAwaitable>().is_some())
                {
                    let rc = Rc::clone(rc);
                    return self.step_anext_awaitable_throw(&rc, args);
                }
                if let Some(err) = Self::async_gen_asend_reuse_error(&receiver) {
                    return Err(err);
                }
                if args.is_empty() || args.len() > 3 {
                    return Err(pyrust_core::type_err!(
                        "generator.throw() takes 1 to 3 arguments"
                    ));
                }
                if args.len() >= 2 {
                    self.warn_deprecated_throw("throw")?;
                }
                if args.len() == 3
                    && !args[2].is_none()
                    && !pyrust_builtins::traceback::is_traceback(&args[2])
                {
                    self.cleanup_invalid_throw_traceback(&receiver);
                    return Err(pyrust_core::type_err!(
                        "throw() third argument must be a traceback object"
                    ));
                }
                let exc = self.extract_throw_exception_arg(args)?;
                self.generator_throw(receiver, exc)
            }
            "send" => {
                if args.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "generator.send() takes exactly one argument ({} given)",
                        args.len()
                    ));
                }
                let sent_value = args.into_iter().next().unwrap();
                self.generator_send(receiver, sent_value)
            }
            other => {
                if let Some(iterator_class) = native_iterator_class(&receiver) {
                    if let Some(expected) = native_iterator_object_method_arity(other)
                        && args.len() != expected
                    {
                        return Err(object_method_arity_error(other, expected, args.len()));
                    }
                    if let Some(inherited) = lookup_class_attr(&iterator_class.singleton(), other)
                        && let ValueKind::BuiltinFunction(function_name) = inherited.kind()
                        && function_name.starts_with("object.")
                    {
                        let dispatch = crate::builtin_registry::lookup(function_name)
                            .unwrap_or_else(|| panic!("{function_name} must be in the registry"));
                        let mut call_args = Vec::with_capacity(args.len() + 1);
                        call_args.push(ExpandedCallArg {
                            name: None,
                            value: receiver,
                        });
                        call_args.extend(
                            args.into_iter()
                                .map(|value| ExpandedCallArg { name: None, value }),
                        );
                        return dispatch(self, &call_args);
                    }
                    return Err(PyError::attribute_error(
                        format!(
                            "'{}' object has no attribute '{other}'",
                            iterator_class.full_type_name()
                        ),
                        Some(other.to_string()),
                        Some(receiver),
                    ));
                }
                Err(PyError::attribute_error(
                    format!("'generator' object has no attribute '{}'", other),
                    Some(other.to_string()),
                    None,
                ))
            }
        }
    }

    /// Emit CPython 3.12's `DeprecationWarning` for the legacy 2/3-argument
    /// `throw(type, exc, tb)` / `athrow(type, exc, tb)` signature (#3959).
    #[cold]
    #[inline(never)]
    fn warn_deprecated_throw(&mut self, method_name: &str) -> Result<()> {
        let warnings = self.load_module("warnings")?;
        let warn = self.get_attr(&warnings, "warn")?;
        let category = crate::interpreter::lookup_exc_class("DeprecationWarning")
            .map(Value::py_class)
            .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".to_string()))?;
        let message = format!(
            "the (type, exc, tb) signature of {method_name}() is deprecated, use the single-arg signature instead."
        );
        self.call_function_expanded(
            warn,
            &[
                ExpandedCallArg {
                    name: None,
                    value: Value::string(message),
                },
                ExpandedCallArg {
                    name: None,
                    value: category,
                },
                ExpandedCallArg {
                    name: None,
                    value: Value::int(1),
                },
            ],
        )?;
        Ok(())
    }

    /// Normalize the 1..=3 positional arguments of `throw()` / `athrow()` into
    /// a single exception value ready for `coerce_to_exception` (CPython 3.12).
    fn extract_throw_exception_arg(&mut self, args: Vec<Value>) -> Result<Value> {
        if args.len() == 1 {
            return Ok(args.into_iter().next().unwrap());
        }
        let mut arg_iter = args.into_iter();
        let typ = arg_iter.next().unwrap();
        let val = arg_iter.next().unwrap();
        let base_exc = crate::interpreter::lookup_exc_class("BaseException");
        let class_opt = match typ.kind() {
            ValueKind::PyClass(c) => Some(Rc::clone(c)),
            _ => None,
        };
        if let Some(class) = class_opt {
            if base_exc
                .as_ref()
                .is_some_and(|base| !class_is_subclass_of(&class, base))
            {
                return Ok(typ);
            }
            if val.is_none() {
                Ok(instantiate_exception(class, Vec::new()))
            } else {
                let val_inst_rc = match val.kind() {
                    ValueKind::PyInstance(inst) => {
                        let inst_class = Rc::clone(&inst.borrow().class);
                        if class_is_subclass_of(&inst_class, &class) {
                            Some(Rc::clone(inst))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(inst_rc) = val_inst_rc {
                    Ok(Value::py_instance(inst_rc))
                } else {
                    Ok(instantiate_exception(class, vec![val]))
                }
            }
        } else {
            let is_exc_instance = matches!(
                typ.kind(),
                ValueKind::PyInstance(inst)
                    if base_exc
                        .as_ref()
                        .is_some_and(|base| class_is_subclass_of(&inst.borrow().class, base))
            );
            if is_exc_instance && !val.is_none() {
                return Err(pyrust_core::type_err!(
                    "instance exception may not have a separate value"
                ));
            }
            Ok(typ)
        }
    }

    /// Coerce an exception class or instance for `throw()` / `athrow()`,
    /// reporting CPython 3.12's exact `TypeError` diagnostic on non-exceptions.
    fn coerce_throw_exception(&mut self, exc: Value) -> Result<Value> {
        let base_exc = crate::interpreter::lookup_exc_class("BaseException");
        let is_valid = match exc.kind() {
            ValueKind::PyClass(cls) => base_exc
                .as_ref()
                .is_none_or(|base| class_is_subclass_of(cls, base)),
            ValueKind::PyInstance(inst) => base_exc
                .as_ref()
                .is_none_or(|base| class_is_subclass_of(&inst.borrow().class, base)),
            _ => false,
        };
        if !is_valid {
            return Err(pyrust_core::type_err!(
                "exceptions must be classes or instances deriving from BaseException, not {}",
                pyrust_core::builtin_type_name(&exc)
            ));
        }
        self.coerce_to_exception(exc)
    }

    /// Implementation of `generator.close()`.
    ///
    /// Raises `GeneratorExit` at the current yield point.  Returns silently if
    /// the generator finishes (normally, by re-raising `GeneratorExit`, or by
    /// raising `StopIteration`); raises `RuntimeError("generator ignored
    /// GeneratorExit")` if the generator yields again; propagates any other
    /// exception unchanged.
    fn generator_close(&mut self, receiver: Value) -> Result<Value> {
        if let Some((gen_fn, state)) = provider_generator(&receiver) {
            gen_fn(self, &state, crate::interpreter::ProviderGenOp::Close)?;
            return Ok(Value::none());
        }
        let state_rc = match receiver.kind() {
            ValueKind::Generator(rc) => Rc::clone(rc),
            _ => {
                return Err(pyrust_core::type_err!(
                    "generator.close() called on non-generator"
                ));
            }
        };

        // Re-entrancy guard: if the generator is currently executing (its
        // state RefCell is already borrowed by an in-flight `resume_*` call),
        // CPython raises ValueError("generator already executing") rather
        // than panicking.  We detect this via `try_borrow_mut`.
        {
            let mut borrow = match state_rc.try_borrow_mut() {
                Ok(b) => b,
                Err(_) => {
                    return Err(pyrust_core::value_err!("generator already executing"));
                }
            };
            // `__anext__`/`asend` objects are coroutine-style one-shot
            // awaitables. Closing one only exhausts that wrapper; it does not
            // close the underlying async generator.
            if let Some(asend) = borrow.downcast_mut::<AsyncGenASend>() {
                asend.done = true;
                return Ok(Value::none());
            }
            if borrow.downcast_ref::<AnextAwaitable>().is_some() {
                drop(borrow);
                return self.step_anext_awaitable_close(&state_rc);
            }
            // Built-in / native iterators (`map`, `filter`, `zip`, `enumerate`,
            // `list_iterator`, `GetItemIter`, …) do not expose `close()`
            // (issue #2981).
            if state_rc.kind() == GeneratorKind::Iterator {
                drop(borrow);
                return Err(PyError::attribute_error(
                    format!(
                        "'{}' object has no attribute 'close'",
                        full_type_name_str(&receiver)
                    ),
                    Some("close".to_string()),
                    Some(receiver.clone()),
                ));
            }
        }

        let mut borrow = match state_rc.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => {
                return Err(pyrust_core::value_err!("generator already executing"));
            }
        };
        // A `GenDriving` placeholder: the frame is checked out by the
        // gen-drive trampoline (#2253) — the generator is executing
        // (issue #2285).
        if borrow.is::<GenDriving>() {
            return Err(pyrust_core::value_err!("generator already executing"));
        }
        let frame = borrow
            .downcast_mut::<GeneratorFrame>()
            .ok_or_else(|| PyError::runtime("invalid generator state".to_string()))?;
        self.close_generator_frame(frame)
    }

    /// Finalize a generator queued by `GeneratorFrame`'s `Drop` when its last
    /// reference went away unfinished: CPython's `_PyGen_Finalize` (issue
    /// #3739). An async generator whose first iteration captured a
    /// `sys.set_asyncgen_hooks` finalizer is handed to that hook; any other
    /// generator is closed, so its `finally` blocks run. A failure is
    /// reported through `sys.unraisablehook` with the generator as `object`.
    pub(crate) fn finalize_dropped_generator(&mut self, generator: Value) {
        let ValueKind::Generator(cell) = generator.kind() else {
            return;
        };
        let hook = cell.try_borrow_mut().ok().and_then(|mut state| {
            state
                .downcast_mut::<GeneratorFrame>()
                .and_then(|frame| frame.cold.get_mut().as_deref_mut())
                .and_then(|cold| cold.asyncgen_finalizer.take())
        });
        let result = match hook {
            Some(hook) => {
                let arg = [ExpandedCallArg {
                    name: None,
                    value: generator.clone(),
                }];
                self.call_function_expanded(hook, &arg)
            }
            None => self.generator_close(generator.clone()),
        };
        if let Err(err) = result {
            let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
            self.report_unraisable(err, &frames, None, generator);
        }
    }

    /// Close one already-borrowed Python generator/coroutine frame by
    /// injecting `GeneratorExit` at its current suspension point.
    fn close_generator_frame(&mut self, frame: &mut GeneratorFrame) -> Result<Value> {
        if frame.done {
            return Ok(Value::none());
        }
        // CPython's `gen_close`: a frame that never started just completes,
        // without entering it (no `sys.monitoring` events, issue #3859).
        if frame.pc == 0 {
            frame.done = true;
            return Ok(Value::none());
        }

        let inject = pyrust_core::py_err!("GeneratorExit", String::new());
        let saved = pyrust_core::take_captured_error_frames();
        match self.resume_generator_with_exc(frame, Some(inject), Value::none()) {
            // Generator yielded again instead of returning/re-raising — that's
            // an error in CPython.  Like CPython (`gen_close`), the frame stays
            // suspended at the new yield: a later `close()` injects
            // `GeneratorExit` there again, so enclosing `finally` blocks still
            // run (#3357).  The message names the frame's kind.
            Ok(_yielded) => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                let kind = if frame.is_async_generator() {
                    "async generator"
                } else if frame.is_coroutine {
                    "coroutine"
                } else {
                    "generator"
                };
                Err(pyrust_core::runtime_err!("{kind} ignored GeneratorExit"))
            }
            // Generator returned normally (StopIteration synthesised).
            Err(ref e) if is_stop_iteration_error(e) => {
                pyrust_core::restore_captured_error_frames(saved);
                self.forget_swallowed_reraise();
                Ok(Value::none())
            }
            // Generator re-raised GeneratorExit — that's the expected close
            // behaviour, swallow it.  Subclasses are equally valid.
            Err(ref e) if e.class_name_is("GeneratorExit") => {
                pyrust_core::restore_captured_error_frames(saved);
                self.forget_swallowed_reraise();
                Ok(Value::none())
            }
            Err(e) => Err(e),
        }
    }

    /// Drop the one-shot re-raise bookkeeping of an exception that escaped a
    /// frame and was then swallowed natively. A `with` block whose `__exit__`
    /// declines `GeneratorExit` re-raises it bare; when `close()` absorbs it,
    /// no VM handler consumes `reraise_is_bare`, and the next exception a
    /// handler catches would otherwise keep a stale traceback (#3739).
    fn forget_swallowed_reraise(&mut self) {
        self.reraise_is_bare = false;
        self.cold.reraised_with_traceback = None;
    }

    /// Return the family-specific reuse error for a completed async-generator
    /// awaitable, before `throw()` validates its argument list or exception.
    fn async_gen_asend_reuse_error(receiver: &Value) -> Option<PyError> {
        let ValueKind::Generator(state_rc) = receiver.kind() else {
            return None;
        };
        let Ok(borrow) = state_rc.try_borrow() else {
            return None;
        };
        let asend = borrow.downcast_ref::<AsyncGenASend>()?;
        if !asend.done {
            return None;
        }
        Some(if asend.is_close_or_throw {
            pyrust_core::runtime_err!("cannot reuse already awaited aclose()/athrow()")
        } else {
            pyrust_core::runtime_err!("cannot reuse already awaited __anext__()/asend()")
        })
    }

    /// Apply CPython's receiver-specific terminal state when legacy
    /// `throw(type, value, traceback)` rejects a non-traceback third argument.
    /// The original TypeError remains the visible result; this cold helper
    /// only performs the cleanup that CPython does before returning it.
    fn cleanup_invalid_throw_traceback(&mut self, receiver: &Value) {
        let ValueKind::Generator(state_rc) = receiver.kind() else {
            return;
        };
        let Ok(mut state) = state_rc.try_borrow_mut() else {
            return;
        };

        if let Some(asend) = state.downcast_mut::<AsyncGenASend>() {
            // Fresh aclose/athrow wrappers retain their pending injected
            // exception after validation fails.  Ordinary __anext__/asend
            // wrappers instead become one-shot exhausted awaitables.
            if asend.is_close_or_throw {
                return;
            }
            let agen = asend.started.then(|| Rc::clone(&asend.agen));
            asend.done = true;
            drop(state);

            // A started wrapper is the coroutine currently driving the async
            // generator.  Closing it injects GeneratorExit through the
            // suspended frame so Python finally blocks run synchronously.
            if let Some(agen) = agen
                && let Ok(mut agen_state) = agen.try_borrow_mut()
                && let Some(frame) = agen_state.downcast_mut::<GeneratorFrame>()
            {
                let _ = self.close_generator_frame(frame);
                frame.clear_async_gen_running_owner();
            }
            return;
        }

        // A validation failure closes an already-started coroutine receiver,
        // but leaves a plain generator (and a fresh coroutine) resumable.
        if let Some(frame) = state.downcast_mut::<GeneratorFrame>()
            && frame.is_coroutine
            && !frame.is_async_generator()
            && frame.pc != 0
            && !frame.done
        {
            let _ = self.close_generator_frame(frame);
        }
    }

    /// Implementation of `generator.throw(exc)`.
    ///
    /// Injects `exc` at the current yield point.  If the generator catches it
    /// and yields, returns that value.  If it returns normally, raises
    /// `StopIteration`.  Otherwise propagates the (re-raised or new)
    /// exception.
    fn generator_throw(&mut self, receiver: Value, exc: Value) -> Result<Value> {
        let state_rc = match receiver.kind() {
            ValueKind::Generator(rc) => Rc::clone(rc),
            _ => {
                return Err(pyrust_core::type_err!(
                    "generator.throw() called on non-generator"
                ));
            }
        };

        // Convert `exc` argument into a concrete exception instance so we can
        // hand it to the VM via `PyError::Raised`.  Accepts the same shapes as
        // a `raise` statement: an exception class (auto-instantiates) or an
        // exception instance.  coerce_to_exception already raises TypeError for
        // non-exception values, matching CPython's generator.throw() behaviour.
        let exc_val = self.coerce_throw_exception(exc)?;

        if let Some((gen_fn, state)) = provider_generator(&receiver) {
            let op = crate::interpreter::ProviderGenOp::Throw(PyError::raised(exc_val));
            return gen_fn(self, &state, op)?
                .ok_or_else(|| pyrust_core::py_err!("StopIteration", String::new()));
        }

        // Re-entrancy guard: see generator_close for rationale.
        {
            let mut borrow = match state_rc.try_borrow_mut() {
                Ok(b) => b,
                Err(_) => {
                    return Err(pyrust_core::value_err!("generator already executing"));
                }
            };
            // Throw through the one-shot wrapper into the async generator's
            // current suspension point. The step driver handles either a
            // caught exception or propagation and completes the wrapper.
            if let Some(asend) = borrow.downcast_mut::<AsyncGenASend>() {
                asend.throw_exc = Some(PyError::raised(exc_val));
                drop(borrow);
                return self.step_async_gen_asend(&state_rc, Value::none(), false);
            }
            // Built-in / native iterators do not expose `throw()` (issue #2981).
            if state_rc.kind() == GeneratorKind::Iterator {
                drop(borrow);
                return Err(PyError::attribute_error(
                    format!(
                        "'{}' object has no attribute 'throw'",
                        full_type_name_str(&receiver)
                    ),
                    Some("throw".to_string()),
                    Some(receiver.clone()),
                ));
            }
        }

        let mut borrow = match state_rc.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => {
                return Err(pyrust_core::value_err!("generator already executing"));
            }
        };
        // A `GenDriving` placeholder: the frame is checked out by the
        // gen-drive trampoline (#2253) — the generator is executing
        // (issue #2285).
        if borrow.is::<GenDriving>() {
            return Err(pyrust_core::value_err!("generator already executing"));
        }
        let frame = borrow
            .downcast_mut::<GeneratorFrame>()
            .ok_or_else(|| PyError::runtime("invalid generator state".to_string()))?;
        if frame.done {
            if frame.is_coroutine && !frame.is_async_generator() {
                return Err(pyrust_core::runtime_err!(
                    "cannot reuse already awaited coroutine"
                ));
            }
            // throw() on an exhausted generator re-raises the exception
            // immediately (CPython behaviour).
            return Err(PyError::raised(exc_val));
        }

        let inject = PyError::raised(exc_val);
        match self.resume_generator_with_exc(frame, Some(inject), Value::none()) {
            // Generator caught the injected exception and yielded.
            Ok(v) => Ok(v),
            // Generator returned normally: propagate the original StopIteration so
            // .value (set by resume_generator_with_exc via instantiate_exception)
            // is preserved (PEP 380 / issue #600).
            Err(e) if is_stop_iteration_error(&e) => Err(e),
            // Any other propagating error (including a re-raise of the
            // injected exception) flows through unchanged.
            Err(e) => Err(e),
        }
    }

    /// Implementation of `generator.send(value)`.
    ///
    /// Resumes the generator and delivers `sent_value` as the result of the
    /// suspended `yield` expression inside the body.  Equivalent to `next(g)`
    /// when `sent_value` is `None`.
    ///
    /// CPython raises `TypeError: can't send non-None value to a just-started
    /// generator` when called on a generator that has never been advanced to
    /// its first `yield`.
    fn generator_send(&mut self, receiver: Value, sent_value: Value) -> Result<Value> {
        if let Some((gen_fn, state)) = provider_generator(&receiver) {
            let op = crate::interpreter::ProviderGenOp::Send(sent_value);
            return gen_fn(self, &state, op)?
                .ok_or_else(|| pyrust_core::py_err!("StopIteration", String::new()));
        }
        let state_rc = match receiver.kind() {
            ValueKind::Generator(rc) => Rc::clone(rc),
            _ => {
                return Err(pyrust_core::type_err!(
                    "generator.send() called on non-generator"
                ));
            }
        };

        let mut borrow = match state_rc.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => {
                return Err(pyrust_core::value_err!("generator already executing"));
            }
        };

        // Async-generator `__anext__`/`asend` awaitables expose the same
        // synchronous `send()` entry point that `await` drives. Route it to
        // the existing one-step async-generator driver instead of treating its
        // state cell as a plain GeneratorFrame.
        if borrow.is::<AsyncGenASend>() {
            drop(borrow);
            return self.step_async_gen_asend(&state_rc, sent_value, true);
        }
        if borrow.is::<AnextAwaitable>() {
            drop(borrow);
            return self.step_anext_awaitable_send(&state_rc, sent_value);
        }

        // Built-in / native iterators do not support send() (issue #2981).
        if state_rc.kind() == GeneratorKind::Iterator {
            drop(borrow);
            return Err(PyError::attribute_error(
                format!(
                    "'{}' object has no attribute 'send'",
                    full_type_name_str(&receiver)
                ),
                Some("send".to_string()),
                Some(receiver.clone()),
            ));
        }

        // A `GenDriving` placeholder: the frame is checked out by the
        // gen-drive trampoline (#2253) — the generator is executing
        // (issue #2285).
        if borrow.is::<GenDriving>() {
            return Err(pyrust_core::value_err!("generator already executing"));
        }
        let frame = borrow
            .downcast_mut::<GeneratorFrame>()
            .ok_or_else(|| PyError::runtime("invalid generator state".to_string()))?;

        if frame.done {
            if frame.is_coroutine && !frame.is_async_generator() {
                return Err(pyrust_core::runtime_err!(
                    "cannot reuse already awaited coroutine"
                ));
            }
            // Exhausted generator: StopIteration() with no args → .value is None.
            let exc = if let Some(cls) = self.cold.exc_classes.get("StopIteration") {
                PyError::raised(instantiate_exception(cls, vec![]))
            } else {
                pyrust_core::py_err!("StopIteration", String::new())
            };
            return Err(exc);
        }

        // CPython: sending a non-None value to a just-started generator is an
        // error.  A just-started generator has pc == 0 (never been resumed).
        if frame.pc == 0 && !sent_value.is_none() {
            return Err(pyrust_core::type_err!(
                "can't send non-None value to a just-started generator"
            ));
        }

        match self.resume_generator_with_exc(frame, None, sent_value) {
            Ok(yielded) => Ok(yielded),
            // Propagate the original StopIteration so .value is preserved
            // (PEP 380 / issue #600).  Mirrors the same fix in call_next.
            Err(e) if is_stop_iteration_error(&e) => Err(e),
            Err(e) => Err(e),
        }
    }

    /// Build the awaitable returned by an async generator's
    /// `__anext__`/`asend`/`athrow`/`aclose` (#2280).  `receiver` must be an
    /// async-generator `Value`.  The returned `Value::generator(AsyncGenASend)`
    /// is accepted by `get_awaitable` and stepped by `YieldFrom`.
    fn make_async_gen_asend(
        &mut self,
        receiver: &Value,
        send_value: Option<Value>,
        throw_exc: Option<PyError>,
        is_aclose: bool,
    ) -> Result<Value> {
        let agen = match receiver.kind() {
            ValueKind::Generator(rc) => Rc::clone(rc),
            _ => {
                return Err(pyrust_core::type_err!(
                    "asynchronous generator method called on non-async-generator"
                ));
            }
        };
        self.async_gen_init_hooks(receiver, &agen)?;
        let is_close_or_throw = throw_exc.is_some();
        let asend = AsyncGenASend {
            agen,
            send_value,
            throw_exc,
            started: false,
            done: false,
            is_close_or_throw,
            is_aclose,
        };
        Ok(Value::generator(Box::new(asend)))
    }
}

impl Interpreter {
    /// CPython's `async_gen_init_hooks` (issue #3739): the first
    /// `__anext__` / `asend` / `athrow` / `aclose` call on an async generator
    /// captures the current `sys.set_asyncgen_hooks` finalizer — called with
    /// the generator if it is later dropped unfinished — and calls the
    /// `firstiter` hook with it. Later calls do nothing, even if the first
    /// `firstiter` call raised.
    fn async_gen_init_hooks(&mut self, receiver: &Value, agen: &Rc<GeneratorCell>) -> Result<()> {
        if agen.kind() != GeneratorKind::AsyncGenerator {
            return Ok(());
        }
        let (firstiter, newly_counted) = {
            // A running generator (its cell checked out) has already been
            // iterated, so its hooks were initialized then.
            let Ok(mut state) = agen.try_borrow_mut() else {
                return Ok(());
            };
            let Some(frame) = state.downcast_mut::<GeneratorFrame>() else {
                return Ok(());
            };
            if frame
                .cold
                .get_mut()
                .as_deref()
                .is_some_and(|cold| cold.asyncgen_hooks_inited)
            {
                return Ok(());
            }
            let (firstiter, finalizer) = self.features().sys_with(|state| {
                (
                    state.asyncgen_firstiter.clone(),
                    state.asyncgen_finalizer.clone(),
                )
            });
            let cold = frame.cold.get_mut().get_or_insert_with(Default::default);
            cold.asyncgen_hooks_inited = true;
            let has_finalizer = !finalizer.is_none();
            if has_finalizer {
                cold.asyncgen_finalizer = Some(finalizer);
            }
            // The finalizer must run as soon as the generator is dropped, so
            // keep the per-instruction finalizer polling on while it lives.
            let newly_counted = has_finalizer && !frame.finalizer_counted;
            frame.finalizer_counted |= newly_counted;
            (firstiter, newly_counted)
        };
        if newly_counted {
            self.note_finalizable_generator();
        }
        if !firstiter.is_none() {
            let arg = [ExpandedCallArg {
                name: None,
                value: receiver.clone(),
            }];
            self.call_function_expanded(firstiter, &arg)?;
        }
        Ok(())
    }
}

/// The generator-protocol hook of a provider iterator and the state it acts on.
type ProviderGenerator = (
    crate::interpreter::ProviderIteratorGenFn,
    Rc<std::cell::RefCell<Box<dyn std::any::Any>>>,
);

/// The generator-protocol hook and state of a provider iterator that stands
/// in for a Python generator (see `ProviderIterator::with_generator_protocol`).
fn provider_generator(receiver: &Value) -> Option<ProviderGenerator> {
    let ValueKind::Generator(cell) = receiver.kind() else {
        return None;
    };
    let state = cell.try_borrow().ok()?;
    let provider = state.downcast_ref::<crate::interpreter::ProviderIterator>()?;
    let gen_fn = provider.generator_fn()?;
    Some((gen_fn, Rc::clone(provider.state_rc())))
}

/// Arity error for the `__iter__` / `__next__` slot wrappers reached through a
/// generator-backed object.  A concrete built-in iterator class reports the
/// slot-wrapper wording CPython uses (`expected 0 arguments, got 1`); frame
/// generators keep their established message.
#[cold]
#[inline(never)]
fn generator_slot_arity_error(receiver: &Value, method: &str, given: usize) -> PyError {
    if native_iterator_class(receiver).is_some() {
        return wrapper_arity_error(0, given);
    }
    pyrust_core::type_err!("generator.{method}() takes no arguments")
}
