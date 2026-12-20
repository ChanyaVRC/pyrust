/// Per-frame iterator slots. The execution loop stores these slots, while the
/// iteration domain owns the state variants placed in them. Inline-one keeps
/// suspended generator frames compact; nested loops spill additional slots to
/// the heap.
pub(crate) type ItersBuf = smallvec::SmallVec<[Option<IterState>; 1]>;

/// Per-slot cache of guarded `__next__` resolutions used by the loop opcode.
///
/// Entries are boxed so the common empty/non-user-iterator slot is a single
/// null-niche pointer (`8 B` instead of `40 B`), keeping `IterCacheBuf` compact
/// across generator drive-cycle frame swaps (#2906).
pub(crate) type IterCacheBuf = smallvec::SmallVec<[Option<Box<IterNextCacheEntry>>; 4]>;

/// Pre-resolved direct dispatch target for a native-class `__next__`
/// `MethodDescriptor` cached inside [`IterNextCacheEntry`] (#4016).
///
/// Only populated when `invoke_class_method` (`helpers/call_protocol.rs:388-579`)
/// is provably equivalent to invoking the registry entry directly with the sole
/// `PyInstance` receiver and no extra arguments.
#[derive(Clone, Copy)]
pub(crate) enum DirectNativeNext {
    /// Typed 1-argument positional vectorcall (`BuiltinReg::fast` with
    /// `min_arity <= 1 <= max_arity`): avoids cloning the receiver `Value` and
    /// staging an `ExpandedCallArg`.
    Fast(crate::builtin_registry::BuiltinFastDispatchFn),
    /// General registry dispatch (`BuiltinReg::dispatch`): invoked with a
    /// stack-allocated 1-element `[ExpandedCallArg { name: None, value }]`.
    Expanded(crate::builtin_registry::BuiltinDispatchFn),
}

/// A `ForIter` cache entry for a user iterator's unbound `__next__` method.
///
/// The method is reusable only while the iterator keeps the same class and no
/// class in its MRO has mutated.  Keeping the class allocation weak avoids
/// retaining an otherwise-dead iterator type through a suspended frame.
#[derive(Clone)]
pub(crate) struct IterNextCacheEntry {
    pub(crate) class: std::rc::Weak<std::cell::RefCell<pyrust_core::PyClass>>,
    pub(crate) class_version: u64,
    pub(crate) epoch: u64,
    pub(crate) method: Option<Value>,
    pub(crate) native_next: Option<DirectNativeNext>,
}

/// Boxed payload for [`IterState::BigRange`] so the uncommon arbitrary-
/// precision variant does not inflate every VM frame.
#[derive(Clone)]
pub(crate) struct BigRangeState {
    pub(crate) cur: PyBigInt,
    pub(crate) stop: PyBigInt,
    pub(crate) step: PyBigInt,
}

/// Boxed payload for [`IterState::MaterializedGuarded`] so guarded snapshot
/// metadata does not inflate `IterState` / `ItersBuf` (#2906).
#[derive(Clone)]
pub(crate) struct MaterializedGuardedState {
    pub(crate) items: Vec<Value>,
    pub(crate) pos: usize,
    pub(crate) container: Value,
    pub(crate) recorded_len: usize,
    pub(crate) msg: &'static str,
    /// Provider-tagged ordered mappings may test exhaustion first.
    pub(crate) exhaust_first: bool,
    /// Provider-owned guard state for a tagged ordered mapping; `None`
    /// for every other guarded collection.
    pub(crate) ordered_watch: Option<OrderedIterationWatch>,
}

/// Boxed payload for [`IterState::LiveKeysGuarded`] so the multi-field
/// [`LiveKeyCursor`] does not inflate `IterState` / `ItersBuf` / `GenDriveFrame`
/// (#2906). Recycled through a small per-thread free list to avoid per-loop
/// allocation on small dict/set walks.
#[derive(Clone)]
pub(crate) struct LiveKeysGuardedState {
    pub(crate) cursor: LiveKeyCursor,
    pub(crate) container: Value,
}

/// Recycled `Box<LiveKeysGuardedState>` handle (`8 B`, zero null check on
/// step via `ManuallyDrop<Box<_>>`, returning the allocation to the per-thread
/// free list on `Drop`).
pub(crate) struct LiveKeysGuardedBox(std::mem::ManuallyDrop<Box<LiveKeysGuardedState>>);

impl LiveKeysGuardedBox {
    #[inline]
    pub(crate) fn new(container: Value, cursor: LiveKeyCursor) -> Self {
        Self(std::mem::ManuallyDrop::new(take_live_keys_guarded_box(
            container, cursor,
        )))
    }

    #[inline(always)]
    pub(crate) fn state(&self) -> &LiveKeysGuardedState {
        &self.0
    }

    #[inline(always)]
    pub(crate) fn state_mut(&mut self) -> &mut LiveKeysGuardedState {
        &mut self.0
    }
}

impl Clone for LiveKeysGuardedBox {
    fn clone(&self) -> Self {
        let state = &*self.0;
        Self::new(state.container.clone(), state.cursor.clone())
    }
}

impl Drop for LiveKeysGuardedBox {
    fn drop(&mut self) {
        // SAFETY: `self.0` is never accessed again after `Drop::drop`.
        let boxed = unsafe { std::mem::ManuallyDrop::take(&mut self.0) };
        release_live_keys_guarded_box(boxed);
    }
}

/// Boxed payload for [`IterState::DictViewGuarded`] so guarded dict-view
/// metadata does not inflate `IterState` / `ItersBuf` (#2906).
#[derive(Clone)]
pub(crate) struct DictViewGuardedState {
    pub(crate) keys: Vec<PyKey>,
    pub(crate) kind: pyrust_builtins::dict_views::DictViewKind,
    pub(crate) pos: usize,
    pub(crate) container: Value,
    pub(crate) recorded_len: usize,
    pub(crate) msg: &'static str,
    pub(crate) exhaust_first: bool,
    pub(crate) ordered_watch: Option<OrderedIterationWatch>,
}

/// Boxed payload for [`IterState::NativeStep`] (#4114), so the class stamp
/// and the step hook do not inflate `IterState` / `ItersBuf`.
///
/// The cursor itself stays in the iterator's native state (#3675): this only
/// caches the hook and the proof that it may stand in for `__next__`.
#[derive(Clone)]
pub(crate) struct NativeStepCursor {
    /// The iterator object the loop retains: its GC edge, and the receiver
    /// the generic protocol resumes with if the native step bows out.
    pub(crate) iterator: Rc<RefCell<PyInstance>>,
    /// The iterator's typed native-state cell the step advances in place.
    pub(crate) state: pyrust_core::BuiltinState,
    /// The provider table carrying `state`, whose `loop_step` is `step`.
    pub(crate) ops: &'static dyn pyrust_core::BuiltinTypeOps,
    pub(crate) step: pyrust_core::NativeLoopStepFn,
    /// The class verified to resolve `__next__` to the step's native method.
    /// Weak, so its address cannot be reused by another class while held.
    pub(crate) class: std::rc::Weak<RefCell<PyClass>>,
    pub(crate) class_version: u64,
    pub(crate) epoch: u64,
}

const _: () = assert!(std::mem::size_of::<NativeStepCursor>() <= 64);

/// Boxed single-cache-line (`<= 64 B`) zero-branch payload for
/// [`IterState::InlineNativeStep`] (#4153): direct step hook for
/// [`pyrust_core::NativeStatePayload::InlineOps`] iterators (`io.BytesIO`,
/// `io.StringIO`) without adding an enum branch to `advance_native_step`.
#[derive(Clone)]
pub(crate) struct InlineNativeStepCursor {
    /// The iterator object the loop retains: its GC edge, and the receiver
    /// the generic protocol resumes with if the native step bows out.
    pub(crate) iterator: Rc<RefCell<PyInstance>>,
    /// The iterator's inline native-state cell the step advances in place.
    pub(crate) state: pyrust_core::InlineOpsStateRc,
    pub(crate) step: pyrust_core::InlineNativeLoopStepFn,
    /// The class verified to resolve `__next__` to the step's native method.
    /// Weak, so its address cannot be reused by another class while held.
    pub(crate) class: std::rc::Weak<RefCell<PyClass>>,
    pub(crate) class_version: u64,
    pub(crate) epoch: u64,
}

const _: () = assert!(std::mem::size_of::<InlineNativeStepCursor>() <= 64);

