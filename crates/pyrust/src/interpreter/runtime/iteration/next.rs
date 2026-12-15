// Canonical iterator protocol advancement shared by the VM and built-in APIs.
impl Interpreter {
    /// Build a lazy iterator wrapping the legacy `__getitem__`
    /// sequence-iter protocol for `inst_rc`. Returns a
    /// `Value::generator(...)` that downcasts to [`GetItemIter`].
    /// Each `next()` call invokes `inst.__getitem__(i)` once, so an early exit
    /// does not evaluate unused indices.
    pub(crate) fn make_getitem_iter(&self, inst_rc: Rc<RefCell<PyInstance>>) -> Result<Value> {
        let class = Rc::clone(&inst_rc.borrow().class);
        let method_val = lookup_class_attr(&class, "__getitem__").ok_or_else(|| {
            pyrust_core::type_err!("'{}' object is not iterable", class.borrow().name)
        })?;
        let obj = Value::py_instance(inst_rc);
        Ok(Value::generator(Box::new(GetItemIter {
            obj,
            method: method_val,
            length_method: None,
            index: 0,
            step: 1,
            remaining: None,
            exhausted: false,
        })))
    }

    /// Resolve one `next()` step: yield the produced value, or raise a bare
    /// `StopIteration` if the cursor is exhausted.  Shared by every built-in
    /// iterator arm in [`Self::advance_iterator`], which previously inlined
    /// this same match.
    fn step_or_stop(item: Option<Value>) -> Result<Value> {
        item.ok_or_else(|| pyrust_core::py_err!("StopIteration", String::new()))
    }

    /// Call next() on a generator or any object with __next__.
    ///
    /// `default`, when supplied, replaces a `StopIteration` raised by the
    /// advance.  CPython's `builtin_next` catches exactly `StopIteration`
    /// — subclasses included, since it tests with `PyErr_ExceptionMatches`
    /// — and lets every other exception through, so a mutation-latched
    /// cursor's `RuntimeError` or a `__next__` that raises `ValueError`
    /// still propagates.
    ///
    /// The catch lives here, at the single entry point, rather than in the
    /// per-kind arms: [`Self::advance_iterator`] only has to report
    /// exhaustion as a `StopIteration` error and never has to know about
    /// `default`.  Issue #2966 was exactly the gap that per-arm handling
    /// left — built-in-module iterator classes raise
    /// `PyError::Named("StopIteration", …)` from their `__next__`, which
    /// the `PyInstance` arm's `PyError::Raised`-only match did not
    /// recognise, so `next(itertools.combinations([1], 2), "done")` raised
    /// instead of returning `"done"`.
    /// Advance `val` by one element, translating `StopIteration` (and its
    /// subclasses) into `Ok(None)` without leaking captured traceback frames.
    ///
    /// Equivalent to CPython's `PyIter_Next`: every non-`StopIteration`
    /// exception propagates unchanged with its own traceback frames intact,
    /// while any outer captured frames already present before this call are
    /// preserved across normal steps and swallowed `StopIteration`.
    #[inline]
    pub(crate) fn try_call_next(&mut self, val: &Value) -> Result<Option<Value>> {
        swallow_stop_iteration(|| self.advance_iterator(val))
    }

