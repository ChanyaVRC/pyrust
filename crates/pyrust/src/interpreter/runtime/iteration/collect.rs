// Interpreter-aware materialisation of arbitrary Python iterables.

impl Interpreter {
    /// Materialise an iterable for the `list()` / `tuple()` constructors.
    ///
    /// CPython asks a reverse sequence iterator for a length hint before
    /// draining it. For a user `__len__` + `__getitem__` sequence that hint
    /// re-checks the live `__len__` slot, but it does not change the reverse
    /// iterator's fixed initial index. Keep that constructor-only callback
    /// here rather than adding it to every consumer of `collect_iterable`
    /// (`sum`, `join`, and other consumers do not all request a hint).
    pub(crate) fn collect_sequence_constructor_iterable(
        &mut self,
        val: &Value,
    ) -> Result<Vec<Value>> {
        // list(mappingproxy) / tuple(mappingproxy) first acquire the owner's
        // iterator, then ask the proxy for a length hint (which delegates to
        // the owner's __len__). Preserve that observable callback ordering.
        if let Some(items) = self.collect_mapping_proxy_with_length_hint(val)? {
            return Ok(items);
        }
        if self.instance_has_length_hint_slot(val) {
            let iterator = make_iterator(self, val)?;
            let _ = self.object_length_hint(val, 8)?;
            return self.collect_iterator(&iterator);
        }
        self.probe_reverse_getitem_length_hint(val)?;
        self.collect_iterable(val)
    }

    /// True if `val` is a `PyInstance` whose class defines `__len__` or
    /// `__length_hint__`, so sized sequence consumers (`list`, `tuple`,
    /// `list.extend`, `sorted`) must invoke `PyObject_LengthHint` after
    /// acquiring the iterator (CPython `list_extend` ordering).
    pub(crate) fn instance_has_length_hint_slot(&self, val: &Value) -> bool {
        let ValueKind::PyInstance(instance) = val.kind() else {
            return false;
        };
        let class = Rc::clone(&instance.borrow().class);
        lookup_class_attr(&class, "__len__").is_some()
            || lookup_class_attr(&class, "__length_hint__").is_some()
    }

    /// Acquire an object-backed mappingproxy's delegated iterator, then probe
    /// the proxy length hint before consuming it. CPython's sized consumers
    /// (list, starred displays, list.extend, and sorted) expose this ordering;
    /// consumers such as sum intentionally do not request a hint.
    pub(crate) fn mapping_proxy_iterator_with_length_hint(
        &mut self,
        val: &Value,
    ) -> Result<Option<Value>> {
        let Some(owner) = pyrust_builtins::mapping_proxy::owner_of(val) else {
            return Ok(None);
        };
        let iterator = make_iterator(self, &owner)?;
        let _ = self.object_length_hint(val, 8)?;
        Ok(Some(iterator))
    }