/// Direct source cursor for a classified single-source `map(builtin, iter)` (#4147).
#[derive(Clone)]
pub(crate) enum MapFastInner {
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

/// Boxed payload for [`IterState::MapFast`] (#4147): single-source
/// `map(builtin, iter)` whose callable has a 1-arg typed fast dispatch entry
/// and whose inner cursor is an unguarded `List`/`Tuple`/`Range`/`NativeFrame`.
///
/// The `map` object (`map_rc`) and its inner cursor (`src_rc`) keep their
/// canonical state in place, so re-entrant `next(m)`, live list mutation,
/// `break` followed by `list(m)`, and `sys.setprofile`/`sys.settrace` fallback
/// observe exact CPython 3.12.3 state.
#[derive(Clone)]
pub(crate) struct MapFastCursor {
    pub(crate) map_rc: Rc<GeneratorCell>,
    pub(crate) fast: crate::builtin_registry::BuiltinFastDispatchFn,
    pub(crate) inner: MapFastInner,
}

/// Canonical state consumed by the VM's `ForIter` instruction.
#[derive(Clone)]
pub(crate) enum IterState {
    Materialized(Vec<Value>, usize),
    Range {
        cur: i64,
        stop: i64,
        step: i64,
    },
    BigRange(Box<BigRangeState>),
    /// Owns the exact list/tuple selected by `iter(source)`.  The iterator must
    /// retain this value even if the source variable is rebound or deleted.
    ValueIndexed {
        value: Value,
        pos: usize,
    },
    /// Specialization of `ValueIndexed` for `for a, b in seq:` where `GetIter`
    /// is immediately followed by `ForIter(dst, slot, _)` + `Unpack(base, dst, 2)`
    /// on a dead temp `dst` (#4147). Keeps single-target `ValueIndexed` free of
    /// unpack branches.
    ValueIndexedPair {
        value: Value,
        pos: usize,
        unpack_pc: u32,
        base: crate::bytecode::Reg,
    },
    /// Walks an immutable ASCII string by byte offset.
    StrAsciiIndexed {
        value: Value,
        pos: usize,
    },
    /// Walks immutable bytes without allocating an element snapshot.
    BytesIndexed {
        value: Value,
        pos: usize,
    },
    /// Walks a `bytearray`'s live buffer by index, re-reading its size on every
    /// step exactly as CPython's `bytearray_iterator` does (#2921).
    ///
    /// The storage cell is the retained source: a `bytearray` allocates it once
    /// and only ever writes it in place, so the walk keeps reading the object's
    /// live buffer after the source variable is rebound or deleted.
    BytearrayIndexed {
        data: ByteArrayBuffer,
        pos: usize,
    },
    /// Walks a non-ASCII UTF-8/CESU-8 string with an incremental byte cursor.
    StrCodepointIndexed {
        value: Value,
        byte_pos: usize,
    },
    /// Iterator object produced by the generic Python iteration protocol.
    UserDefined(Value),
    /// A native-class iterator (`iter(array)`) whose native state publishes
    /// a [`pyrust_core::BuiltinTypeOps::loop_step`] hook, stepped directly
    /// while its class still resolves `__next__` to that native method
    /// (#4114). Demoted to `UserDefined` the moment the hook cannot stand in
    /// for `__next__`.
    NativeStep(Box<NativeStepCursor>),
    /// A native-class iterator (`io.BytesIO`, `io.StringIO`) whose inline
    /// native state publishes an [`pyrust_core::InlineNativeStateOps::loop_step`]
    /// hook, stepped directly with zero enum branch while its class still
    /// resolves `__next__` to that native method (#4153).
    InlineNativeStep(Box<InlineNativeStepCursor>),
    /// Plain Python generator (`def` body with `yield`) driven directly on the
    /// generator trampoline without `UserDefined` / `iter_next_cache`
    /// classification overhead (#4133).
    PlainGenerator(Rc<GeneratorCell>),
    /// Single-source `map(builtin, iter)` over an unguarded element or range
    /// cursor whose builtin has a 1-arg typed fast dispatch entry (#4147).
    MapFast(Box<MapFastCursor>),
    /// Shared unguarded [`NativeIterFrame`] cell (`iter(list)`, `iter(tuple)`,
    /// `reversed(list)`, `reversed(tuple)`, `iter(str)`, `iter(bytes)`,
    /// `iter(bytearray)`, etc.). The cursor position stays inside the Python
    /// iterator object so aliased `next()`, `list()` after `break`, and
    /// `__length_hint__` remain 100% consistent (#3675).
    NativeElementFrame(Rc<GeneratorCell>),
    /// Shared i64-backed [`RangeIter`] cell (`iter(range(...))`,
    /// `reversed(range(...))`). The cursor stays inside the Python
    /// `range_iterator` object (#3675).
    RangeCell(Rc<GeneratorCell>),
    /// `enumerate(...)` over a built-in element iterator or a range cursor.
    /// The counter and the element position stay in the cells the enumerate
    /// object and its inner iterator own, so this is a cost specialization
    /// only.
    EnumerateElements(EnumerateElementCursor),
    /// Non-strict `zip(a, b)` over two unguarded built-in element iterators.
    /// Both source positions and the zip's `done`/`count` stay in the cells
    /// the Python objects own, so this is a cost specialization only.
    ZipPair(ZipPairCursor),
    /// Snapshot plus a live collection-size guard.
    MaterializedGuarded(Box<MaterializedGuardedState>),
    /// Live key walk for plain dict/set containers and plain dict views.
    LiveKeysGuarded(LiveKeysGuardedBox),
    /// Dict-view key snapshot with live value lookup on each step.
    DictViewGuarded(Box<DictViewGuardedState>),
}

// `IterState::NativeStep` keeps its payload boxed (#4114) and
// `IterState::PlainGenerator` carries an 8 B `Rc` (#4133): the slot stays the
// exact 32 B that `Materialized(Vec<Value>, usize)` alone already needs, with
// the `Option` niche intact, so frames and generator drive cycles do not grow.
const _: () = assert!(std::mem::size_of::<IterState>() == 32);
const _: () = assert!(std::mem::size_of::<Option<IterState>>() <= 32);

impl IterState {
    /// Report every strong GC edge owned by this loop iterator slot.
    pub(crate) fn gc_traverse(
        &self,
        visitor: &mut pyrust_core::GcVisitor<'_>,
    ) -> pyrust_core::GcTraverse {
        match self {
            IterState::Materialized(items, _) => {
                visitor.values(items.iter());
                pyrust_core::GcTraverse::Complete
            }
            IterState::Range { .. }
            | IterState::BigRange(_)
            | IterState::BytearrayIndexed { .. } => pyrust_core::GcTraverse::Complete,
            IterState::ValueIndexed { value, .. }
            | IterState::ValueIndexedPair { value, .. }
            | IterState::StrAsciiIndexed { value, .. }
            | IterState::BytesIndexed { value, .. }
            | IterState::StrCodepointIndexed { value, .. }
            | IterState::UserDefined(value) => {
                visitor.value(value);
                pyrust_core::GcTraverse::Complete
            }
            IterState::NativeStep(cursor) => {
                visitor.instance(&cursor.iterator);
                // The cached state handle is a second strong count on a cell
                // the iterator already owns: exact refcount walks need it,
                // Python introspection sees just the iterator, as for
                // `UserDefined`.
                if visitor.include_internal_caches() {
                    visitor.builtin_state(cursor.ops, &cursor.state);
                }
                pyrust_core::GcTraverse::Complete
            }
            IterState::InlineNativeStep(cursor) => {
                visitor.instance(&cursor.iterator);
                pyrust_core::GcTraverse::Complete
            }
            IterState::PlainGenerator(cell)
            | IterState::NativeElementFrame(cell)
            | IterState::RangeCell(cell) => {
                visitor.generator(cell);
                pyrust_core::GcTraverse::Complete
            }
            IterState::MapFast(cursor) => {
                visitor.generator(&cursor.map_rc);
                // Cached inner cursor handles duplicate strong edges the `map`
                // object already owns: exact GC cycle walks need them, while
                // Python introspection (`gc.get_referents`) sees only `map_rc`.
                if visitor.include_internal_caches() {
                    match &cursor.inner {
                        MapFastInner::List { src_rc, list } => {
                            visitor.generator(src_rc);
                            visitor.value(list);
                        }
                        MapFastInner::Tuple { src_rc, tuple } => {
                            visitor.generator(src_rc);
                            visitor.value(tuple);
                        }
                        MapFastInner::Range { src_rc } | MapFastInner::NativeFrame { src_rc } => {
                            visitor.generator(src_rc);
                        }
                    }
                }
                pyrust_core::GcTraverse::Complete
            }
            IterState::EnumerateElements(cursor) => {
                visitor.generator(&cursor.enumerate);
                match &cursor.inner {
                    EnumerateInnerCursor::Frame(cell) | EnumerateInnerCursor::Range(cell) => {
                        visitor.generator(cell);
                    }
                }
                pyrust_core::GcTraverse::Complete
            }
            IterState::ZipPair(cursor) => {
                visitor.generator(&cursor.zip);
                visitor.generator(&cursor.first);
                visitor.generator(&cursor.second);
                pyrust_core::GcTraverse::Complete
            }
            IterState::MaterializedGuarded(state) => {
                visitor.values(state.items.iter());
                visitor.value(&state.container);
                pyrust_core::GcTraverse::Complete
            }
            IterState::LiveKeysGuarded(bx) => {
                let state = bx.state();
                visitor.value(&state.container);
                let cursor = &state.cursor;
                for key in &cursor.yielded {
                    visitor.key(key);
                }
                if let Some(snapshot) = &cursor.snapshot {
                    for key in snapshot {
                        visitor.key(key);
                    }
                }
                if let Some(frozen) = &cursor.frozen_keys {
                    visitor.values(frozen.iter());
                }
                if let Some(backing) = &cursor.backing {
                    visitor.dict(backing);
                }
                if let Some(seen) = &cursor.seen {
                    for key in seen.iter() {
                        visitor.key(key);
                    }
                }
                if let Some(last_key) = &cursor.last_key {
                    visitor.key(last_key);
                }
                if cursor.pre_mutation_watch.is_some() {
                    pyrust_core::GcTraverse::Opaque
                } else {
                    pyrust_core::GcTraverse::Complete
                }
            }
            IterState::DictViewGuarded(state) => {
                for key in &state.keys {
                    visitor.key(key);
                }
                visitor.value(&state.container);
                pyrust_core::GcTraverse::Complete
            }
        }
    }