    /// Drive a native lazy iterator (`map`, `filter`, `enumerate`, `zip`, or a
    /// standard-library `ProviderIterator`) through `each`, one element at a
    /// time, without the per-element `try_call_next` -> `advance_iterator`
    /// `TypeId` cascade (#4086).
    ///
    /// Returns `Ok(false)` without consuming anything when `iter` is not one of
    /// those iterators (or its cell is already checked out), so the caller keeps
    /// its generic loop.  Otherwise the iterator is drained to exhaustion — or
    /// until `each` / a step fails — and `Ok(true)` is returned.
    ///
    /// Exactly like `PyIter_Next` (and [`Self::try_call_next`]), a
    /// `StopIteration` raised by a wrapped callable terminates the drain
    /// cleanly: the `step_*` helper has not latched the iterator `done`, so a
    /// later `next(it)` calls the callable again (#2983).  The iterator-state
    /// borrow is never held across a step or across `each`, so a callback may
    /// run arbitrary Python — including a re-entrant `next(it)` on the same
    /// iterator.  The captured-traceback-frame bookkeeping is scoped to each
    /// step alone, as in `swallow_stop_iteration`, so `each` runs with the
    /// outer frames it would have seen from the generic loop.
    ///
    /// A native-class iterator whose native state publishes a
    /// [`pyrust_core::BuiltinTypeOps::loop_step`] hook (`iter(array)`, #4114)
    /// is stepped in place through the same class-stamp guard as its `for`
    /// loop lane; should the hook stop standing in for `__next__` mid-way
    /// (a class mutation made by `each`), the rest is drained generically.
    pub(crate) fn for_each_native_step(
        &mut self,
        iter: &Value,
        mut each: impl FnMut(&mut Self, Value) -> Result<()>,
    ) -> Result<bool> {
        use std::any::TypeId;
        if let ValueKind::PyInstance(instance) = iter.kind() {
            if let Some(mut cursor) = classify_inline_native_step(instance) {
                loop {
                    match advance_inline_native_step(&mut cursor) {
                        pyrust_core::NativeLoopStep::Item(item) => each(self, item)?,
                        pyrust_core::NativeLoopStep::Exhausted => return Ok(true),
                        pyrust_core::NativeLoopStep::Error(error) => return Err(error),
                        pyrust_core::NativeLoopStep::Fallback => {
                            while let Some(item) = self.try_call_next(iter)? {
                                each(self, item)?;
                            }
                            return Ok(true);
                        }
                    }
                }
            }
            let Some(mut cursor) = classify_native_step(instance) else {
                return Ok(false);
            };
            loop {
                match advance_native_step(&mut cursor) {
                    pyrust_core::NativeLoopStep::Item(item) => each(self, item)?,
                    pyrust_core::NativeLoopStep::Exhausted => return Ok(true),
                    pyrust_core::NativeLoopStep::Error(error) => return Err(error),
                    pyrust_core::NativeLoopStep::Fallback => {
                        // Nothing was consumed by the refused step.
                        while let Some(item) = self.try_call_next(iter)? {
                            each(self, item)?;
                        }
                        return Ok(true);
                    }
                }
            }
        }
        let ValueKind::Generator(state_rc) = iter.kind() else {
            return Ok(false);
        };
        let state_rc = Rc::clone(state_rc);
        let tid = {
            let Ok(borrow) = state_rc.try_borrow() else {
                return Ok(false);
            };
            let any_ref: &dyn std::any::Any = &**borrow;
            any_ref.type_id()
        };

        if tid == TypeId::of::<MapIter>() {
            self.for_each_map_iter(&state_rc, each)?;
            return Ok(true);
        }

        type Step = fn(&mut Interpreter, &Rc<GeneratorCell>) -> Result<Option<Value>>;
        let step: Step = if tid == TypeId::of::<FilterIter>() {
            Interpreter::step_filter_iter
        } else if tid == TypeId::of::<EnumerateIter>() {
            Interpreter::step_enumerate_iter
        } else if tid == TypeId::of::<ZipIter>() {
            Interpreter::step_zip_iter
        } else if tid == TypeId::of::<ProviderIterator>() {
            Interpreter::step_provider_iterator
        } else {
            return Ok(false);
        };

        loop {
            let saved = pyrust_core::take_captured_error_frames();
            let item = match step(self, &state_rc) {
                Ok(Some(item)) => {
                    if saved.is_some() {
                        pyrust_core::restore_captured_error_frames(saved);
                    }
                    item
                }
                Ok(None) => {
                    pyrust_core::restore_captured_error_frames(saved);
                    return Ok(true);
                }
                Err(error) if is_stop_iteration_error(&error) => {
                    pyrust_core::restore_captured_error_frames(saved);
                    return Ok(true);
                }
                Err(error) => return Err(error),
            };
            each(self, item)?;
        }
    }

