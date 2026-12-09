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

/// Validate an [`IterNextCacheEntry`] against a live `class` and its current
/// `mutation_version` without bumping `Rc` refcounts (`Weak::strong_count() > 0`
/// guarantees the cached `RcBox` is still alive, preventing address-reuse ABA).
#[inline(always)]
fn iter_next_cache_entry_matches(
    entry: &IterNextCacheEntry,
    class: &Rc<RefCell<pyrust_core::PyClass>>,
    class_version: u64,
) -> bool {
    entry.class.strong_count() > 0
        && std::ptr::eq(entry.class.as_ptr(), Rc::as_ptr(class))
        && pyrust_core::class_cache_stamp_matches(class_version, entry.class_version, entry.epoch)
}

/// Resolve an unbound `__next__` class attribute into a direct native dispatch
/// pointer when `invoke_class_method` (`helpers/call_protocol.rs:332,388-579`)
/// is provably identical to calling the registry entry directly with `[self]`:
///
/// - `call_protocol.rs:341-387`: skipped (`BuiltinFunction`, not a wrapper or
///   `UserFunction`).
/// - `call_protocol.rs:135-152`: `lookup_registration` succeeds and
///   `canonical_builtin_descriptor_owner_tag` is `None`, so no canonical
///   primitive receiver validation (`153-185`) runs.
/// - `call_protocol.rs:405-425`: `MethodDescriptor` skips the `ModuleFunction`
///   unbound call arm (`419-424`, which drops `self` and emits profile hooks).
/// - `call_protocol.rs:432-488`: neither canonical nor legacy protocol dunder.
/// - `call_protocol.rs:493-525`: not an interpreter-routed builtin method.
/// - `call_protocol.rs:545-579`: dispatches `registration.dispatch(interp, &[self])`
///   directly (or `registration.fast(interp, &[self])` when 1-arg positional
///   vectorcall is generated with identical semantics).
#[inline]
fn resolve_direct_native_next(method: &Value) -> Option<DirectNativeNext> {
    let registration = crate::interpreter::DirectNativeMethod::resolve_next_registration(method)?;
    if let Some(fast) = registration.fast
        && registration.min_arity <= 1
        && 1 <= registration.max_arity
    {
        Some(DirectNativeNext::Fast(fast))
    } else {
        Some(DirectNativeNext::Expanded(registration.dispatch))
    }
}

/// Populate `cached_next` on a cache miss (first step, or after a class/MRO
/// mutation bumped `mutation_version` / global `class_epoch`).
#[inline]
fn refill_loop_next_cache(
    class: &Rc<RefCell<pyrust_core::PyClass>>,
    class_version: u64,
    cached_next: &mut Option<Box<IterNextCacheEntry>>,
) -> (Option<Value>, Option<DirectNativeNext>) {
    let method = lookup_class_attr(class, "__next__");
    let native_next = method.as_ref().and_then(resolve_direct_native_next);
    *cached_next = pyrust_core::class_cache_stamp(class_version).map(|(class_version, epoch)| {
        Box::new(IterNextCacheEntry {
            class: Rc::downgrade(class),
            class_version,
            epoch,
            method: method.clone(),
            native_next,
        })
    });
    (method, native_next)
}

/// Resolved target produced by a fast cache hit in `advance_loop_iterator_slow`
/// before releasing the `PyInstance` borrow.
enum CachedLoopNextHit {
    Native(DirectNativeNext),
    Slow(Option<Value>),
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
    let inst = instance.borrow();
    let class = &inst.class;
    let class_version = class.borrow().mutation_version.get();
    if let Some(entry) = cached_next.as_deref()
        && iter_next_cache_entry_matches(entry, class, class_version)
    {
        return match entry.method.as_ref().map(Value::kind) {
            Some(ValueKind::UserFunction(f))
                if f.kind == pyrust_core::UserFunctionKind::Regular =>
            {
                Some(Rc::clone(f))
            }
            _ => None,
        };
    }
    let class = Rc::clone(class);
    drop(inst);
    let (method, _) = refill_loop_next_cache(&class, class_version, cached_next);
    match method.as_ref().map(Value::kind) {
        Some(ValueKind::UserFunction(f)) if f.kind == pyrust_core::UserFunctionKind::Regular => {
            Some(Rc::clone(f))
        }
        _ => None,
    }
}