    /// Specialize an `IterState::ValueIndexed` created by `Insn::GetIter` into
    /// `IterState::ValueIndexedPair` when the immediately following loop header
    /// is `ForIter(dst, slot, _)` + `Unpack(base, dst, 2)` on a dead temp `dst`
    /// (#4147). Keeping single-target `ValueIndexed` untouched ensures zero
    /// overhead on `for x in xs:` loops, and keeping this helper out of line
    /// prevents `run_bytecode_inner_impl` frame growth.
    #[inline(never)]
    pub(crate) fn try_promote_indexed_pair(
        &mut self,
        code: &crate::bytecode::FnCode,
        next_pc: usize,
        slot: u8,
        regs_len: usize,
    ) {
        let IterState::ValueIndexed { .. } = self else {
            return;
        };
        if let Some(crate::bytecode::Insn::ForIter(for_dst, for_slot, _)) = code.insns.get(next_pc)
            && *for_slot == slot
            && *for_dst >= code.num_locals
            && let Some(crate::bytecode::Insn::Unpack(base, unpack_src, 2)) =
                code.insns.get(next_pc + 1)
            && *unpack_src == *for_dst
            && (*base as usize).saturating_add(2) <= regs_len
            && let Ok(unpack_pc) = u32::try_from(next_pc + 1)
        {
            let IterState::ValueIndexed { value, pos } = std::mem::replace(
                self,
                IterState::Range {
                    cur: 0,
                    stop: 0,
                    step: 1,
                },
            ) else {
                unreachable!();
            };
            *self = IterState::ValueIndexedPair {
                value,
                pos,
                unpack_pc,
                base: *base,
            };
        }
    }
}

impl Interpreter {
    /// Build the loop iterator state for an `Insn::GetIter` site, promoting
    /// `ValueIndexed` into `ValueIndexedPair` when immediately followed by
    /// `ForIter(dst, slot, _)` + `Unpack(base, dst, 2)` on a dead temp `dst`
    /// (#4147). Kept out of line so `run_bytecode_inner_impl` pays zero stack
    /// frame growth.
    #[inline(never)]
    pub(crate) fn make_loop_iter_state_for_site(
        &mut self,
        source: Value,
        code: &crate::bytecode::FnCode,
        next_pc: usize,
        slot: u8,
        regs_len: usize,
    ) -> Result<IterState> {
        let mut state = self.make_loop_iter_state(source)?;
        state.try_promote_indexed_pair(code, next_pc, slot, regs_len);
        Ok(state)
    }

    /// Build the state consumed by the VM's `ForIter` instruction.
    ///
    /// The VM owns the state slot; this domain owns Python iteration
    /// classification, user protocol dispatch, concrete iterator adapters, and
    /// live-collection mutation guards.
    pub(crate) fn make_loop_iter_state(&mut self, source: Value) -> Result<IterState> {
        // Plain dict fast path (#2924): handle `for k in d:` directly before
        // coroutine/view classification, reading len + frozen key order under
        // one `RefCell` borrow. A plain `ValueKind::Dict` is never a coroutine.
        if let Some(dict_rc) = source.get_dict_rc() {
            let cursor = LiveKeyCursor::dict_from_rc(dict_rc, 0);
            return Ok(IterState::LiveKeysGuarded(LiveKeysGuardedBox::new(
                source, cursor,
            )));
        }

        if is_coroutine_value(&source) {
            let type_name = full_type_name_str(&source);
            return Err(pyrust_core::type_err!(
                "'{type_name}' object is not iterable"
            ));
        }

        enum IterKind {
            Range(i64, i64, i64),
            BigRange(PyBigInt, PyBigInt, PyBigInt),
            Generator,
            Instance(Rc<RefCell<PyInstance>>),
            Metaclass(Rc<RefCell<PyClass>>),
            BuiltinIterator,
            MappingProxy(Value),
            IndexedValue,
            /// Plain `set` with its length and, for a small set of
            /// round-tripping keys, its frozen key order, both read under
            /// the classification borrow.
            PlainSet(usize, Option<Vec<Value>>),
            Other,
        }

        let kind = match source.kind() {
            ValueKind::Range { start, stop, step } => IterKind::Range(start, stop, step),
            ValueKind::BigRange { start, stop, step } => {
                IterKind::BigRange(start.clone(), stop.clone(), step.clone())
            }
            ValueKind::Generator(_) => IterKind::Generator,
            ValueKind::PyInstance(instance) => IterKind::Instance(Rc::clone(instance)),
            ValueKind::PyClass(class)
                if metaclass_dunder(class, "__iter__").is_some()
                    || metaclass_dunder(class, "__getitem__").is_some() =>
            {
                IterKind::Metaclass(Rc::clone(class))
            }
            ValueKind::BuiltinObject { ops, state }
                if pyrust_builtins::mapping_proxy::is_object_proxy_ops(ops) =>
            {
                IterKind::MappingProxy(
                    pyrust_builtins::mapping_proxy::owner_from_state(state)
                        .expect("object mappingproxy state"),
                )
            }
            ValueKind::BuiltinObject { ops, .. } if ops.is_iterator() => IterKind::BuiltinIterator,
            ValueKind::List(_) | ValueKind::Tuple(_) => IterKind::IndexedValue,
            ValueKind::Set(set) => {
                IterKind::PlainSet(set.len(), initial_set_frozen_keys_from_ref(&set))
            }
            _ => IterKind::Other,
        };

        match kind {
            IterKind::Range(start, stop, step) => {
                if step == 0 {
                    return Err(pyrust_core::value_err!("range() arg 3 must not be zero"));
                }
                if i64_range_native_cursor_safe(start, stop, step) {
                    Ok(IterState::Range {
                        cur: start,
                        stop,
                        step,
                    })
                } else {
                    Ok(IterState::BigRange(Box::new(BigRangeState {
                        cur: PyBigInt::from(start),
                        stop: PyBigInt::from(stop),
                        step: PyBigInt::from(step),
                    })))
                }
            }
            IterKind::BigRange(start, stop, step) => {
                Ok(IterState::BigRange(Box::new(BigRangeState {
                    cur: start,
                    stop,
                    step,
                })))
            }
            IterKind::Generator => Ok(classify_generator_loop_cursor(source)),
            IterKind::IndexedValue => Ok(IterState::ValueIndexed {
                value: source,
                pos: 0,
            }),
            IterKind::PlainSet(len, Some(frozen_keys)) => {
                let cursor = LiveKeyCursor::plain_set(&source, len, frozen_keys);
                Ok(IterState::LiveKeysGuarded(LiveKeysGuardedBox::new(
                    source, cursor,
                )))
            }
            IterKind::PlainSet(_, None) => self.make_builtin_loop_state(source),
            IterKind::Instance(instance) => self.make_instance_loop_state(source, instance),
            IterKind::Metaclass(class) => match resolve_metaclass_iter_slot(self, &class)? {
                ResolvedIterSlot::Iterator(iterator) => Ok(classify_generator_loop_cursor(
                    validate_iterator_result(iterator)?,
                )),
                ResolvedIterSlot::LookupFailed | ResolvedIterSlot::Missing => {
                    let getitem = metaclass_dunder_for_call(&class, "__getitem__").transpose()?;
                    match resolve_iter_fallback(&source, getitem)? {
                        IterFallback::GetItem(method) => Ok(IterState::UserDefined(
                            make_getitem_iterator(source, method),
                        )),
                        IterFallback::Missing => Err(pyrust_core::type_err!(
                            "'{}' object is not iterable",
                            value_type_name_str(&source)
                        )),
                        IterFallback::NativeBacking(_) => unreachable!(),
                    }
                }
                ResolvedIterSlot::NonIterable => Err(pyrust_core::type_err!(
                    "'{}' object is not iterable",
                    value_type_name_str(&source)
                )),
            },
            IterKind::MappingProxy(owner) => self.make_loop_iter_state(owner),
            IterKind::BuiltinIterator => Ok(IterState::UserDefined(source)),
            IterKind::Other => self.make_builtin_loop_state(source),
        }
    }