    /// Drain a [`MapIter`] cell through `each`, hoisting single-source
    /// [`crate::builtin_registry::BuiltinFastDispatchFn`] resolution and inner
    /// cursor classification outside the per-element loop (#4139).
    ///
    /// Shared by [`Self::for_each_native_step`] (`sum(map(...))`) and
    /// [`Self::collect_iterable`] (`list(map(...))`, `tuple(map(...))`, ...).
    ///
    /// Preserves 100% CPython 3.12.3 semantics:
    /// - Re-entrancy: every `RefCell` borrow (`state_rc`, inner cursor, backing
    ///   list) is released before invoking `fast` or `each`, so a re-entrant
    ///   `next(m)` or live list mutation observes the exact live cursor.
    /// - Exceptions: a non-`StopIteration` error leaves `MapIter.done == false`
    ///   with the inner cursor already advanced past the offending element; a
    ///   `StopIteration` raised by `fast` terminates cleanly without latching
    ///   `MapIter.done`, restoring any outer captured traceback frames.
    /// - Frame hooks (`sys.setprofile` / `sys.settrace` / `sys.monitoring`):
    ///   checked before entry and on each step; if armed before or mid-loop,
    ///   execution falls back seamlessly to `step_map_iter` so `c_call` /
    ///   `c_return` events fire identically to CPython.
    #[inline(never)]
    pub(crate) fn for_each_map_iter(
        &mut self,
        state_rc: &Rc<GeneratorCell>,
        mut each: impl FnMut(&mut Self, Value) -> Result<()>,
    ) -> Result<()> {
        enum HoistedMapInner {
            List {
                src_rc: Rc<GeneratorCell>,
                list: Value,
            },
            Tuple {
                src_rc: Rc<GeneratorCell>,
                tuple: Value,
            },
            Range {
                src_rc: Rc<GeneratorCell>,
            },
            NativeFrame {
                src_rc: Rc<GeneratorCell>,
            },
        }

        enum HoistedClassify {
            AlreadyDone,
            MarkDone,
            Hoisted(
                crate::builtin_registry::BuiltinFastDispatchFn,
                HoistedMapInner,
            ),
            Fallback,
        }

        let classified = if self.vm_hooks_flags
            & crate::interpreter::execution::VM_HOOK_FRAME_EVENTS
            == 0
        {
            let borrow = state_rc.borrow();
            let map_iter = borrow.downcast_ref::<MapIter>().ok_or_else(|| {
                PyError::runtime("for_each_map_iter on non-MapIter state".to_string())
            })?;
            if map_iter.done {
                HoistedClassify::AlreadyDone
            } else if let (Some(fast), [source]) = (map_iter.fast, map_iter.sources.as_slice()) {
                if let ValueKind::Generator(src_rc) = source.kind()
                    && let Ok(src_borrow) = src_rc.try_borrow()
                {
                    if let Some(frame) = src_borrow.downcast_ref::<NativeIterFrame>() {
                        if frame.is_unguarded_element_source() {
                            if frame.exhausted {
                                HoistedClassify::MarkDone
                            } else {
                                let inner = match &frame.source {
                                    NativeIterSource::Indexed(seq) if seq.is_list() => {
                                        HoistedMapInner::List {
                                            src_rc: Rc::clone(src_rc),
                                            list: seq.clone(),
                                        }
                                    }
                                    NativeIterSource::Indexed(seq) if seq.as_tuple().is_some() => {
                                        HoistedMapInner::Tuple {
                                            src_rc: Rc::clone(src_rc),
                                            tuple: seq.clone(),
                                        }
                                    }
                                    _ => HoistedMapInner::NativeFrame {
                                        src_rc: Rc::clone(src_rc),
                                    },
                                };
                                HoistedClassify::Hoisted(fast, inner)
                            }
                        } else {
                            HoistedClassify::Fallback
                        }
                    } else if src_borrow.is::<RangeIter>() {
                        HoistedClassify::Hoisted(
                            fast,
                            HoistedMapInner::Range {
                                src_rc: Rc::clone(src_rc),
                            },
                        )
                    } else {
                        HoistedClassify::Fallback
                    }
                } else {
                    HoistedClassify::Fallback
                }
            } else {
                HoistedClassify::Fallback
            }
        } else {
            HoistedClassify::Fallback
        };

        let hoisted = match classified {
            HoistedClassify::AlreadyDone => return Ok(()),
            HoistedClassify::MarkDone => {
                state_rc
                    .borrow_mut()
                    .downcast_mut::<MapIter>()
                    .unwrap()
                    .done = true;
                return Ok(());
            }
            HoistedClassify::Hoisted(fast, inner) => Some((fast, inner)),
            HoistedClassify::Fallback => None,
        };

        let saved = pyrust_core::take_captured_error_frames();

        if saved.is_none()
            && let Some((fast, inner)) = hoisted
        {
            loop {
                if self.vm_hooks_flags & crate::interpreter::execution::VM_HOOK_FRAME_EVENTS != 0 {
                    break;
                }
                let stepped: Option<Result<Value>> = match &inner {
                    HoistedMapInner::List { src_rc, list } => {
                        let item = {
                            let mut src_borrow = src_rc.borrow_mut();
                            let frame = src_borrow
                                .downcast_mut::<NativeIterFrame>()
                                .expect("classified native element cursor keeps its frame type");
                            if frame.exhausted {
                                None
                            } else {
                                let pos = frame.pos;
                                match list.as_list().and_then(|items| items.get(pos).cloned()) {
                                    Some(v) => {
                                        frame.pos = pos + 1;
                                        Some(v)
                                    }
                                    None => {
                                        frame.latch_exhausted();
                                        None
                                    }
                                }
                            }
                        };
                        item.map(|v| fast(self, std::slice::from_ref(&v)))
                    }
                    HoistedMapInner::Tuple { src_rc, tuple } => {
                        let slice = tuple
                            .as_tuple()
                            .expect("classified tuple source keeps its tuple backing");
                        let next_pos = {
                            let mut src_borrow = src_rc.borrow_mut();
                            let frame = src_borrow
                                .downcast_mut::<NativeIterFrame>()
                                .expect("classified native element cursor keeps its frame type");
                            if frame.exhausted {
                                None
                            } else {
                                let pos = frame.pos;
                                if pos < slice.len() {
                                    frame.pos = pos + 1;
                                    Some(pos)
                                } else {
                                    frame.latch_exhausted();
                                    None
                                }
                            }
                        };
                        next_pos.map(|pos| fast(self, std::slice::from_ref(&slice[pos])))
                    }
                    HoistedMapInner::Range { src_rc } => {
                        advance_range_cell(src_rc).map(|v| fast(self, std::slice::from_ref(&v)))
                    }
                    HoistedMapInner::NativeFrame { src_rc } => advance_native_element_frame(src_rc)
                        .map(|v| fast(self, std::slice::from_ref(&v))),
                };
                let Some(mapped) = stepped else {
                    state_rc
                        .borrow_mut()
                        .downcast_mut::<MapIter>()
                        .unwrap()
                        .done = true;
                    return Ok(());
                };
                let value = match mapped {
                    Ok(v) => v,
                    Err(error) if is_stop_iteration_error(&error) => {
                        pyrust_core::restore_captured_error_frames(None);
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                each(self, value)?;
            }
        }

        // Generic fallback: multi-source map, non-fast callable, guarded or
        // generator source, outer captured error frames, or frame hooks armed
        // before or mid-loop.
        if saved.is_some() {
            pyrust_core::restore_captured_error_frames(saved);
        }
        loop {
            let step_saved = pyrust_core::take_captured_error_frames();
            let item = match self.step_map_iter(state_rc) {
                Ok(Some(item)) => {
                    if step_saved.is_some() {
                        pyrust_core::restore_captured_error_frames(step_saved);
                    }
                    item
                }
                Ok(None) => {
                    pyrust_core::restore_captured_error_frames(step_saved);
                    return Ok(());
                }
                Err(error) if is_stop_iteration_error(&error) => {
                    pyrust_core::restore_captured_error_frames(step_saved);
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            each(self, item)?;
        }
    }

    pub(crate) fn call_next(&mut self, val: &Value, default: Option<Value>) -> Result<Value> {
        match default {
            // Single-argument `next(it)` propagates `StopIteration` verbatim
            // (preserving its captured traceback frames).
            None => self.advance_iterator(val),
            // Two-argument `next(it, default)` swallows `StopIteration` as
            // normal exhaustion and drops its unwind frames (#3719).
            Some(fallback) => match self.try_call_next(val)? {
                Some(value) => Ok(value),
                None => Ok(fallback),
            },
        }
    }

    /// Advance `val` by exactly one element.  Exhaustion is reported as a
    /// `StopIteration` error, which [`Self::call_next`] turns into the
    /// caller's `default` when there is one.
    fn advance_iterator(&mut self, val: &Value) -> Result<Value> {
        use std::any::TypeId;
        if let ValueKind::Generator(state_rc) = val.kind() {
            let state_rc = Rc::clone(state_rc);

            // Fast path: NativeIterFrame (no VM required) — probed exactly
            // as before so this arm pays no extra cost.
            //
            // `try_borrow_mut`: the cell is mutably checked out while the
            // generator's own body executes (a native `resume_generator` up the
            // stack), so a re-entrant `next(g)` from inside `g` must raise
            // CPython's `ValueError: generator already executing` rather than
            // panicking on the re-borrow (issue #2285).
            let mut borrow = state_rc
                .try_borrow_mut()
                .map_err(|_| pyrust_core::value_err!("generator already executing"))?;
            if let Some(native) = borrow.downcast_mut::<NativeIterFrame>() {
                return Self::step_or_stop(native.advance()?);
            }

            // Single-probe dispatch on the concrete iterator-state type for
            // everything else (issue #2315).  The previous probe cascade
            // re-borrowed the RefCell and ran a failed `downcast` per
            // variant, so a real generator — the most common kind in hot
            // consumer loops — paid 8 failed probes per element, which
            // dominated `sum(genexpr)`-style consumers.  `TypeId` equality
            // is exactly the check `downcast` performs internally, so the
            // per-arm downcasts below cannot fail.  The borrow is reused by
            // the GeneratorFrame arm and dropped before the `step_*` arms,
            // which re-borrow internally.
            let tid = {
                let any_ref: &dyn std::any::Any = &**borrow;
                any_ref.type_id()
            };

            // A `GenDriving` placeholder means the frame is checked out by
            // the gen-drive trampoline (#2253) up the stack — the generator
            // is executing, so a re-entrant `next(g)` raises CPython's
            // already-executing error (issue #2285).
            if tid == TypeId::of::<GenDriving>() {
                return Err(pyrust_core::value_err!("generator already executing"));
            }

            // GeneratorFrame path (hottest: every generator / genexpr).
            if tid == TypeId::of::<GeneratorFrame>() {
                let frame = borrow
                    .downcast_mut::<GeneratorFrame>()
                    .ok_or_else(|| PyError::runtime("invalid generator state".to_string()))?;
                // Async generators (#2280) are not synchronous iterators: `next(g)`
                // raises TypeError, matching CPython.  They are consumed via
                // `async for` / `__anext__`.
                if frame.is_async_generator() {
                    return Err(pyrust_core::type_err!(
                        "'async_generator' object is not an iterator"
                    ));
                }
                // Coroutines (#2314) are awaitable, not iterable: `next(coro)` raises
                // TypeError instead of driving the coroutine.  They are consumed via
                // `await` / `.send()`.
                if frame.is_coroutine && !frame.code.is_generator {
                    return Err(pyrust_core::type_err!(
                        "'coroutine' object is not an iterator"
                    ));
                }
                if frame.done {
                    drop(borrow);
                    // Exhausted generator: a bare `StopIteration` with no args,
                    // reported in the same cheap `Named` shape as every other
                    // cursor's exhaustion.  Materialising an instance here is
                    // unobservable — `.value` and `.args` are None/`()` either
                    // way — but it is not free: `call_next` discards it unread
                    // whenever a `default` was supplied, which made re-polling
                    // a finished generator 1.77x slower than materialising
                    // lazily.
                    return Self::step_or_stop(None);
                }
                // A `StopIteration` from the body is returned verbatim so
                // that `.value` survives for a bare `next(g)` (PEP 380 /
                // issue #600); `call_next` discards it in favour of the
                // caller's default when there is one.
                return self.resume_generator(frame);
            }

            // The step_* helpers below re-borrow the state internally.
            drop(borrow);

            // Async-generator `__anext__`/`asend` awaitables implement the
            // iterator protocol used by `next(aw)` and `aw.__next__()`. Drive
            // the same one-step state machine as `.send(None)`.
            if tid == TypeId::of::<AsyncGenASend>() {
                return self.step_async_gen_asend(&state_rc, Value::none(), true);
            }

            // Two-argument `anext(aiter, default)` awaitable (#2983): implements
            // `__iter__`/`__next__` by delegating to `send(None)`.
            if tid == TypeId::of::<AnextAwaitable>() {
                return self.step_anext_awaitable_send(&state_rc, Value::none());
            }

            // GetItemIter path: drive one `__getitem__(i)` call lazily.
            // Borrow released by step_getitem_iter before invoking the
            // method (it would otherwise re-entrantly re-borrow).
            if tid == TypeId::of::<GetItemIter>() {
                return Self::step_or_stop(self.step_getitem_iter(&state_rc)?);
            }

            // CallableIter path: invoke callable(), stop when result == sentinel.
            if tid == TypeId::of::<CallableIter>() {
                return Self::step_or_stop(self.step_callable_iter(&state_rc)?);
            }

            // MapIter path: apply func to one row of columns per step.
            if tid == TypeId::of::<MapIter>() {
                return Self::step_or_stop(self.step_map_iter(&state_rc)?);
            }

            // FilterIter path: scan forward for next passing element.
            if tid == TypeId::of::<FilterIter>() {
                return Self::step_or_stop(self.step_filter_iter(&state_rc)?);
            }

            // Standard-library iterators expose one typed advancement
            // interface; their concrete cursor and API policy remain with the
            // provider.
            if tid == TypeId::of::<ProviderIterator>() {
                return Self::step_or_stop(self.step_provider_iterator(&state_rc)?);
            }

            // RangeIter path: lazy common i64 range iteration.
            if tid == TypeId::of::<RangeIter>() {
                return Self::step_or_stop(self.step_range_iter(&state_rc)?);
            }

            // BigRangeIter path: lazy arbitrary-precision range iteration (#2118).
            if tid == TypeId::of::<BigRangeIter>() {
                return Self::step_or_stop(self.step_bigrange_iter(&state_rc)?);
            }

            // EnumerateIter path: (counter, element) pair per step.
            if tid == TypeId::of::<EnumerateIter>() {
                return Self::step_or_stop(self.step_enumerate_iter(&state_rc)?);
            }

            // ZipIter path: one row tuple per step.
            if tid == TypeId::of::<ZipIter>() {
                return Self::step_or_stop(self.step_zip_iter(&state_rc)?);
            }

            Err(PyError::runtime("invalid generator state".to_string()))
        } else if let ValueKind::PyInstance(inst) = val.kind() {
            let inst_rc = Rc::clone(inst);
            let class = Rc::clone(&inst_rc.borrow().class);
            if let Some(method_val) = lookup_class_attr(&class, "__next__") {
                // Covers both user classes (`raise StopIteration` →
                // `PyError::Raised`) and built-in-module iterator classes
                // such as `itertools.combinations`, whose `__next__` reports
                // exhaustion as `PyError::Named("StopIteration", …)`.
                invoke_class_method(self, method_val, Value::py_instance(inst_rc), &[])
            } else {
                Err(pyrust_core::type_err!(
                    "'{}' object is not an iterator",
                    class.borrow().name
                ))
            }
        } else if let ValueKind::BuiltinObject { ops, state } = val.kind()
            && ops.is_iterator()
        {
            if pyrust_builtins::coroutine_wrapper::is_coroutine_wrapper_ops(ops)
                && let Some(coro) = pyrust_builtins::coroutine_wrapper::inner_coroutine(val)
            {
                return self.call_generator_method(coro, "send", vec![Value::none()]);
            }
            Self::step_or_stop(ops.iter_next(state)?)
        } else {
            Err(pyrust_core::type_err!(
                "'{}' object is not an iterator",
                value_type_name_str(val)
            ))
        }
    }
}
