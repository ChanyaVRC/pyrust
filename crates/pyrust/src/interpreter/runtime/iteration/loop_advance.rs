/// Compact outcome of advancing a `UserDefined` loop iterator (`16 B`, fits in
/// registers without stack `sret`, mirroring `LoopFastOutcome`, #2906).
pub(crate) enum LoopIteratorAdvance {
    Item(Value),
    Error(PyError),
    DriveGenerator(Rc<GeneratorCell>),
    NotIterator,
}

#[inline]
fn loop_advance_result(result: Result<Value>) -> LoopIteratorAdvance {
    match result {
        Ok(value) => LoopIteratorAdvance::Item(value),
        Err(error) => LoopIteratorAdvance::Error(error),
    }
}

/// Resolve `class.__next__` for a `for` loop's user-class iterator through
/// the loop slot's one-entry cache, refilling it on a miss (first step, or a
/// class mutated since: `It.__next__ = ...` bumps its version).
#[inline]
fn resolve_loop_next_method(
    class: &Rc<RefCell<pyrust_core::PyClass>>,
    cached_next: &mut Option<Box<IterNextCacheEntry>>,
) -> Option<Value> {
    let class_version = class.borrow().mutation_version.get();
    if let Some(entry) = cached_next.as_deref()
        && entry
            .class
            .upgrade()
            .is_some_and(|cached| Rc::ptr_eq(&cached, class))
        && pyrust_core::class_cache_stamp_matches(class_version, entry.class_version, entry.epoch)
    {
        return entry.method.clone();
    }
    let method = lookup_class_attr(class, "__next__");
    *cached_next = pyrust_core::class_cache_stamp(class_version).map(|(class_version, epoch)| {
        Box::new(IterNextCacheEntry {
            class: Rc::downgrade(class),
            class_version,
            epoch,
            method: method.clone(),
        })
    });
    method
}

/// The plain Python function a `for` loop over the user-class instance
/// `iterator` would call as `__next__(iterator)`, or `None` when the iterator
/// is not a Python-class instance or its `__next__` is anything else (a
/// classmethod / staticmethod, a builtin, any other callable, or missing).
///
/// Lets `Insn::ForIter` run that `__next__` as a trampolined frame (#3682)
/// instead of a nested native VM entry; every `None` keeps the generic
/// [`Interpreter::advance_loop_iterator`] dispatch, which consults the same
/// cache.
pub(crate) fn loop_iterator_plain_next(
    iterator: &Value,
    cached_next: &mut Option<Box<IterNextCacheEntry>>,
) -> Option<Rc<pyrust_core::UserFunction>> {
    let ValueKind::PyInstance(instance) = iterator.kind() else {
        return None;
    };
    let class = Rc::clone(&instance.borrow().class);
    let method = resolve_loop_next_method(&class, cached_next)?;
    match method.kind() {
        ValueKind::UserFunction(f) if f.kind == pyrust_core::UserFunctionKind::Regular => {
            Some(Rc::clone(f))
        }
        _ => None,
    }
}

impl Interpreter {
    /// Advance an iterator stored in `IterState::UserDefined`.
    ///
    /// The VM owns the loop slot and generator-frame switch. This method owns
    /// representation classification, native adapter selection, and cached
    /// `__next__` protocol dispatch.
    ///
    /// Inlined so `for x in gen():` classifies a drivable generator without a
    /// function call or `sret` round trip; non-trampolined paths stay out of
    /// line (#2906).
    #[inline]
    pub(crate) fn advance_loop_iterator(
        &mut self,
        iterator: &Value,
        cached_next: &mut Option<Box<IterNextCacheEntry>>,
    ) -> LoopIteratorAdvance {
        match iterator.kind() {
            ValueKind::Generator(state) => {
                if let Some(decision) = classify_generator_loop_state(state) {
                    return decision;
                }
                loop_advance_result(self.advance_generator_backed_iterator(state))
            }
            _ => self.advance_loop_iterator_slow(iterator, cached_next),
        }
    }