    fn make_instance_loop_state(
        &mut self,
        source: Value,
        instance: Rc<RefCell<PyInstance>>,
    ) -> Result<IterState> {
        // Fast path for self-returning custom iterators (`def __iter__(self):
        // return self`, e.g. `ShortIter`) when no frame-level hook is active
        // and we are strictly below the recursion limit (#4217): skips the
        // native `call_user_function_expanded` VM frame, throwaway receiver
        // `OpaqueSlot`, and redundant `validate_iterator_result` MRO lookup.
        if self.vm_hooks_flags & crate::interpreter::execution::VM_HOOK_FRAME_EVENTS == 0
            && unsafe { &*super::call_depth_cell() }.get() < super::max_call_depth(self)
        {
            let inst = instance.borrow();
            let has_native_state = inst.attrs.native_state_inline_ops().is_some()
                || inst.attrs.native_state().is_some();
            let fast_ok = {
                let cls = inst.class.borrow();
                if let Some(iter_val) = cls.attrs.get("__iter__") {
                    is_plain_identity_iter_fn(iter_val)
                        && (cls.attrs.contains_key("__next__") || {
                            drop(cls);
                            lookup_class_attr(&inst.class, "__next__").is_some()
                        })
                } else {
                    drop(cls);
                    lookup_class_attr(&inst.class, "__iter__")
                        .is_some_and(|v| is_plain_identity_iter_fn(&v))
                        && lookup_class_attr(&inst.class, "__next__").is_some()
                }
            };
            if fast_ok {
                drop(inst);
                return Ok(if has_native_state {
                    classify_generator_loop_cursor(source)
                } else {
                    IterState::UserDefined(source)
                });
            }
        }
        let class = Rc::clone(&instance.borrow().class);
        let iter_method = effective_user_iter(&class, &instance);
        let lookup_failed_backing = match resolve_instance_iter_slot(self, &instance, iter_method)?
        {
            ResolvedIterSlot::Iterator(iterator) => {
                let iterator = validate_iterator_result(iterator)?;
                return Ok(classify_generator_loop_cursor(iterator));
            }
            ResolvedIterSlot::LookupFailed => {
                let getitem = lookup_class_attr(&class, "__getitem__");
                match resolve_iter_fallback(&source, getitem)? {
                    IterFallback::GetItem(method) => {
                        return Ok(IterState::UserDefined(make_getitem_iterator(
                            source, method,
                        )));
                    }
                    IterFallback::NativeBacking(backing) => Some(backing),
                    IterFallback::Missing => {
                        return Err(pyrust_core::type_err!(
                            "'{}' object is not iterable",
                            class.borrow().name
                        ));
                    }
                }
            }
            ResolvedIterSlot::NonIterable => {
                return Err(pyrust_core::type_err!(
                    "'{}' object is not iterable",
                    class.borrow().name
                ));
            }
            ResolvedIterSlot::Missing => None,
        };

        if let Some(backing) =
            lookup_failed_backing.or_else(|| effective_builtin_receiver(&source, &[]))
        {
            if matches!(backing.kind(), ValueKind::List(_) | ValueKind::Tuple(_)) {
                return Ok(IterState::ValueIndexed {
                    value: backing,
                    pos: 0,
                });
            }
            if let Some(data) = pyrust_builtins::bytearray::as_bytearray_rc(&backing) {
                return Ok(IterState::BytearrayIndexed { data, pos: 0 });
            }
            if backing.is_dict() {
                let recorded_len = backing.dict_len().unwrap_or(0);
                let ordered_policy = pyrust_builtins::ordered_mapping::class_policy(&class);
                let (msg, exhaust_first) = ordered_policy
                    .map(|policy| (policy.mutation_message, policy.exhaust_first))
                    .unwrap_or(("dictionary changed size during iteration", false));
                if ordered_policy.is_none() {
                    let cursor =
                        LiveKeyCursor::dict(&source, 0, recorded_len).with_size_change_message(msg);
                    return Ok(IterState::LiveKeysGuarded(LiveKeysGuardedBox::new(
                        source, cursor,
                    )));
                }
                let items = iter_values(&backing)?;
                let ordered_watch = Some(ordered_iteration_watch(&backing));
                return Ok(IterState::MaterializedGuarded(Box::new(
                    MaterializedGuardedState {
                        items,
                        pos: 0,
                        container: source,
                        recorded_len,
                        msg,
                        exhaust_first,
                        ordered_watch,
                    },
                )));
            }
            if backing.is_set() {
                let cursor = LiveKeyCursor::set(&source);
                return Ok(IterState::LiveKeysGuarded(LiveKeysGuardedBox::new(
                    source, cursor,
                )));
            }
            return Ok(IterState::Materialized(iter_values(&source)?, 0));
        }

        if lookup_class_attr(&class, "__getitem__").is_some() {
            return Ok(IterState::UserDefined(self.make_getitem_iter(instance)?));
        }
        Ok(IterState::Materialized(iter_values(&source)?, 0))
    }

    fn make_builtin_loop_state(&mut self, source: Value) -> Result<IterState> {
        if pyrust_builtins::instance_dict::is_instance_dict(&source) {
            return Ok(IterState::UserDefined(make_iterator(self, &source)?));
        }
        if pyrust_builtins::dict_views::view_kind(&source).is_some() {
            return Ok(self.make_dict_view_loop_state(source));
        }
        if matches!(source.kind(), ValueKind::Str(_)) && source.str_is_ascii() {
            return Ok(IterState::StrAsciiIndexed {
                value: source,
                pos: 0,
            });
        }
        if matches!(source.kind(), ValueKind::Str(_)) {
            return Ok(IterState::StrCodepointIndexed {
                value: source,
                byte_pos: 0,
            });
        }
        if matches!(source.kind(), ValueKind::Bytes(_)) {
            return Ok(IterState::BytesIndexed {
                value: source,
                pos: 0,
            });
        }
        if let Some(data) = pyrust_builtins::bytearray::as_bytearray_rc(&source) {
            return Ok(IterState::BytearrayIndexed { data, pos: 0 });
        }
        if let Some(recorded_len) = source.dict_len() {
            let cursor = LiveKeyCursor::dict(&source, 0, recorded_len)
                .with_size_change_message("dictionary changed size during iteration");
            return Ok(IterState::LiveKeysGuarded(LiveKeysGuardedBox::new(
                source, cursor,
            )));
        }
        if source.set_len().is_some() {
            let cursor = LiveKeyCursor::set(&source);
            return Ok(IterState::LiveKeysGuarded(LiveKeysGuardedBox::new(
                source, cursor,
            )));
        }

        let items = iter_values(&source)?;
        let Some(recorded_len) = live_collection_len(&source) else {
            return Ok(IterState::Materialized(items, 0));
        };
        let ordered_policy = pyrust_builtins::ordered_mapping::view_policy(&source);
        let (msg, exhaust_first) = if source.set_len().is_some() {
            ("Set changed size during iteration", false)
        } else {
            ordered_policy
                .map(|policy| (policy.mutation_message, policy.exhaust_first))
                .unwrap_or(("dictionary changed size during iteration", false))
        };
        let ordered_watch = ordered_policy
            .is_some()
            .then(|| ordered_iteration_watch(&source));
        Ok(IterState::MaterializedGuarded(Box::new(
            MaterializedGuardedState {
                items,
                pos: 0,
                container: source,
                recorded_len,
                msg,
                exhaust_first,
                ordered_watch,
            },
        )))
    }