impl Interpreter {
    #[inline(always)]
    fn dispatch_direct_native_next(
        &mut self,
        native: DirectNativeNext,
        iterator: &Value,
    ) -> LoopIteratorAdvance {
        match native {
            DirectNativeNext::Fast(fast) => {
                loop_advance_result(fast(self, std::slice::from_ref(iterator)))
            }
            DirectNativeNext::Expanded(dispatch) => {
                let arg = [ExpandedCallArg {
                    name: None,
                    value: iterator.clone(),
                }];
                loop_advance_result(dispatch(self, &arg))
            }
        }
    }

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
                let frame_hooks_clear =
                    self.vm_hooks_flags & crate::interpreter::execution::VM_HOOK_FRAME_EVENTS == 0;
                // Short borrow of `instance`: validate the cache entry and copy
                // out the `DirectNativeNext` handle (or clone the method on the
                // non-native/hooked fallback) before releasing the borrow, since
                // native `__next__` implementations mutably borrow `instance`.
                let hit = {
                    let inst = instance.borrow();
                    let class = &inst.class;
                    let class_version = class.borrow().mutation_version.get();
                    if let Some(entry) = cached_next.as_deref()
                        && iter_next_cache_entry_matches(entry, class, class_version)
                    {
                        if frame_hooks_clear && let Some(native) = entry.native_next {
                            Some(CachedLoopNextHit::Native(native))
                        } else {
                            Some(CachedLoopNextHit::Slow(entry.method.clone()))
                        }
                    } else {
                        None
                    }
                };
                match hit {
                    Some(CachedLoopNextHit::Native(native)) => {
                        return self.dispatch_direct_native_next(native, iterator);
                    }
                    Some(CachedLoopNextHit::Slow(Some(method))) => {
                        return loop_advance_result(invoke_class_method(
                            self,
                            method,
                            iterator.clone(),
                            &[],
                        ));
                    }
                    Some(CachedLoopNextHit::Slow(None)) => {
                        return LoopIteratorAdvance::NotIterator;
                    }
                    None => {}
                }
                let class = Rc::clone(&instance.borrow().class);
                let class_version = class.borrow().mutation_version.get();
                let (method, native_next) =
                    refill_loop_next_cache(&class, class_version, cached_next);
                if frame_hooks_clear && let Some(native) = native_next {
                    return self.dispatch_direct_native_next(native, iterator);
                }
                match method {
                    Some(method) => loop_advance_result(invoke_class_method(
                        self,
                        method,
                        iterator.clone(),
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

#[cfg(test)]
mod native_next_cache_tests {
    use super::{
        DirectNativeNext, Interpreter, IterNextCacheEntry, LoopIteratorAdvance, Value,
        is_stop_iteration_error, loop_iterator_plain_next,
    };

    fn global(interp: &Interpreter, name: &str) -> Value {
        interp
            .lookup_name(name)
            .unwrap()
            .unwrap_or_else(|| panic!("global {name} must be bound"))
    }

    #[test]
    fn native_iterators_populate_direct_next_and_non_descriptors_do_not() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
import array, csv, io, itertools

arr_it = iter(array.array('i', [10, 20]))
sio_it = io.StringIO("a\nb\n")
csv_it = csv.reader(["x,y", "1,2"])
cnt_it = itertools.count(5)

class SubIOOverride(io.StringIO):
    def __next__(self):
        return "py:" + super().__next__()

class SubIOInherit(io.StringIO):
    pass

class ModFuncNext:
    def __iter__(self):
        return self
    __next__ = len

class PrimMethodNext:
    def __iter__(self):
        return self
    __next__ = str.upper

class PrimDunderNext:
    def __iter__(self):
        return self
    __next__ = list.__len__

class StaticNext:
    def __iter__(self):
        return self
    @staticmethod
    def __next__():
        raise StopIteration

sub_override = SubIOOverride("hello\n")
sub_inherit = SubIOInherit("line1\nline2\n")
mod_func = ModFuncNext()
prim_method = PrimMethodNext()
prim_dunder = PrimDunderNext()
static_next = StaticNext()
"#,
                None,
                None,
            )
            .unwrap();

        // Native iterators populate `native_next`: `csv.reader.__next__` is a
        // typed 1-arg descriptor (`Fast`), while legacy-dialect native `__next__`
        // entries populate `Expanded`.
        let mut csv_cache: Option<Box<IterNextCacheEntry>> = None;
        let csv_it = global(&interp, "csv_it");
        assert!(loop_iterator_plain_next(&csv_it, &mut csv_cache).is_none());
        assert!(matches!(
            csv_cache.as_deref().and_then(|e| e.native_next),
            Some(DirectNativeNext::Fast(_))
        ));

        for name in ["arr_it", "sio_it", "cnt_it", "sub_inherit"] {
            let mut cache: Option<Box<IterNextCacheEntry>> = None;
            let it = global(&interp, name);
            assert!(loop_iterator_plain_next(&it, &mut cache).is_none());
            assert!(
                matches!(
                    cache.as_deref().and_then(|e| e.native_next),
                    Some(DirectNativeNext::Expanded(_))
                ),
                "{name} should cache DirectNativeNext::Expanded"
            );
        }

        // Python overrides, ModuleFunctions, canonical primitive descriptors,
        // and staticmethod wrappers must NEVER populate `native_next`.
        for name in [
            "sub_override",
            "mod_func",
            "prim_method",
            "prim_dunder",
            "static_next",
        ] {
            let mut cache: Option<Box<IterNextCacheEntry>> = None;
            let it = global(&interp, name);
            let _ = loop_iterator_plain_next(&it, &mut cache);
            assert!(
                cache.as_deref().and_then(|e| e.native_next).is_none(),
                "{name} must NOT cache DirectNativeNext"
            );
        }
    }

    #[test]
    fn subclass_mutation_invalidates_cached_native_next_and_hooks_fall_back() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
import io

class SubIO(io.StringIO):
    pass

s = SubIO("one\ntwo\nthree\nfour\n")
"#,
                None,
                None,
            )
            .unwrap();

        let s = global(&interp, "s");
        let mut cache: Option<Box<IterNextCacheEntry>> = None;

        // Step 1: fills cache with inherited native `StringIO.__next__`.
        let first = interp.advance_loop_iterator(&s, &mut cache);
        assert!(matches!(first, LoopIteratorAdvance::Item(ref v) if v.as_str() == Some("one\n")));
        assert!(cache.as_deref().and_then(|e| e.native_next).is_some());

        // Step 2: with `VM_HOOK_PROFILE` armed, must fall back to slow path
        // and still advance identically.
        let saved_flags = interp.vm_hooks_flags;
        interp.vm_hooks_flags |= crate::interpreter::execution::VM_HOOK_PROFILE;
        let second = interp.advance_loop_iterator(&s, &mut cache);
        interp.vm_hooks_flags = saved_flags;
        assert!(matches!(second, LoopIteratorAdvance::Item(ref v) if v.as_str() == Some("two\n")));

        // Patch `SubIO.__next__` to a Python function: cache must invalidate
        // and drop `native_next` on the very next step.
        interp
            .exec_source(
                "SubIO.__next__ = lambda self: 'patched:' + io.StringIO.__next__(self)\n",
                None,
                None,
            )
            .unwrap();
        let third = interp.advance_loop_iterator(&s, &mut cache);
        assert!(
            matches!(third, LoopIteratorAdvance::Item(ref v) if v.as_str() == Some("patched:three\n"))
        );
        assert!(cache.as_deref().and_then(|e| e.native_next).is_none());

        // Delete the override: cache must refresh back to native `__next__`.
        interp
            .exec_source("del SubIO.__next__\n", None, None)
            .unwrap();
        let fourth = interp.advance_loop_iterator(&s, &mut cache);
        assert!(matches!(fourth, LoopIteratorAdvance::Item(ref v) if v.as_str() == Some("four\n")));
        assert!(cache.as_deref().and_then(|e| e.native_next).is_some());

        // Exhaustion reports StopIteration cleanly.
        let end = interp.advance_loop_iterator(&s, &mut cache);
        assert!(matches!(end, LoopIteratorAdvance::Error(ref e) if is_stop_iteration_error(e)));
    }

    #[test]
    fn patching_native_class_next_mid_loop_preserves_pyrust_behavior() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
import io

orig_next = io.StringIO.__next__
s = io.StringIO("a\nb\nc\nd\n")
out = []
try:
    for idx, line in enumerate(s):
        out.append(line.strip())
        if idx == 0:
            io.StringIO.__next__ = lambda self: "native-patched:" + orig_next(self)
        elif idx == 2:
            io.StringIO.__next__ = orig_next
finally:
    io.StringIO.__next__ = orig_next
assert out == ["a", "native-patched:b", "native-patched:c", "d"], out
"#,
                None,
                None,
            )
            .unwrap();
    }
}