    #[inline(never)]
    fn advance_loop_iterator_slow(
        &mut self,
        iterator: &Value,
        cached_next: &mut Option<Box<IterNextCacheEntry>>,
    ) -> LoopIteratorAdvance {
        match iterator.kind() {
            ValueKind::PyInstance(instance) => {
                let instance = Rc::clone(instance);
                let class = Rc::clone(&instance.borrow().class);
                match resolve_loop_next_method(&class, cached_next) {
                    Some(method) => loop_advance_result(invoke_class_method(
                        self,
                        method,
                        Value::py_instance(instance),
                        &[],
                    )),
                    None => LoopIteratorAdvance::NotIterator,
                }
            }
            ValueKind::BuiltinObject { ops, state } if ops.is_iterator() => {
                loop_advance_result(ops.iter_next(state).and_then(require_iterator_item))
            }
            _ => LoopIteratorAdvance::NotIterator,
        }
    }

    #[inline(never)]
    pub(crate) fn advance_generator_backed_iterator(
        &mut self,
        state: &Rc<GeneratorCell>,
    ) -> Result<Value> {
        use std::any::TypeId;
        // Single borrow + TypeId dispatch (#3675). Real generator frames use a
        // non-iterator `GeneratorKind` tag, so built-in iterators skip the
        // `GeneratorFrame` probe and real generators skip every built-in
        // iterator probe.
        let tid = {
            let mut borrowed = state
                .try_borrow_mut()
                .map_err(|_| pyrust_core::value_err!("generator already executing"))?;
            if state.kind() != pyrust_core::GeneratorKind::Iterator {
                if let Some(frame) = borrowed.downcast_mut::<GeneratorFrame>() {
                    if frame.done {
                        return Err(stop_iteration());
                    }
                    return self.resume_generator(frame);
                }
                if borrowed.is::<GenDriving>() {
                    return Err(pyrust_core::value_err!("generator already executing"));
                }
            } else {
                if let Some(native) = borrowed.downcast_mut::<NativeIterFrame>() {
                    return native.advance().and_then(require_iterator_item);
                }
                if let Some(map_iter) = borrowed.downcast_mut::<MapIter>() {
                    if map_iter.done {
                        return Err(stop_iteration());
                    }
                    if let [source] = map_iter.sources.as_slice() {
                        match advance_plain_source(source) {
                            PlainStep::Item(item) => {
                                let direct = self.map_direct_fast(map_iter.fast);
                                let func = if direct.is_some() {
                                    Value::none()
                                } else {
                                    map_iter.func.clone()
                                };
                                drop(borrowed);
                                return self.call_map_func_one(direct, func, item);
                            }
                            PlainStep::Stop => {
                                map_iter.done = true;
                                return Err(stop_iteration());
                            }
                            PlainStep::NotPlain => {}
                        }
                    }
                    drop(borrowed);
                    return self.step_map_iter(state).and_then(require_iterator_item);
                }
                if let Some(range) = borrowed.downcast_mut::<RangeIter>() {
                    return require_iterator_item(range.advance());
                }
            }
            let any_ref: &dyn std::any::Any = &**borrowed;
            any_ref.type_id()
        };
        if tid == TypeId::of::<FilterIter>() {
            return self.step_filter_iter(state).and_then(require_iterator_item);
        }
        if tid == TypeId::of::<EnumerateIter>() {
            return self
                .step_enumerate_iter(state)
                .and_then(require_iterator_item);
        }
        if tid == TypeId::of::<ZipIter>() {
            return self.step_zip_iter(state).and_then(require_iterator_item);
        }
        if tid == TypeId::of::<ProviderIterator>() {
            return self
                .step_provider_iterator(state)
                .and_then(require_iterator_item);
        }
        if tid == TypeId::of::<GetItemIter>() {
            return self
                .step_getitem_iter(state)
                .and_then(require_iterator_item);
        }
        if tid == TypeId::of::<CallableIter>() {
            return self
                .step_callable_iter(state)
                .and_then(require_iterator_item);
        }
        if tid == TypeId::of::<BigRangeIter>() {
            return self
                .step_bigrange_iter(state)
                .and_then(require_iterator_item);
        }
        if tid == TypeId::of::<AsyncGenASend>() {
            return self.step_async_gen_asend(state, Value::none(), true);
        }
        if tid == TypeId::of::<AnextAwaitable>() {
            return self.step_anext_awaitable_send(state, Value::none());
        }
        Err(PyError::runtime("invalid generator state".to_string()))
    }
}