    fn make_dict_view_loop_state(&self, source: Value) -> IterState {
        let kind =
            pyrust_builtins::dict_views::view_kind(&source).expect("dict view has a known kind");
        let dict =
            pyrust_builtins::dict_views::as_dict_rc(&source).expect("dict view has a backing dict");
        let recorded_len = pyrust_builtins::dict_views::backing_len(&dict);
        let ordered_policy = pyrust_builtins::ordered_mapping::view_policy(&source);
        let (msg, exhaust_first) = ordered_policy
            .map(|policy| (policy.mutation_message, policy.exhaust_first))
            .unwrap_or(("dictionary changed size during iteration", false));
        if ordered_policy.is_none() {
            // The live cursor owns its own key-order policy, so a plain view
            // must not pay for a key vector it would immediately discard.
            let cursor = LiveKeyCursor::dict_from_rc(&dict, kind.live_cursor_code());
            return IterState::LiveKeysGuarded(LiveKeysGuardedBox::new(source, cursor));
        }
        let keys = pyrust_builtins::dict_views::backing_keys(&dict);
        let ordered_watch = Some(ordered_iteration_watch(&source));
        IterState::DictViewGuarded(Box::new(DictViewGuardedState {
            keys,
            kind,
            pos: 0,
            container: source,
            recorded_len,
            msg,
            exhaust_first,
            ordered_watch,
        }))
    }
}

/// `true` when `val` is a plain regular Python function (`def __iter__(self):
/// return self`) with exact arity 1, no defaults/closures/varargs/kwonly/code
/// rebinding, and compiled bytecode literally `[Insn::Return(0)]` (#4217).
#[inline]
fn is_plain_identity_iter_fn(val: &Value) -> bool {
    let ValueKind::UserFunction(func) = val.kind() else {
        return false;
    };
    if func.kind != pyrust_core::UserFunctionKind::Regular
        || func.trampoline_arity.get() != 1
        || func.code_rebound.get()
        || func.iterable_coroutine.get()
        || !func.closure_cells.is_empty()
        || func.params.has_default_at(0)
        || func.defaults_override.borrow().is_some()
        || func.param_binds.as_slice() != [pyrust_core::ParamBind::Reg(0)]
    {
        return false;
    }
    let Some(code_any) = func.precompiled_code.as_deref() else {
        return false;
    };
    let Some(code) = code_any.downcast_ref::<crate::bytecode::FnCode>() else {
        return false;
    };
    !code.is_generator
        && !code.is_coroutine
        && matches!(code.insns.as_slice(), [crate::bytecode::Insn::Return(0)])
}

/// Classify a `ValueKind::Generator` iterator for `ForIter` loop specialization
/// in a single cell borrow (#3675).
///
/// Real Python generators / coroutines / async generators carry a non-iterator
/// `GeneratorKind` tag and return `IterState::UserDefined` immediately without
/// borrowing the cell. Built-in iterator cells are classified once:
/// - Unguarded [`NativeIterFrame`] element walks (forward/reverse list, tuple,
///   snapshot, `bytes`, `bytearray`, `str`) -> `IterState::NativeElementFrame`
/// - i64-backed [`RangeIter`] (`iter(range)`, `reversed(range)`) ->
///   `IterState::RangeCell`
/// - `enumerate(...)` over an unguarded element walk or `RangeIter` ->
///   `IterState::EnumerateElements`
/// - Non-strict 2-source `zip(...)` over unguarded element walks ->
///   `IterState::ZipPair`
/// - Single-source `!done` `map(builtin, iter)` with a 1-arg typed fast
///   dispatch entry over an unguarded element walk or `RangeIter` ->
///   `IterState::MapFast`
///
/// Every specialization retains the shared `Rc<GeneratorCell>` rather than
/// copying its cursor out, so aliased `next()`, `list()` after `break`, and
/// `__length_hint__` stay 100% consistent. Guarded dict/set/deque iterators,
/// multi-source or non-fast `map`, `filter`, `BigRangeIter`, provider
/// iterators, and user iterators stay on `IterState::UserDefined`.
fn classify_generator_loop_cursor(source: Value) -> IterState {
    if let ValueKind::Generator(cell) = source.kind() {
        if cell.kind() == pyrust_core::GeneratorKind::Generator {
            return IterState::PlainGenerator(Rc::clone(cell));
        }
        if cell.kind() == pyrust_core::GeneratorKind::Iterator
            && let Ok(borrow) = cell.try_borrow()
        {
            if let Some(frame) = borrow.downcast_ref::<NativeIterFrame>() {
                if frame.is_unguarded_element_source() {
                    let cell = Rc::clone(cell);
                    drop(borrow);
                    return IterState::NativeElementFrame(cell);
                }
            } else if borrow.is::<RangeIter>() {
                let cell = Rc::clone(cell);
                drop(borrow);
                return IterState::RangeCell(cell);
            } else if let Some(enumerate) = borrow.downcast_ref::<EnumerateIter>() {
                let enumerate_cell = Rc::clone(cell);
                let inner = enumerate.source.clone();
                drop(borrow);
                if let Some(cursor) = classify_enumerate_inner(enumerate_cell, &inner) {
                    return IterState::EnumerateElements(cursor);
                }
            } else if let Some(zip) = borrow.downcast_ref::<ZipIter>()
                && !zip.strict
                && let [first, second] = zip.sources.as_slice()
            {
                let zip_cell = Rc::clone(cell);
                let first = first.clone();
                let second = second.clone();
                drop(borrow);
                if let Some(cursor) = classify_zip_pair_sources(zip_cell, &first, &second) {
                    return IterState::ZipPair(cursor);
                }
            } else if let Some(map_iter) = borrow.downcast_ref::<MapIter>()
                && !map_iter.done
                && let (Some(fast), [inner_source]) = (map_iter.fast, map_iter.sources.as_slice())
            {
                let map_rc = Rc::clone(cell);
                let inner_source = inner_source.clone();
                drop(borrow);
                if let Some(cursor) = classify_map_fast_inner(map_rc, fast, &inner_source) {
                    return IterState::MapFast(cursor);
                }
            }
        }
    } else if let ValueKind::PyInstance(instance) = source.kind() {
        if let Some(cursor) = classify_inline_native_step(instance) {
            return IterState::InlineNativeStep(cursor);
        }
        if let Some(cursor) = classify_native_step(instance) {
            return IterState::NativeStep(cursor);
        }
    }
    IterState::UserDefined(source)
}

/// Classify a native-class iterator instance whose typed native state
/// publishes a [`pyrust_core::BuiltinTypeOps::loop_step`] hook (#4114).
///
/// Admitted only while its class resolves `__next__` to exactly the native
/// method the hook reproduces; the class stamp proving that is re-checked on
/// every step (see [`advance_native_step`]).
fn classify_native_step(instance: &Rc<RefCell<PyInstance>>) -> Option<Box<NativeStepCursor>> {
    let (class, ops, state, step) = {
        let inst = instance.try_borrow().ok()?;
        let ValueKind::BuiltinObject { ops, state } = inst.attrs.native_state()?.kind() else {
            return None;
        };
        let step = ops.loop_step()?;
        (Rc::clone(&inst.class), ops, Rc::clone(state), step)
    };
    let (class_version, epoch) =
        native_step_class_stamp(&class, ops.loop_step_next_name()?, |c| {
            ops.loop_step_admits_class(c)
        })?;
    Some(Box::new(NativeStepCursor {
        iterator: Rc::clone(instance),
        state,
        ops,
        step,
        class: Rc::downgrade(&class),
        class_version,
        epoch,
    }))
}

/// Classify a native-class iterator instance whose inline native state
/// publishes an [`pyrust_core::InlineNativeStateOps::loop_step`] hook (#4153).
fn classify_inline_native_step(
    instance: &Rc<RefCell<PyInstance>>,
) -> Option<Box<InlineNativeStepCursor>> {
    let (class, state, step, expected, admits) = {
        let inst = instance.try_borrow().ok()?;
        let cell = inst.attrs.native_state_inline_ops()?;
        let step = cell.ops.loop_step?;
        let expected = cell.ops.loop_step_next_name?;
        (
            Rc::clone(&inst.class),
            Rc::clone(cell),
            step,
            expected,
            cell.ops.loop_step_admits_class,
        )
    };
    let (class_version, epoch) =
        native_step_class_stamp(&class, expected, |c| admits.is_none_or(|f| f(c)))?;
    Some(Box::new(InlineNativeStepCursor {
        iterator: Rc::clone(instance),
        state,
        step,
        class: Rc::downgrade(&class),
        class_version,
        epoch,
    }))
}

/// The `(class version, epoch)` stamp under which `class` resolves
/// `__next__` to the native method `expected` that the loop step reproduces,
/// or `None` when it resolves anything else (a replaced or deleted `__next__`).
///
/// The method must also pass the direct-dispatch guards of
/// [`resolve_direct_native_next`], i.e. the generic protocol would call it
/// with just the receiver and nothing else in between.
fn native_step_class_stamp(
    class: &Rc<RefCell<PyClass>>,
    expected: &'static str,
    admits_class: impl FnOnce(&PyClass) -> bool,
) -> Option<(u64, u64)> {
    let class_version = {
        let class = class.try_borrow().ok()?;
        if !admits_class(&class) {
            return None;
        }
        class.mutation_version.get()
    };
    let next = lookup_class_attr(class, "__next__")?;
    let ValueKind::BuiltinFunction(name) = next.kind() else {
        return None;
    };
    if name != expected || resolve_direct_native_next(&next).is_none() {
        return None;
    }
    pyrust_core::class_cache_stamp(class_version)
}

/// One `for`-loop step of an [`IterState::NativeStep`] iterator (#4114).
///
/// Runs the provider's step only while the iterator's class is the one whose
/// `__next__` was verified and neither it nor any class changed since; a
/// stale stamp re-resolves `__next__` out of line. `Fallback` tells the loop
/// to demote the state to the generic protocol; nothing was consumed.
#[inline]
pub(crate) fn advance_native_step(cursor: &mut NativeStepCursor) -> pyrust_core::NativeLoopStep {
    if !native_step_stamp_holds(cursor) && !revalidate_native_step(cursor) {
        return pyrust_core::NativeLoopStep::Fallback;
    }
    (cursor.step)(&cursor.state)
}

#[inline(always)]
fn native_step_stamp_holds(cursor: &NativeStepCursor) -> bool {
    let Ok(inst) = cursor.iterator.try_borrow() else {
        return false;
    };
    let class = &inst.class;
    std::ptr::eq(Rc::as_ptr(class), cursor.class.as_ptr())
        && class.try_borrow().is_ok_and(|class| {
            pyrust_core::class_cache_stamp_matches(
                class.mutation_version.get(),
                cursor.class_version,
                cursor.epoch,
            )
        })
}

/// Re-prove a stale [`NativeStepCursor`] stamp (any class mutation bumps the
/// global epoch, and `__class__` may have been reassigned): refresh it when
/// the iterator's class still resolves `__next__` to the step's method.
#[cold]
#[inline(never)]
fn revalidate_native_step(cursor: &mut NativeStepCursor) -> bool {
    let class = match cursor.iterator.try_borrow() {
        Ok(inst) => Rc::clone(&inst.class),
        Err(_) => return false,
    };
    let Some(expected) = cursor.ops.loop_step_next_name() else {
        return false;
    };
    let Some((class_version, epoch)) =
        native_step_class_stamp(&class, expected, |c| cursor.ops.loop_step_admits_class(c))
    else {
        return false;
    };
    cursor.class = Rc::downgrade(&class);
    cursor.class_version = class_version;
    cursor.epoch = epoch;
    true
}

/// One `for`-loop step of an [`IterState::InlineNativeStep`] iterator (#4153).
///
/// Identical class-stamp guard to [`advance_native_step`], with zero enum
/// branch on the hot path.
#[inline]
pub(crate) fn advance_inline_native_step(
    cursor: &mut InlineNativeStepCursor,
) -> pyrust_core::NativeLoopStep {
    if !inline_native_step_stamp_holds(cursor) && !revalidate_inline_native_step(cursor) {
        return pyrust_core::NativeLoopStep::Fallback;
    }
    (cursor.step)(&cursor.state)
}

#[inline(always)]
fn inline_native_step_stamp_holds(cursor: &InlineNativeStepCursor) -> bool {
    let Ok(inst) = cursor.iterator.try_borrow() else {
        return false;
    };
    let class = &inst.class;
    std::ptr::eq(Rc::as_ptr(class), cursor.class.as_ptr())
        && class.try_borrow().is_ok_and(|class| {
            pyrust_core::class_cache_stamp_matches(
                class.mutation_version.get(),
                cursor.class_version,
                cursor.epoch,
            )
        })
}

#[cold]
#[inline(never)]
fn revalidate_inline_native_step(cursor: &mut InlineNativeStepCursor) -> bool {
    let class = match cursor.iterator.try_borrow() {
        Ok(inst) => Rc::clone(&inst.class),
        Err(_) => return false,
    };
    let Some(expected) = cursor.state.ops.loop_step_next_name else {
        return false;
    };
    let admits = cursor.state.ops.loop_step_admits_class;
    let Some((class_version, epoch)) =
        native_step_class_stamp(&class, expected, |c| admits.is_none_or(|f| f(c)))
    else {
        return false;
    };
    cursor.class = Rc::downgrade(&class);
    cursor.class_version = class_version;
    cursor.epoch = epoch;
    true
}

/// Classify the inner source of `enumerate(...)` for the loop's inline pair
/// step.
fn classify_enumerate_inner(
    enumerate: Rc<GeneratorCell>,
    inner: &Value,
) -> Option<EnumerateElementCursor> {
    let ValueKind::Generator(cell) = inner.kind() else {
        return None;
    };
    let borrow = cell.try_borrow().ok()?;
    let inner = if let Some(frame) = borrow.downcast_ref::<NativeIterFrame>() {
        if !frame.is_unguarded_element_source() {
            return None;
        }
        EnumerateInnerCursor::Frame(Rc::clone(cell))
    } else if borrow.is::<RangeIter>() {
        EnumerateInnerCursor::Range(Rc::clone(cell))
    } else {
        return None;
    };
    Some(EnumerateElementCursor { enumerate, inner })
}

/// Classify the two sources of a non-strict `zip(a, b)` for the loop's inline
/// pair step.
fn classify_zip_pair_sources(
    zip: Rc<GeneratorCell>,
    first: &Value,
    second: &Value,
) -> Option<ZipPairCursor> {
    let frame_cell = |source: &Value| -> Option<Rc<GeneratorCell>> {
        let ValueKind::Generator(cell) = source.kind() else {
            return None;
        };
        let borrow = cell.try_borrow().ok()?;
        let frame = borrow.downcast_ref::<NativeIterFrame>()?;
        frame.is_unguarded_element_source().then(|| Rc::clone(cell))
    };
    Some(ZipPairCursor {
        zip,
        first: frame_cell(first)?,
        second: frame_cell(second)?,
    })
}

/// Classify the single inner iterator of a `!done` `map(builtin, iter)` with a
/// 1-arg typed fast dispatch entry for [`IterState::MapFast`] (#4147).
fn classify_map_fast_inner(
    map_rc: Rc<GeneratorCell>,
    fast: crate::builtin_registry::BuiltinFastDispatchFn,
    inner_source: &Value,
) -> Option<Box<MapFastCursor>> {
    let ValueKind::Generator(src_rc) = inner_source.kind() else {
        return None;
    };
    if src_rc.kind() != pyrust_core::GeneratorKind::Iterator {
        return None;
    }
    let src_borrow = src_rc.try_borrow().ok()?;
    let inner = if let Some(frame) = src_borrow.downcast_ref::<NativeIterFrame>() {
        if !frame.is_unguarded_element_source() {
            return None;
        }
        match &frame.source {
            NativeIterSource::Indexed(seq) if seq.is_list() => MapFastInner::List {
                src_rc: Rc::clone(src_rc),
                list: seq.clone(),
            },
            NativeIterSource::Indexed(seq) if seq.as_tuple().is_some() => MapFastInner::Tuple {
                src_rc: Rc::clone(src_rc),
                tuple: seq.clone(),
            },
            _ => MapFastInner::NativeFrame {
                src_rc: Rc::clone(src_rc),
            },
        }
    } else if src_borrow.is::<RangeIter>() {
        MapFastInner::Range {
            src_rc: Rc::clone(src_rc),
        }
    } else {
        return None;
    };
    Some(Box::new(MapFastCursor {
        map_rc,
        fast,
        inner,
    }))
}

impl Interpreter {
    /// Step a `for` loop over an [`IterState::MapFast`] slot (#4147).
    ///
    /// Advances the single unguarded inner source cursor directly and invokes
    /// the hoisted 1-arg builtin fast dispatch entry when no frame-level hook
    /// (`sys.settrace` / `sys.setprofile` / `sys.monitoring`) is armed.
    ///
    /// Every `RefCell` borrow (`map_rc`, inner cursor, backing list) is
    /// released before invoking `fast`, so re-entrant `next(m)` and live list
    /// mutations observe exact CPython 3.12.3 state. A `StopIteration` raised
    /// by `fast` terminates the loop cleanly without latching `MapIter.done`.
    #[inline(never)]
    pub(crate) fn exec_for_iter_map_fast(&mut self, state: &IterState) -> Result<Option<Value>> {
        let IterState::MapFast(cursor) = state else {
            unreachable!("exec_for_iter_map_fast only called for IterState::MapFast");
        };
        if self.vm_hooks_flags & crate::interpreter::execution::VM_HOOK_FRAME_EVENTS != 0 {
            let map_rc = Rc::clone(&cursor.map_rc);
            return self.exec_for_iter_map_fast_hooked(&map_rc);
        }
        enum NextMapArg<'a> {
            Owned(Value),
            Borrowed(&'a Value),
            Exhausted,
        }
        let arg = match &cursor.inner {
            MapFastInner::List { src_rc, list } => {
                let mut src_borrow = src_rc.borrow_mut();
                let frame = src_borrow
                    .downcast_mut::<NativeIterFrame>()
                    .expect("classified native element cursor keeps its frame type");
                if frame.exhausted {
                    NextMapArg::Exhausted
                } else {
                    let pos = frame.pos;
                    match list.as_list().and_then(|items| items.get(pos).cloned()) {
                        Some(v) => {
                            frame.pos = pos + 1;
                            NextMapArg::Owned(v)
                        }
                        None => {
                            frame.latch_exhausted();
                            NextMapArg::Exhausted
                        }
                    }
                }
            }
            MapFastInner::Tuple { src_rc, tuple } => {
                let slice = tuple
                    .as_tuple()
                    .expect("classified tuple source keeps its tuple backing");
                let mut src_borrow = src_rc.borrow_mut();
                let frame = src_borrow
                    .downcast_mut::<NativeIterFrame>()
                    .expect("classified native element cursor keeps its frame type");
                if frame.exhausted {
                    NextMapArg::Exhausted
                } else {
                    let pos = frame.pos;
                    if pos < slice.len() {
                        frame.pos = pos + 1;
                        NextMapArg::Borrowed(&slice[pos])
                    } else {
                        frame.latch_exhausted();
                        NextMapArg::Exhausted
                    }
                }
            }
            MapFastInner::Range { src_rc } => match advance_range_cell(src_rc) {
                Some(v) => NextMapArg::Owned(v),
                None => NextMapArg::Exhausted,
            },
            MapFastInner::NativeFrame { src_rc } => match advance_native_element_frame(src_rc) {
                Some(v) => NextMapArg::Owned(v),
                None => NextMapArg::Exhausted,
            },
        };
        let arg_ref = match &arg {
            NextMapArg::Owned(v) => v,
            NextMapArg::Borrowed(v) => v,
            NextMapArg::Exhausted => {
                cursor
                    .map_rc
                    .borrow_mut()
                    .downcast_mut::<MapIter>()
                    .expect("classified map cursor keeps its MapIter state")
                    .done = true;
                return Ok(None);
            }
        };
        let saved = pyrust_core::take_captured_error_frames();
        match (cursor.fast)(self, std::slice::from_ref(arg_ref)) {
            Ok(v) => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                Ok(Some(v))
            }
            Err(error) if is_stop_iteration_error(&error) => {
                pyrust_core::restore_captured_error_frames(saved);
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    #[cold]
    #[inline(never)]
    fn exec_for_iter_map_fast_hooked(
        &mut self,
        map_rc: &Rc<GeneratorCell>,
    ) -> Result<Option<Value>> {
        let saved = pyrust_core::take_captured_error_frames();
        match self.step_map_iter(map_rc) {
            Ok(item) => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                Ok(item)
            }
            Err(error) if is_stop_iteration_error(&error) => {
                pyrust_core::restore_captured_error_frames(saved);
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

pub(crate) enum LiveDictViewItem {
    Item(Value),
    Pair(Value, Value),
}

pub(crate) fn live_dict_view_item(
    container: &Value,
    key: &PyKey,
    kind: pyrust_builtins::dict_views::DictViewKind,
) -> Result<LiveDictViewItem> {
    let dict = pyrust_builtins::dict_views::as_dict_rc(container)
        .ok_or_else(|| PyError::runtime("dict view lost its backing dict".to_string()))?;
    let map = dict.borrow();
    match kind {
        pyrust_builtins::dict_views::DictViewKind::Keys => {
            Ok(LiveDictViewItem::Item(key_to_value(key.clone())))
        }
        pyrust_builtins::dict_views::DictViewKind::Values => map
            .get(key)
            .cloned()
            .map(LiveDictViewItem::Item)
            .ok_or_else(|| {
                PyError::runtime("dictionary keys changed during iteration".to_string())
            }),
        pyrust_builtins::dict_views::DictViewKind::Items => map
            .get(key)
            .cloned()
            .map(|value| LiveDictViewItem::Pair(key_to_value(key.clone()), value))
            .ok_or_else(|| {
                PyError::runtime("dictionary keys changed during iteration".to_string())
            }),
    }
}

#[cfg(test)]
mod loop_cursor_classification_tests {
    use pyrust_core::{PyDict, Value};

    use super::{
        IterSrcBuf, IterState, MapIter, NativeIterFrame, RangeIter, classify_generator_loop_cursor,
        make_reversed_range_iterator, make_reversed_sequence_iterator,
    };

    #[test]
    fn native_element_and_range_iterators_classify_to_direct_cursors() {
        let list = Value::list(vec![Value::int(1), Value::int(2), Value::int(3)]);
        let forward_list_iter = Value::generator(Box::new(NativeIterFrame::indexed(
            list.clone(),
            "list_iterator",
        )));
        assert!(matches!(
            classify_generator_loop_cursor(forward_list_iter),
            IterState::NativeElementFrame(_)
        ));

        let rev_list_iter = make_reversed_sequence_iterator(&list).expect("reversed list");
        assert!(matches!(
            classify_generator_loop_cursor(rev_list_iter),
            IterState::NativeElementFrame(_)
        ));

        let range_iter = Value::generator(Box::new(RangeIter {
            cur: 0,
            stop: 10,
            step: 1,
        }));
        assert!(matches!(
            classify_generator_loop_cursor(range_iter),
            IterState::RangeCell(_)
        ));

        let rev_range_iter =
            make_reversed_range_iterator(&Value::range(0, 10, 1)).expect("reversed range");
        assert!(matches!(
            classify_generator_loop_cursor(rev_range_iter),
            IterState::RangeCell(_)
        ));
    }

    #[test]
    fn guarded_dict_and_set_iterators_stay_user_defined() {
        let dict = Value::dict(PyDict::default());
        let dict_iter = Value::generator(Box::new(NativeIterFrame::live_keys(
            dict.clone(),
            0,
            "dict_keyiterator",
        )));
        assert!(matches!(
            classify_generator_loop_cursor(dict_iter),
            IterState::UserDefined(_)
        ));

        let rev_dict_iter = Value::generator(Box::new(NativeIterFrame::reverse_dict(
            dict,
            0,
            "dict_reversekeyiterator",
        )));
        assert!(matches!(
            classify_generator_loop_cursor(rev_dict_iter),
            IterState::UserDefined(_)
        ));
    }

    #[test]
    fn single_source_fast_map_classifies_to_map_fast() {
        let list = Value::list(vec![Value::int(-1), Value::int(2)]);
        let list_iter = Value::generator(Box::new(NativeIterFrame::indexed(
            list.clone(),
            "list_iterator",
        )));
        let mut sources = IterSrcBuf::new();
        sources.push(list_iter);
        let map_list = Value::generator(Box::new(MapIter::new(
            Value::builtin_function("abs"),
            sources,
        )));
        assert!(matches!(
            classify_generator_loop_cursor(map_list),
            IterState::MapFast(_)
        ));

        let range_iter = Value::generator(Box::new(RangeIter {
            cur: -3,
            stop: 3,
            step: 1,
        }));
        let mut range_sources = IterSrcBuf::new();
        range_sources.push(range_iter);
        let map_range = Value::generator(Box::new(MapIter::new(
            Value::builtin_function("abs"),
            range_sources,
        )));
        assert!(matches!(
            classify_generator_loop_cursor(map_range),
            IterState::MapFast(_)
        ));

        // Exhausted map stays UserDefined.
        let mut done_sources = IterSrcBuf::new();
        done_sources.push(Value::generator(Box::new(NativeIterFrame::indexed(
            list,
            "list_iterator",
        ))));
        let mut done_map = MapIter::new(Value::builtin_function("abs"), done_sources);
        done_map.done = true;
        assert!(matches!(
            classify_generator_loop_cursor(Value::generator(Box::new(done_map))),
            IterState::UserDefined(_)
        ));
    }
}

#[cfg(test)]
mod native_step_tests {
    use pyrust_core::{NativeLoopStep, PyDict, PyKey, Value};

    use super::{IterState, NativeStepCursor, advance_native_step};
    use crate::interpreter::Interpreter;

    fn run(interp: &mut Interpreter, globals: &Value, source: &str) {
        interp
            .exec_source(source, Some(globals.clone()), None)
            .unwrap_or_else(|e| panic!("Python setup failed: {e:?}\n{source}"));
    }

    fn global(globals: &Value, name: &str) -> Value {
        globals
            .dict_with(|d| d.get(&PyKey::str_from(name)).cloned())
            .flatten()
            .unwrap_or_else(|| panic!("{name} in globals"))
    }

    fn native_cursor(interp: &mut Interpreter, iterator: Value) -> Box<NativeStepCursor> {
        match interp.make_loop_iter_state(iterator).expect("loop state") {
            IterState::NativeStep(cursor) => cursor,
            _ => panic!("array iterator must take the native step lane"),
        }
    }

    fn step_int(cursor: &mut NativeStepCursor) -> Option<i64> {
        match advance_native_step(cursor) {
            NativeLoopStep::Item(value) => Some(value.as_int().expect("int item")),
            NativeLoopStep::Exhausted => None,
            NativeLoopStep::Error(error) => panic!("unexpected error {error:?}"),
            NativeLoopStep::Fallback => panic!("unexpected fallback"),
        }
    }

    #[test]
    fn array_loops_step_the_cursor_inside_the_iterator() {
        let mut interp = Interpreter::default();
        let globals = Value::dict(PyDict::default());
        run(
            &mut interp,
            &globals,
            "import array\na = array.array('i', [1, 2, 3])\nit = iter(a)\n",
        );
        // `for x in a` and `for x in iter(a)` both classify to the lane.
        let array = global(&globals, "a");
        assert!(matches!(
            interp.make_loop_iter_state(array).expect("loop state"),
            IterState::NativeStep(_)
        ));
        let mut cursor = native_cursor(&mut interp, global(&globals, "it"));
        assert_eq!(step_int(&mut cursor), Some(1));
        // The position is the iterator's own (#3675).
        run(&mut interp, &globals, "assert next(it) == 2\n");
        assert_eq!(step_int(&mut cursor), Some(3));
        run(&mut interp, &globals, "a.append(4)\n");
        assert_eq!(step_int(&mut cursor), Some(4));
        assert_eq!(step_int(&mut cursor), None);
        // Exhaustion released the array for good.
        run(
            &mut interp,
            &globals,
            "a.append(5)\nassert list(it) == []\nassert it.__reduce__()[1] == ((),)\n",
        );
        assert_eq!(step_int(&mut cursor), None);
    }

    #[test]
    fn unrelated_class_mutation_revalidates_the_stamp() {
        let mut interp = Interpreter::default();
        let globals = Value::dict(PyDict::default());
        run(
            &mut interp,
            &globals,
            "import array\nclass C:\n    pass\nit = iter(array.array('b', [7, 8]))\n",
        );
        let mut cursor = native_cursor(&mut interp, global(&globals, "it"));
        let epoch = cursor.epoch;
        run(&mut interp, &globals, "C.x = 1\n");
        assert_eq!(step_int(&mut cursor), Some(7));
        assert_ne!(cursor.epoch, epoch, "the stale stamp was refreshed");
        assert_eq!(step_int(&mut cursor), Some(8));
    }

    #[test]
    fn consumer_drivers_defer_to_a_replaced_next() {
        // `sum()` (for_each_native_step) and `list()` (collect_iterator) run
        // the same guarded step: a `__next__` replaced from `__add__` mid-sum
        // takes over from the very next element, as the per-element generic
        // protocol did. CPython rejects the store, so this is pyrust-only.
        let mut interp = Interpreter::default();
        let globals = Value::dict(PyDict::default());
        run(
            &mut interp,
            &globals,
            concat!(
                "import array\n",
                "a = array.array('i', [1, 2, 3, 4])\n",
                "T = type(iter(a))\n",
                "native = T.__next__\n",
                "class Acc:\n",
                "    def __init__(self):\n",
                "        self.seen = []\n",
                "    def __add__(self, x):\n",
                "        self.seen.append(x)\n",
                "        if x == 1:\n",
                "            T.__next__ = lambda self: native(self) * 10\n",
                "        return self\n",
                "try:\n",
                "    acc = sum(iter(a), Acc())\n",
                "    assert acc.seen == [1, 20, 30, 40], acc.seen\n",
                "    assert list(iter(a)) == [10, 20, 30, 40]\n",
                "    assert tuple(iter(a)) == (10, 20, 30, 40)\n",
                "finally:\n",
                "    T.__next__ = native\n",
                "assert sum(iter(a)) == 10 and list(iter(a)) == [1, 2, 3, 4]\n",
            ),
        );
    }

    #[test]
    fn replaced_next_bows_out_without_consuming() {
        let mut interp = Interpreter::default();
        let globals = Value::dict(PyDict::default());
        run(
            &mut interp,
            &globals,
            "import array\nit = iter(array.array('i', [1, 2, 3]))\nT = type(it)\nnative = T.__next__\n",
        );
        let mut cursor = native_cursor(&mut interp, global(&globals, "it"));
        assert_eq!(step_int(&mut cursor), Some(1));
        // pyrust's hidden class accepts the store CPython rejects; the lane
        // must then defer to whatever `__next__` now resolves to.
        run(&mut interp, &globals, "T.__next__ = lambda self: 42\n");
        assert!(matches!(
            advance_native_step(&mut cursor),
            NativeLoopStep::Fallback
        ));
        run(
            &mut interp,
            &globals,
            "assert next(it) == 42\nT.__next__ = native\nassert next(it) == 2\n",
        );
        // Restoring the native method re-admits the lane on revalidation.
        assert_eq!(step_int(&mut cursor), Some(3));
        assert_eq!(step_int(&mut cursor), None);
    }

    #[test]
    fn short_iter_identity_dunder_iter_fast_path_and_guards() {
        let mut interp = Interpreter::default();
        let globals = Value::dict(PyDict::default());
        run(
            &mut interp,
            &globals,
            concat!(
                "class ShortIter:\n",
                "    def __init__(self, n):\n",
                "        self.i = 0\n",
                "        self.n = n\n",
                "    def __iter__(self):\n",
                "        return self\n",
                "    def __next__(self):\n",
                "        if self.i >= self.n:\n",
                "            raise StopIteration\n",
                "        v = self.i\n",
                "        self.i += 1\n",
                "        return v\n",
                "class NonIter:\n",
                "    def __iter__(self):\n",
                "        return self\n",
                "class CustomIter:\n",
                "    def __iter__(self):\n",
                "        return iter([1, 2])\n",
                "    def __next__(self):\n",
                "        raise StopIteration\n",
                "s = ShortIter(2)\n",
                "ni = NonIter()\n",
                "ci = CustomIter()\n",
            ),
        );
        let short_cls = global(&globals, "ShortIter");
        let iter_fn = match short_cls.kind() {
            pyrust_core::ValueKind::PyClass(cls) => cls
                .borrow()
                .attrs
                .get("__iter__")
                .cloned()
                .expect("ShortIter.__iter__"),
            _ => panic!("ShortIter must be a class"),
        };
        assert!(super::is_plain_identity_iter_fn(&iter_fn));

        let custom_cls = global(&globals, "CustomIter");
        let custom_iter_fn = match custom_cls.kind() {
            pyrust_core::ValueKind::PyClass(cls) => cls
                .borrow()
                .attrs
                .get("__iter__")
                .cloned()
                .expect("CustomIter.__iter__"),
            _ => panic!("CustomIter must be a class"),
        };
        assert!(!super::is_plain_identity_iter_fn(&custom_iter_fn));

        // Fast path produces IterState::UserDefined directly for ShortIter.
        assert!(matches!(
            interp
                .make_loop_iter_state(global(&globals, "s"))
                .expect("ShortIter loop state"),
            IterState::UserDefined(_)
        ));
        // Missing __next__ must NOT take fast path and must raise TypeError.
        assert!(interp.make_loop_iter_state(global(&globals, "ni")).is_err());
        // Custom __iter__ returning list_iterator must still execute and classify.
        assert!(matches!(
            interp
                .make_loop_iter_state(global(&globals, "ci"))
                .expect("CustomIter loop state"),
            IterState::NativeElementFrame(_)
        ));
    }
}