    /// Materialising companion to mapping_proxy_iterator_with_length_hint.
    pub(crate) fn collect_mapping_proxy_with_length_hint(
        &mut self,
        val: &Value,
    ) -> Result<Option<Vec<Value>>> {
        let Some(iterator) = self.mapping_proxy_iterator_with_length_hint(val)? else {
            return Ok(None);
        };
        Ok(Some(self.collect_iterator(&iterator)?))
    }
    fn probe_reverse_getitem_length_hint(&mut self, val: &Value) -> Result<()> {
        let ValueKind::Generator(state_rc) = val.kind() else {
            return Ok(());
        };
        // Only a built-in iterator can be the legacy `__getitem__` walk this
        // probes for.  Reading the cell of a Python frame instead answered
        // `list(coro)` taken from inside the coroutine with the re-entrancy
        // error, ahead of the `is_coroutine_value` refusal below (#2978).
        if state_rc.kind().frame_type_name().is_some() {
            return Ok(());
        }
        let object = {
            let state = state_rc
                .try_borrow()
                .map_err(|_| pyrust_core::value_err!("generator already executing"))?;
            let Some(iterator) = state.downcast_ref::<GetItemIter>() else {
                return Ok(());
            };
            if iterator.step >= 0 || iterator.exhausted || iterator.remaining == Some(0) {
                return Ok(());
            }
            iterator.obj.clone()
        };
        let length_method = match lookup_value_special_method(&object, "__len__") {
            Some(Ok(method)) => method,
            Some(Err(error)) if error.class_name_is("TypeError") => return Ok(()),
            Some(Err(error)) => return Err(error),
            None => return Ok(()),
        };
        let length = match invoke_class_method(self, length_method, object, &[]) {
            Ok(length) => length,
            // `reversed.__length_hint__` clears a TypeError from the live
            // sequence length and reports zero. Other exceptions propagate.
            Err(error) if error.class_name_is("TypeError") => return Ok(()),
            Err(error) => return Err(error),
        };
        match self.normalize_len_result(&length) {
            Ok(_) => Ok(()),
            // The reverse iterator's C-level length hint treats an invalid
            // `__len__` result like a cleared TypeError and zero. Keep that
            // consumer-specific policy here while sharing protocol dispatch
            // and result validation with `len()` and truth-value testing.
            Err(error) if error.class_name_is("TypeError") => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Collect all values from an iterable (including generators) into a Vec.
    pub(crate) fn collect_iterable(&mut self, val: &Value) -> Result<Vec<Value>> {
        // A coroutine (`async def`, issue #1039) is not iterable — `list(coro)`,
        // `tuple(coro)`, unpacking, etc. all raise TypeError, matching CPython.
        if is_coroutine_value(val) {
            // Name the exact type, as every sibling refusal does: an async
            // generator is a coroutine frame here but reports its own noun.
            let type_name = full_type_name_str(val);
            return Err(pyrust_core::type_err!(
                "'{type_name}' object is not iterable"
            ));
        }
        if let ValueKind::Generator(state_rc) = val.kind() {
            let state_rc = Rc::clone(state_rc);

            // Fast path: NativeIterFrame — drain remaining items in one shot.
            //
            // `try_borrow_mut`: the cell is mutably checked out while the
            // generator's own body executes, so a re-entrant `list(g)` /
            // `sum(g)` / unpack from inside `g` raises CPython's
            // `ValueError: generator already executing` instead of panicking
            // on the re-borrow (issue #2285).
            let mut probe = state_rc
                .try_borrow_mut()
                .map_err(|_| pyrust_core::value_err!("generator already executing"))?;
            if let Some(native) = probe.downcast_mut::<NativeIterFrame>() {
                return native.drain_remaining();
            }

            // Single-probe dispatch on the concrete iterator-state type for
            // everything else; see `call_next` for the rationale (#2315).
            let tid = {
                let any_ref: &dyn std::any::Any = &**probe;
                any_ref.type_id()
            };
            drop(probe);
            use std::any::TypeId;

            // A `GenDriving` placeholder means the frame is checked out by
            // the gen-drive trampoline (#2253) — the generator is executing,
            // so collecting it re-entrantly raises the already-executing
            // error (issue #2285).
            if tid == TypeId::of::<GenDriving>() {
                return Err(pyrust_core::value_err!("generator already executing"));
            }

            // GeneratorFrame path: drain the generator to exhaustion in one
            // VM entry (#3914). The cell stays mutably borrowed throughout,
            // so a re-entrant `list(g)` from inside `g` still raises the
            // already-executing error above.
            if tid == TypeId::of::<GeneratorFrame>() {
                let saved = pyrust_core::take_captured_error_frames();
                let mut items = Vec::new();
                let mut borrow = state_rc
                    .try_borrow_mut()
                    .map_err(|_| pyrust_core::value_err!("generator already executing"))?;
                let frame = borrow
                    .downcast_mut::<GeneratorFrame>()
                    .ok_or_else(|| PyError::runtime("invalid generator state".to_string()))?;
                self.resume_generator_collect(frame, &mut items)?;
                drop(borrow);
                pyrust_core::restore_captured_error_frames(saved);
                return Ok(items);
            }

            // Concrete lazy iterators share their one-step implementation with
            // `call_next` and `ForIter`.  Like CPython's `PyIter_Next`, any
            // `StopIteration` raised by a wrapped callable (e.g. `map`/`filter`
            // function or `iter(callable, sentinel)`) terminates collection
            // cleanly without latching the iterator exhausted (issue #2983).
            macro_rules! collect_steps {
                ($step:ident) => {{
                    let saved = pyrust_core::take_captured_error_frames();
                    let mut items = Vec::new();
                    loop {
                        match self.$step(&state_rc) {
                            Ok(Some(value)) => items.push(value),
                            Ok(None) => break,
                            Err(ref error) if is_stop_iteration_error(error) => break,
                            Err(error) => return Err(error),
                        }
                    }
                    pyrust_core::restore_captured_error_frames(saved);
                    return Ok(items);
                }};
            }

            if tid == TypeId::of::<AsyncGenASend>() {
                let saved = pyrust_core::take_captured_error_frames();
                let mut items = Vec::new();
                loop {
                    match self.step_async_gen_asend(&state_rc, Value::none(), true) {
                        Ok(value) => items.push(value),
                        Err(ref error) if is_stop_iteration_error(error) => break,
                        Err(error) => return Err(error),
                    }
                }
                pyrust_core::restore_captured_error_frames(saved);
                return Ok(items);
            }
            if tid == TypeId::of::<AnextAwaitable>() {
                let saved = pyrust_core::take_captured_error_frames();
                let mut items = Vec::new();
                loop {
                    match self.step_anext_awaitable_send(&state_rc, Value::none()) {
                        Ok(value) => items.push(value),
                        Err(ref error) if is_stop_iteration_error(error) => break,
                        Err(error) => return Err(error),
                    }
                }
                pyrust_core::restore_captured_error_frames(saved);
                return Ok(items);
            }
            if tid == TypeId::of::<CallableIter>() {
                collect_steps!(step_callable_iter);
            }
            if tid == TypeId::of::<GetItemIter>() {
                collect_steps!(step_getitem_iter);
            }
            if tid == TypeId::of::<MapIter>() {
                let mut items = Vec::new();
                self.for_each_map_iter(&state_rc, |_, value| {
                    items.push(value);
                    Ok(())
                })?;
                return Ok(items);
            }
            if tid == TypeId::of::<FilterIter>() {
                collect_steps!(step_filter_iter);
            }
            if tid == TypeId::of::<ProviderIterator>() {
                collect_steps!(step_provider_iterator);
            }
            if tid == TypeId::of::<EnumerateIter>() {
                collect_steps!(step_enumerate_iter);
            }
            if tid == TypeId::of::<ZipIter>() {
                collect_steps!(step_zip_iter);
            }
            if tid == TypeId::of::<RangeIter>() {
                collect_steps!(step_range_iter);
            }
            if tid == TypeId::of::<BigRangeIter>() {
                collect_steps!(step_bigrange_iter);
            }

            Err(PyError::runtime("invalid generator state".to_string()))
        } else if let ValueKind::PyInstance(instance) = val.kind() {
            // CPython fallback order is `__iter__` first, then the legacy
            // sequence-iter protocol via `__getitem__`. Having only `__next__`
            // does not make a class iterable.
            let instance = Rc::clone(instance);
            let class = Rc::clone(&instance.borrow().class);
            let iter_method = lookup_class_attr(&class, "__iter__")
                .filter(|method| !is_inherited_builtin_iter_sentinel(&class, method));
            let user_iter = resolve_instance_iter_slot(self, &instance, iter_method)?;

            if matches!(&user_iter, ResolvedIterSlot::LookupFailed) {
                let getitem = lookup_class_attr(&class, "__getitem__");
                match resolve_iter_fallback(val, getitem)? {
                    IterFallback::GetItem => {
                        let iterator = make_getitem_iterator(val.clone());
                        return self.collect_iterator(&iterator);
                    }
                    IterFallback::NativeBacking(backing) => {
                        return self.collect_iterable(&backing);
                    }
                    IterFallback::Missing => {
                        return Err(pyrust_core::type_err!(
                            "'{}' object is not iterable",
                            class.borrow().name
                        ));
                    }
                }
            }

            // A primitive subclass without a user override iterates its backing
            // value. Validate the class/backing relationship because
            // `__builtin_data__` is writable by Python code (#2975). Preserve
            // the carrier class name in not-iterable errors.
            if matches!(&user_iter, ResolvedIterSlot::Missing)
                && let Some(backing) = effective_builtin_receiver(val, &[])
            {
                return self.collect_iterable(&backing).map_err(|error| {
                    if error.class_name_is("TypeError") {
                        pyrust_core::type_err!("'{}' object is not iterable", class.borrow().name)
                    } else {
                        error
                    }
                });
            }

            let iterator = match user_iter {
                ResolvedIterSlot::Iterator(iterator) => iterator,
                ResolvedIterSlot::Missing if lookup_class_attr(&class, "__getitem__").is_some() => {
                    self.make_getitem_iter(Rc::clone(&instance))?
                }
                ResolvedIterSlot::Missing => {
                    return Err(pyrust_core::type_err!(
                        "'{}' object is not iterable",
                        class.borrow().name
                    ));
                }
                ResolvedIterSlot::NonIterable => {
                    return Err(pyrust_core::type_err!(
                        "'{}' object is not iterable",
                        class.borrow().name
                    ));
                }
                ResolvedIterSlot::LookupFailed => unreachable!("handled above"),
            };
            let iterator = validate_iterator_result(iterator)?;

            self.collect_iterator(&iterator)
        } else if let ValueKind::PyClass(class) = val.kind()
            && (metaclass_dunder(class, "__iter__").is_some()
                || metaclass_dunder(class, "__getitem__").is_some())
        {
            let iterator = match resolve_metaclass_iter_slot(self, class)? {
                ResolvedIterSlot::Iterator(iterator) => iterator,
                ResolvedIterSlot::LookupFailed | ResolvedIterSlot::Missing => {
                    let getitem = metaclass_dunder_for_call(class, "__getitem__").transpose()?;
                    match resolve_iter_fallback(val, getitem)? {
                        IterFallback::GetItem => make_getitem_iterator(val.clone()),
                        IterFallback::Missing => {
                            return Err(pyrust_core::type_err!(
                                "'{}' object is not iterable",
                                value_type_name_str(val)
                            ));
                        }
                        IterFallback::NativeBacking(_) => unreachable!(),
                    }
                }
                ResolvedIterSlot::NonIterable => {
                    return Err(pyrust_core::type_err!(
                        "'{}' object is not iterable",
                        value_type_name_str(val)
                    ));
                }
            };
            let iterator = validate_iterator_result(iterator)?;
            self.collect_iterator(&iterator)
        } else if val.is_builtin_object() {
            let ValueKind::BuiltinObject { ops, state } = val.kind() else {
                unreachable!("is_builtin_object tag must match ValueKind")
            };
            if pyrust_builtins::mapping_proxy::is_object_proxy_ops(ops) {
                let owner = pyrust_builtins::mapping_proxy::owner_from_state(state)
                    .expect("object mappingproxy state");
                self.collect_iterable(&owner)
            } else {
                iter_values(val)
            }
        } else {
            iter_values(val)
        }
    }

    /// Drain a value that has already passed iterator acquisition/validation.
    ///
    /// Unlike [`Interpreter::collect_iterable`], this never calls `__iter__`.
    /// Consumers such as `str.join` can therefore translate acquisition
    /// TypeErrors while preserving every exception raised later by `__next__`.
    pub(crate) fn collect_iterator(&mut self, iterator: &Value) -> Result<Vec<Value>> {
        match iterator.kind() {
            ValueKind::Generator(_) => self.collect_iterable(iterator),
            ValueKind::BuiltinObject { ops, .. } if ops.is_iterator() => {
                self.collect_iterable(iterator)
            }
            ValueKind::PyInstance(iter_instance) => {
                let iter_class = Rc::clone(&iter_instance.borrow().class);
                let Some(next_method) = lookup_class_attr(&iter_class, "__next__") else {
                    return Err(pyrust_core::type_err!(
                        "'{}' object is not an iterator",
                        iter_class.borrow().name
                    ));
                };
                let saved = pyrust_core::take_captured_error_frames();
                let mut items = Vec::new();
                // A native-state iterator publishing a loop step (`iter(array)`,
                // `io.BytesIO`, `io.StringIO`, #4114, #4153) is drained in place
                // while its class still resolves `__next__` to the hook's
                // method; a refused step consumed nothing, so the generic loop
                // below resumes right there.
                if let Some(mut cursor) = classify_inline_native_step(iter_instance) {
                    loop {
                        match advance_inline_native_step(&mut cursor) {
                            pyrust_core::NativeLoopStep::Item(value) => items.push(value),
                            pyrust_core::NativeLoopStep::Exhausted => {
                                pyrust_core::restore_captured_error_frames(saved);
                                return Ok(items);
                            }
                            pyrust_core::NativeLoopStep::Error(error) => return Err(error),
                            pyrust_core::NativeLoopStep::Fallback => break,
                        }
                    }
                } else if let Some(mut cursor) = classify_native_step(iter_instance) {
                    loop {
                        match advance_native_step(&mut cursor) {
                            pyrust_core::NativeLoopStep::Item(value) => items.push(value),
                            pyrust_core::NativeLoopStep::Exhausted => {
                                pyrust_core::restore_captured_error_frames(saved);
                                return Ok(items);
                            }
                            pyrust_core::NativeLoopStep::Error(error) => return Err(error),
                            pyrust_core::NativeLoopStep::Fallback => break,
                        }
                    }
                }
                loop {
                    match invoke_class_method(self, next_method.clone(), iterator.clone(), &[]) {
                        Ok(value) => items.push(value),
                        Err(ref error) if is_stop_iteration_error(error) => break,
                        Err(error) => return Err(error),
                    }
                }
                pyrust_core::restore_captured_error_frames(saved);
                Ok(items)
            }
            _ => Err(pyrust_core::type_err!(
                "'{}' object is not an iterator",
                value_type_name_str(iterator)
            )),
        }
    }
}