#[inline]
fn classify_generator_loop_state(state: &Rc<GeneratorCell>) -> Option<LoopIteratorAdvance> {
    if state.kind() == pyrust_core::GeneratorKind::Iterator {
        return None;
    }
    match state.try_borrow() {
        Ok(borrowed) => {
            if let Some(frame) = borrowed.downcast_ref::<GeneratorFrame>() {
                let drivable = !frame.done
                    && !frame.code.has_exc_handlers
                    && !frame.has_exc_state()
                    && !matches!(
                        frame.code.insns.get(frame.pc),
                        Some(crate::bytecode::Insn::YieldFrom { .. })
                    );
                if drivable {
                    return Some(LoopIteratorAdvance::DriveGenerator(Rc::clone(state)));
                }
            } else if borrowed.is::<GenDriving>() {
                return Some(generator_already_executing());
            }
            None
        }
        Err(_) => Some(generator_already_executing()),
    }
}

/// How a canonical `next(g)` / `next(g, default)` / `g.send(v)` call (#3638)
/// can advance its receiver.
pub(crate) enum GeneratorCallDrive {
    /// A suspended or fresh plain generator the VM can resume on its generator
    /// trampoline.
    Drive(Rc<GeneratorCell>),
    /// A plain generator that already finished: the call's result is its
    /// default, or a bare `StopIteration`.
    Exhausted,
    /// Anything else; the generic call path owns its result or error.
    Other,
}

/// Is `value` a plain generator object (a `def` body containing `yield`)?
///
/// The VM's cheap gate for the `next(g)` / `g.send(v)` generator paths
/// (#3638): a tag check that reads no state cell (and, unlike
/// [`Value::kind`], borrows no list), so every other call argument and every
/// other iterator keeps its generic call path at no extra cost.
#[inline(always)]
pub(crate) fn is_plain_generator_value(value: &Value) -> bool {
    !value.is_unset()
        && matches!(
            value.as_opaque(),
            Some(pyrust_core::Opaque::Generator(state))
                if state.kind() == pyrust_core::GeneratorKind::Generator
        )
}

/// Classify the receiver of a canonical `next(g)` / `next(g, default)` /
/// `g.send(v)` call (#3638).
///
/// A plain generator is driven under the same conditions as a `for` loop's
/// drive ([`classify_generator_loop_state`]). `sent` is the value `send()`
/// delivers (`None` for `next`): a just-started generator only accepts
/// `None`. A running, coroutine or async generator, a generator the
/// trampoline cannot carry, or any other iterator is
/// [`GeneratorCallDrive::Other`].
#[inline]
pub(crate) fn classify_generator_call_drive(
    value: &Value,
    sent: Option<&Value>,
) -> GeneratorCallDrive {
    let Some(ValueKind::Generator(state)) = value.as_some().map(Value::kind) else {
        return GeneratorCallDrive::Other;
    };
    if state.kind() != pyrust_core::GeneratorKind::Generator {
        return GeneratorCallDrive::Other;
    }
    let Ok(borrowed) = state.try_borrow() else {
        return GeneratorCallDrive::Other;
    };
    let Some(frame) = borrowed.downcast_ref::<GeneratorFrame>() else {
        return GeneratorCallDrive::Other;
    };
    if frame.is_coroutine {
        return GeneratorCallDrive::Other;
    }
    if frame.done {
        return GeneratorCallDrive::Exhausted;
    }
    let drivable = !frame.code.has_exc_handlers
        && (frame.pc != 0 || sent.is_none_or(Value::is_none))
        && !frame.has_exc_state()
        && !matches!(
            frame.code.insns.get(frame.pc),
            Some(crate::bytecode::Insn::YieldFrom { .. })
        );
    if drivable {
        GeneratorCallDrive::Drive(Rc::clone(state))
    } else {
        GeneratorCallDrive::Other
    }
}

fn require_iterator_item(item: Option<Value>) -> Result<Value> {
    item.ok_or_else(stop_iteration)
}

fn stop_iteration() -> PyError {
    pyrust_core::py_err!("StopIteration", String::new())
}

fn generator_already_executing() -> LoopIteratorAdvance {
    LoopIteratorAdvance::Error(pyrust_core::py_err!(
        "ValueError",
        "generator already executing".to_string()
    ))
}
