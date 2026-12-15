impl Value {
    // ── Container, function, class, and opaque object constructors ───────────

    /// Construct a heap-tuple Value from an existing `Rc<TupleInner>` — used when
    /// multiple Values must share the same immutable backing (cloning).  Consumes
    /// one strong-count reference from `rc`; the matching drop happens in
    /// `Drop for Value` when `TAG_TUPLE` is observed (#2268).
    unsafe fn tuple_from_rc(rc: Rc<TupleInner>) -> Self {
        let raw = Rc::into_raw(rc);
        Value::from_bits(encode_nanbox_heap_pointer(TAG_TUPLE_BITS, raw))
    }

    /// Construct a new `list` Value.  Storage is an `Rc<ListInner>` so that
    /// `Value::clone` shares the backing — matching Python's reference
    /// semantics for mutable containers (#305). Reuses a parked `ListInner`
    /// shell (and, when `v` has zero capacity, its small retained `Vec`
    /// buffer) from `POOL_LIST` (#4146).
    pub fn list(v: Vec<Value>) -> Self {
        let inner = match crate::pool::pool_list_take() {
            Some(mut inner) => {
                let slot = Rc::get_mut(&mut inner).expect("recycled list is uniquely owned");
                slot.obj_id = next_obj_id();
                if v.capacity() != 0 {
                    *slot.items.get_mut() = v;
                }
                inner
            }
            None => Rc::new(ListInner {
                items: RefCell::new(v),
                obj_id: next_obj_id(),
                gc: GcLink::new(),
            }),
        };
        gc_track(&inner);
        unsafe { Self::list_from_rc(inner) }
    }

    /// Construct a new empty `list` Value, reusing a parked `Rc<ListInner>`
    /// shell and its small retained `Vec` buffer from `POOL_LIST` (#4146).
    #[inline]
    pub fn list_empty() -> Self {
        Self::list(Vec::new())
    }

    /// Construct a new `list` Value with at least `capacity` element slots and
    /// populate it through `fill`, reusing a parked `Rc<ListInner>` shell and
    /// its retained `Vec` buffer from `POOL_LIST` when available (#4146).
    ///
    /// Registers with the cyclic GC only after `fill` succeeds, so an `Err`
    /// from `fill` drops the partial list cleanly without tracking it.
    #[inline]
    pub fn list_with_capacity<E>(
        capacity: usize,
        fill: impl FnOnce(&mut Vec<Value>) -> std::result::Result<(), E>,
    ) -> std::result::Result<Self, E> {
        let mut inner = match crate::pool::pool_list_take() {
            Some(mut inner) => {
                let slot = Rc::get_mut(&mut inner).expect("recycled list is uniquely owned");
                slot.obj_id = next_obj_id();
                let items = slot.items.get_mut();
                if items.capacity() < capacity {
                    items.reserve(capacity);
                }
                inner
            }
            None => Rc::new(ListInner {
                items: RefCell::new(Vec::with_capacity(capacity)),
                obj_id: next_obj_id(),
                gc: GcLink::new(),
            }),
        };
        let items = Rc::get_mut(&mut inner)
            .expect("fresh list is uniquely owned")
            .items
            .get_mut();
        fill(items)?;
        gc_track(&inner);
        Ok(unsafe { Self::list_from_rc(inner) })
    }

    /// Infallible variant of [`Self::list_with_capacity`] (#4146).
    #[inline]
    pub fn list_build_with(capacity: usize, fill: impl FnOnce(&mut Vec<Value>)) -> Self {
        match Self::list_with_capacity::<std::convert::Infallible>(capacity, |items| {
            fill(items);
            Ok(())
        }) {
            Ok(list) => list,
            Err(never) => match never {},
        }
    }

    /// Construct a list Value from an existing `Rc<ListInner>` — used when
    /// multiple Values must share the same backing list (e.g. cloning).
    /// Caller is responsible for incrementing the strong count *before*
    /// calling this if they want a logical alias rather than a move.
    ///
    /// SAFETY: consumes one strong-count reference from `rc`.  The matching
    /// drop happens in `Drop for Value` when `TAG_LIST` is observed.
    unsafe fn list_from_rc(rc: Rc<ListInner>) -> Self {
        let raw = Rc::into_raw(rc);
        Value::from_bits(encode_nanbox_heap_pointer(TAG_LIST_BITS, raw))
    }

    pub fn tuple(mut v: Vec<Value>) -> Self {
        // Small-tuple fast path (#281): route 1- to 3-element tuples through
        // `Opaque::SmallTuple1/2/3` so the backing `Vec<Value>` heap allocation
        // is avoided.  These shapes dominate hot sites (`dict.items()`,
        // `enumerate()`, `divmod()`, `str.partition()`, exception `args`, …).
        match v.len() {
            0 => {
                // Empty tuple: share one immutable singleton, so `() is ()` is
                // True (CPython parity, where `()` is a singleton) and an empty
                // `*args` collection costs no allocation.
                EMPTY_TUPLE.with(|t| t.clone())
            }
            1 => {
                let a = v.pop().unwrap();
                Value::opaque(Opaque::SmallTuple1 {
                    items: [a],
                    obj_id: next_obj_id(),
                })
            }
            2 => {
                let b = v.pop().unwrap();
                let a = v.pop().unwrap();
                Value::opaque(Opaque::SmallTuple2 {
                    items: [a, b],
                    obj_id: next_obj_id(),
                })
            }
            3 => {
                let c = v.pop().unwrap();
                let b = v.pop().unwrap();
                let a = v.pop().unwrap();
                Value::opaque(Opaque::SmallTuple3 {
                    items: [a, b, c],
                    obj_id: next_obj_id(),
                })
            }
            _ => {
                let inner = Rc::new(TupleInner {
                    items: v,
                    obj_id: next_obj_id(),
                });
                unsafe { Self::tuple_from_rc(inner) }
            }
        }
    }

    /// Build a 2-tuple from owned items without an intermediate `Vec`
    /// (same inline `SmallTuple2` representation as [`Value::tuple`]).
    #[inline]
    pub fn tuple_pair(a: Value, b: Value) -> Self {
        Value::opaque(Opaque::SmallTuple2 {
            items: [a, b],
            obj_id: next_obj_id(),
        })
    }

    /// Overwrite `self` with the 2-tuple `(first, second)`, reusing the
    /// existing `Opaque::SmallTuple2` slot in place when `self` is its sole
    /// owner (`strong == 1 && weak == 1`).
    ///
    /// Mirrors CPython's `dictiter_iternextitem` / `zip_next` / `enum_next`
    /// tuple reuse: when no other reference to the previous pair survives
    /// across loop iterations (e.g., `for kv in d.items(): ...`), updating
    /// `items` in place avoids `OpaqueSlot` pool traffic and `next_obj_id`
    /// increments while dropping the replaced elements normally. Python permits
    /// objects with non-overlapping lifetimes to share an `id()`.
    #[inline]
    pub fn store_tuple_pair(&mut self, first: Value, second: Value) {
        if top16(self.0) == TAG_OPAQUE {
            // SAFETY: `self` is a live `TAG_OPAQUE` value; `opaque_slot_ptr`
            // returns its live `OpaqueSlot`.
            let slot_ptr = unsafe { self.opaque_slot_ptr() };
            // SAFETY: Single-threaded runtime; `strong == 1 && weak == 1`
            // proves `self` is the sole handle to this `OpaqueSlot`, so
            // mutating its `SmallTuple2` payload in place cannot alias any
            // other reference.
            let unique = unsafe { (*slot_ptr).strong.get() == 1 && (*slot_ptr).weak.get() == 1 };
            if unique {
                let opaque =
                    unsafe { &mut *std::ptr::addr_of_mut!((*slot_ptr).value).cast::<Opaque>() };
                if let Opaque::SmallTuple2 { items, .. } = opaque {
                    let old_first = std::mem::replace(&mut items[0], first);
                    let old_second = std::mem::replace(&mut items[1], second);
                    drop(old_first);
                    drop(old_second);
                    return;
                }
            }
        }
        self.store_tuple_pair_alloc(first, second);
    }

    #[cold]
    #[inline(never)]
    fn store_tuple_pair_alloc(&mut self, first: Value, second: Value) {
        *self = Value::tuple_pair(first, second);
    }

    /// Build a 3-tuple from owned items without an intermediate `Vec`
    /// (same inline `SmallTuple3` representation as [`Value::tuple`]).
    #[inline]
    pub fn tuple_triple(a: Value, b: Value, c: Value) -> Self {
        Value::opaque(Opaque::SmallTuple3 {
            items: [a, b, c],
            obj_id: next_obj_id(),
        })
    }

    /// Build a tuple by cloning `items`, without the intermediate `Vec` that
    /// [`Value::tuple`] needs for the empty and 1- to 3-element shapes
    /// (#3422): those go straight to the shared empty singleton or the inline
    /// `SmallTuple1/2/3` representation.  Used to pack a callee's `*args`.
    pub fn tuple_from_slice(items: &[Value]) -> Self {
        match items {
            [] => EMPTY_TUPLE.with(|t| t.clone()),
            [a] => Value::opaque(Opaque::SmallTuple1 {
                items: [a.clone()],
                obj_id: next_obj_id(),
            }),
            [a, b] => Value::opaque(Opaque::SmallTuple2 {
                items: [a.clone(), b.clone()],
                obj_id: next_obj_id(),
            }),
            [a, b, c] => Value::opaque(Opaque::SmallTuple3 {
                items: [a.clone(), b.clone(), c.clone()],
                obj_id: next_obj_id(),
            }),
            _ => Value::tuple(items.to_vec()),
        }
    }

    /// Build a dict presized like [`PyDict::with_capacity_and_known_key_kind`]
    /// and populate it through `fill`, reusing a recycled body (and its entry
    /// storage) when one is parked on this thread (#3589). The dict is not yet
    /// visible to any observer, so `fill` mutates it without mutation tracking.
    /// An `Err` from `fill` drops the partial dict. The body is registered
    /// with the GC only after `fill` succeeds: a recycled body was untracked
    /// when it was parked, and both `Rc::get_mut` calls need the body
    /// uniquely owned.
    #[inline]
    pub fn dict_presized_with<E>(
        capacity: usize,
        unicode_only: bool,
        fill: impl FnOnce(&mut PyDict) -> std::result::Result<(), E>,
    ) -> std::result::Result<Self, E> {
        let mut body = match pool_dict_take() {
            Some(mut body) => {
                Rc::get_mut(&mut body)
                    .expect("recycled dict body is uniquely owned")
                    .get_mut()
                    .reinit_with_known_key_kind(capacity, unicode_only);
                body
            }
            None => Rc::new(RefCell::new(PyDict::with_capacity_and_known_key_kind(
                capacity,
                Default::default(),
                unicode_only,
            ))),
        };
        let dict = Rc::get_mut(&mut body)
            .expect("fresh dict body is uniquely owned")
            .get_mut();
        fill(dict)?;
        debug_assert!(!dict.gc.is_tracked());
        if dict.gc.is_pending_track() {
            dict.gc.clear_pending_to_untracked();
            gc_track(&body);
        } else {
            gc_note_untracked_alloc(&dict.gc);
        }
        Ok(Value::opaque(Opaque::Dict(body)))
    }

    /// Build a dict from compile-time constant string keys with precomputed
    /// [`PyKeyHasher`] hashes and a parallel slice of already-validated values.
    ///
    /// Reuses a parked body from `POOL_DICT` when available, skips runtime key
    /// hashing and per-key metadata/Unicode-kind checks, and checks GC
    /// trackability on values only (`str` keys are never GC-trackable).
    #[inline]
    pub fn dict_const_str_keys(
        keys: &[(Value, u64)],
        values: &[Value],
        all_distinct: bool,
    ) -> Self {
        debug_assert_eq!(keys.len(), values.len());
        debug_assert!(!keys.is_empty());
        let n = keys.len();
        let mut body = match pool_dict_take() {
            Some(body) => body,
            None => Rc::new(RefCell::new(PyDict::with_capacity_and_hasher(
                n,
                PyKeyHasher,
            ))),
        };
        let dict = Rc::get_mut(&mut body)
            .expect("fresh dict body is uniquely owned")
            .get_mut();
        let needs_gc_track = if all_distinct {
            dict.fill_distinct_prehashed_str_keys(keys, values)
        } else {
            dict.fill_prehashed_str_keys(keys, values)
        };
        debug_assert!(!dict.gc.is_tracked());
        if needs_gc_track {
            gc_track(&body);
        } else {
            gc_note_untracked_alloc(&dict.gc);
        }
        Value::opaque(Opaque::Dict(body))
    }

    /// Build an empty `dict`, reusing a parked body from `POOL_DICT` when
    /// available. Recycled bodies already hold clean empty-dict `Unicode`
    /// metadata, skipping `reinit_with_known_key_kind`.
    #[inline]
    pub fn dict_empty_pooled() -> Self {
        let mut body = match pool_dict_take() {
            Some(body) => body,
            None => Rc::new(RefCell::new(PyDict::default())),
        };
        let dict = Rc::get_mut(&mut body)
            .expect("fresh dict body is uniquely owned")
            .get_mut();
        debug_assert!(dict.is_empty());
        debug_assert!(!dict.gc.is_tracked());
        gc_note_untracked_alloc(&dict.gc);
        Value::opaque(Opaque::Dict(body))
    }

    /// Build a `dict` from a flat `[k0, v0, k1, v1, ...]` slice where every
    /// key has been verified to be an inline exact `int` and no value is unset.
    #[inline]
    pub fn dict_from_inline_int_pairs(pairs: &[Value]) -> Self {
        debug_assert!(pairs.len().is_multiple_of(2) && !pairs.is_empty());
        let n = pairs.len() / 2;
        let mut body = match pool_dict_take() {
            Some(body) => body,
            None => Rc::new(RefCell::new(PyDict::with_capacity_and_hasher(
                n,
                PyKeyHasher,
            ))),
        };
        let dict = Rc::get_mut(&mut body)
            .expect("fresh dict body is uniquely owned")
            .get_mut();
        let needs_gc_track = dict.fill_inline_int_pairs(pairs);
        debug_assert!(!dict.gc.is_tracked());
        if needs_gc_track {
            gc_track(&body);
        } else {
            gc_note_untracked_alloc(&dict.gc);
        }
        Value::opaque(Opaque::Dict(body))
    }

    pub fn dict(d: PyDict) -> Self {
        if d.gc.needs_atomic_check() {
            gc_note_untracked_alloc(&d.gc);
            return Value::opaque(Opaque::Dict(Rc::new(RefCell::new(d))));
        }
        if d.gc.is_untracked_pending_track() {
            d.gc.clear_pending_to_untracked();
        }
        let body = Rc::new(RefCell::new(d));
        gc_track(&body);
        Value::opaque(Opaque::Dict(body))
    }

    /// Construct a dictionary value that aliases an existing backing map.
    ///
    /// Dictionary views keep only this shared backing cell. Runtime protocols
    /// that must perform callback-safe live lookup can temporarily recover a
    /// normal `Value` without cloning and detaching the mapping.
    pub fn dict_shared(d: Rc<RefCell<PyDict>>) -> Self {
        Value::opaque(Opaque::Dict(d))
    }

    pub fn set(s: PySet) -> Self {
        let inner = Rc::new(SetInner {
            items: RefCell::new(s),
            obj_id: next_obj_id(),
            mutation_state_memo: MutationStateMemo::default(),
            gc: GcLink::new(),
        });
        gc_track(&inner);
        Value::opaque(Opaque::Set(inner))
    }

    pub fn set_shared(s: Rc<SetInner>) -> Self {
        Value::opaque(Opaque::Set(s))
    }

    pub fn bytes(b: Vec<u8>) -> Self {
        Value::opaque(Opaque::Bytes(Rc::new(b)))
    }

    pub fn complex(re: f64, im: f64) -> Self {
        Value::opaque(Opaque::Complex(re, im))
    }

    /// Construct a generic built-in object dispatched through the installed
    /// [`BuiltinTypeOps`] table.  `ops` must outlive the program (typically
    /// `&'static`); `state` is owned heap state of any concrete type.
    pub fn builtin_object(ops: &'static dyn BuiltinTypeOps, state: Box<dyn Any>) -> Self {
        Value::opaque(Opaque::BuiltinObject {
            ops,
            state: Rc::new(RefCell::new(state)),
        })
    }

    /// Construct a generic built-in object that shares state with an existing
    /// `BuiltinState` cell.  Used when multiple Values must reference the
    /// same underlying mutable state.
    pub fn builtin_object_shared(ops: &'static dyn BuiltinTypeOps, state: BuiltinState) -> Self {
        Value::opaque(Opaque::BuiltinObject { ops, state })
    }

    pub fn range(start: i64, stop: i64, step: i64) -> Self {
        Value::opaque(Opaque::Range { start, stop, step })
    }

    /// Construct a `range` from arbitrary-precision bounds (#2118).  When all
    /// three bounds fit in `i64` this collapses to the cheap i64-backed
    /// [`Self::range`]; otherwise it produces a [`Opaque::BigRange`].  This keeps
    /// the common small-range path unchanged (no `BigRange` allocation, no extra
    /// match arms exercised) and only pays for `BigInt` storage when needed.
    pub fn range_big(start: BigInt, stop: BigInt, step: BigInt) -> Self {
        match (start.to_i64(), stop.to_i64(), step.to_i64()) {
            (Some(s), Some(e), Some(st)) => Value::range(s, e, st),
            _ => Value::opaque(Opaque::BigRange(Rc::new(BigRangeData {
                start,
                stop,
                step,
            }))),
        }
    }

    pub fn user_function(f: Rc<UserFunction>) -> Self {
        Value::opaque(Opaque::UserFunction(f))
    }

    /// Construct a built-in function value.  Stored as a `UserFunction` with
    /// `kind = Builtin(name)` so the function machinery is unified (one Opaque
    /// variant for both user and built-in functions).  The per-name
    /// `UserFunction` stub is interned in a thread-local cache so repeated
    /// calls don't reallocate it — equivalent in cost to the previous
    /// single-pointer payload.
    fn interned_builtin_function_rc(name: &'static str) -> Rc<UserFunction> {
        BUILTIN_FN_CACHE.with(|c| {
            if let Some(f) = c.borrow().get(name) {
                return Rc::clone(f);
            }
            let f = Rc::new(UserFunction {
                id: next_fn_id(),
                kind: UserFunctionKind::Builtin(name),
                cold_meta: Rc::new(FnColdMeta::empty(name, name)),
                name_overrides: RefCell::new(None),
                // Unset means the interpreter-owned registry supplies the
                // declaring module. An explicit deletion stores None.
                module: RefCell::new(Value::unset()),
                doc: RefCell::new(Value::none()),
                attrs: RefCell::new(None),
                annotations: RefCell::new(UserFunctionAnnotations::Empty),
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
                gc: GcLink::new(),
                precompiled_code: None,
                wrapped_func: None,
            });
            c.borrow_mut().insert(name, Rc::clone(&f));
            f
        })
    }

    pub fn builtin_function(name: &'static str) -> Self {
        Value::opaque(Opaque::UserFunction(Self::interned_builtin_function_rc(
            name,
        )))
    }

    /// Construct a distinct builtin callable object with the same immutable
    /// name-based dispatcher as the interned template. Immutable empty
    /// tables/environment are Rc-shared with the template; mutable state
    /// starts fresh.
    pub fn fresh_builtin_function(name: &'static str) -> Self {
        let template = Self::interned_builtin_function_rc(name);
        let function = Rc::new(UserFunction {
            id: next_fn_id(),
            kind: template.kind,
            cold_meta: Rc::clone(&template.cold_meta),
            name_overrides: RefCell::new(None),
            module: RefCell::new(Value::unset()),
            doc: RefCell::new(Value::none()),
            attrs: RefCell::new(None),
            annotations: RefCell::new(UserFunctionAnnotations::Empty),
            defaults_override: RefCell::new(None),
            params: template.params.clone(),
            param_binds: Rc::clone(&template.param_binds),
            memo_positional_parameter_count: template.memo_positional_parameter_count,
            trampoline_arity: std::cell::Cell::new(UserFunction::TRAMPOLINE_INELIGIBLE),
            self_bind: template.self_bind,
            env: Rc::clone(&template.env),
            closure_cells: smallvec::SmallVec::new(),
            is_memo_pure: std::cell::Cell::new(false),
            iterable_coroutine: std::cell::Cell::new(false),
            code_rebound: std::cell::Cell::new(false),
            gc: GcLink::new(),
            precompiled_code: None,
            wrapped_func: None,
        });
        Value::opaque(Opaque::UserFunction(function))
    }

    pub fn py_class(c: Rc<RefCell<PyClass>>) -> Self {
        Value::opaque(Opaque::PyClass(c))
    }

    pub fn py_instance(i: Rc<RefCell<PyInstance>>) -> Self {
        Value::opaque(Opaque::PyInstance(i))
    }

    /// Allocate a GC-tracked plain `PyInstance` (`aux == None`), reusing a
    /// parked shell (and its small `entries` buffer) from
    /// `POOL_INSTANCE_PLAIN` when available (#4146). Returns the `Value` and
    /// whether the allocation made an automatic GC collection due.
    #[inline]
    pub fn py_instance_plain_tracked(class: Rc<RefCell<PyClass>>) -> (Self, bool) {
        let instance = match crate::pool::pool_instance_take_plain() {
            Some(mut rc) => {
                let inst = Rc::get_mut(&mut rc)
                    .expect("recycled plain instance is uniquely owned")
                    .get_mut();
                inst.class = class;
                rc
            }
            None => Rc::new(RefCell::new(PyInstance {
                class,
                attrs: InstanceAttrs::new(),
            })),
        };
        let pending = crate::gc_registry::gc_track_returns_pending(&instance);
        (Value::py_instance(instance), pending)
    }

    /// Allocate a GC-tracked `PyInstance` with a pre-attached zero-slot `aux`
    /// block (for `__slots__` classes), reusing a parked shell from
    /// `POOL_INSTANCE_AUX` when available (#4146).
    #[inline]
    pub fn py_instance_aux_tracked(class: Rc<RefCell<PyClass>>) -> (Self, bool) {
        let instance = match crate::pool::pool_instance_take_aux() {
            Some(mut rc) => {
                let inst = Rc::get_mut(&mut rc)
                    .expect("recycled aux instance is uniquely owned")
                    .get_mut();
                inst.class = class;
                rc
            }
            None => Rc::new(RefCell::new(PyInstance {
                class,
                attrs: InstanceAttrs::with_empty_aux(),
            })),
        };
        let pending = crate::gc_registry::gc_track_returns_pending(&instance);
        (Value::py_instance(instance), pending)
    }

    /// Allocate an untracked `PyInstance` carrying an inline native-state
    /// payload (e.g. `datetime.date`, `datetime.datetime`, `re.Pattern`),
    /// reusing a parked shell from `POOL_INSTANCE_AUX` when available (#4146).
    #[inline]
    pub fn py_instance_native_state_inline(
        class: Rc<RefCell<PyClass>>,
        state: Rc<RefCell<dyn Any>>,
    ) -> Self {
        let instance = match crate::pool::pool_instance_take_aux() {
            Some(mut rc) => {
                let inst = Rc::get_mut(&mut rc)
                    .expect("recycled aux instance is uniquely owned")
                    .get_mut();
                inst.class = class;
                inst.attrs.init_recycled_aux_native_state_inline(state);
                rc
            }
            None => Rc::new(RefCell::new(PyInstance {
                class,
                attrs: InstanceAttrs::from_native_state_inline(state),
            })),
        };
        Value::py_instance(instance)
    }

    /// Allocate a GC-tracked `BaseException`-layout `PyInstance` (`args`,
    /// `__traceback__ = None`), reusing a pre-keyed shell from
    /// `POOL_INSTANCE_EXC` when available (#4146).
    #[inline]
    pub fn py_instance_exc_base_tracked(
        class: Rc<RefCell<PyClass>>,
        args_key: &Rc<str>,
        tb_key: &Rc<str>,
        args: Value,
        min_slot_cap: usize,
    ) -> (Self, bool) {
        let instance = match crate::pool::pool_instance_take_exc() {
            Some(mut rc) => {
                let inst = Rc::get_mut(&mut rc)
                    .expect("recycled exc instance is uniquely owned")
                    .get_mut();
                inst.class = class;
                inst.attrs
                    .init_recycled_exc_base(args_key, tb_key, args, min_slot_cap);
                rc
            }
            None => Rc::new(RefCell::new(PyInstance {
                class,
                attrs: InstanceAttrs::from_native_slots(
                    [
                        (Rc::clone(args_key), args),
                        (Rc::clone(tb_key), Value::none()),
                    ],
                    min_slot_cap,
                ),
            })),
        };
        let pending = crate::gc_registry::gc_track_returns_pending(&instance);
        (Value::py_instance(instance), pending)
    }

    /// Allocate a GC-tracked `StopIteration`-layout `PyInstance` (`args`,
    /// `__traceback__ = None`, `value`), reusing a pre-keyed shell from
    /// `POOL_INSTANCE_EXC` when available (#4146).
    #[inline]
    pub fn py_instance_exc_stop_iter_tracked(
        class: Rc<RefCell<PyClass>>,
        args_key: &Rc<str>,
        tb_key: &Rc<str>,
        value_key: &Rc<str>,
        args: Value,
        value: Value,
    ) -> (Self, bool) {
        let instance = match crate::pool::pool_instance_take_exc() {
            Some(mut rc) => {
                let inst = Rc::get_mut(&mut rc)
                    .expect("recycled exc instance is uniquely owned")
                    .get_mut();
                inst.class = class;
                inst.attrs
                    .init_recycled_exc_stop_iter(args_key, tb_key, value_key, args, value);
                rc
            }
            None => Rc::new(RefCell::new(PyInstance {
                class,
                attrs: InstanceAttrs::from_native_slots(
                    [
                        (Rc::clone(args_key), args),
                        (Rc::clone(tb_key), Value::none()),
                        (Rc::clone(value_key), value),
                    ],
                    3,
                ),
            })),
        };
        let pending = crate::gc_registry::gc_track_returns_pending(&instance);
        (Value::py_instance(instance), pending)
    }

    pub fn py_module(m: Rc<RefCell<PyModule>>) -> Self {
        Value::opaque(Opaque::PyModule(m))
    }

    pub fn bound_method(function: Rc<UserFunction>, receiver: Rc<RefCell<PyInstance>>) -> Self {
        Value::opaque(Opaque::BoundMethod {
            function,
            receiver,
            obj_id: next_obj_id(),
        })
    }

    /// Wrap a function with a different `UserFunctionKind` tag.  Used by
    /// `@classmethod` / `@staticmethod`: produces a new UserFunction that
    /// shares everything but the kind tag.
    ///
    /// The wrapped function reuses the **original** `id` so the fn_cache and
    /// any other id-keyed caches share a single entry between the decorated
    /// and undecorated forms.  The function body and `is_memo_pure` flag are
    /// identical (the kind tag only affects attribute-lookup-time binding,
    /// not execution), so cache hits across forms are correct.  See #303.
    pub fn with_function_kind(f: Rc<UserFunction>, kind: UserFunctionKind) -> Self {
        // Fast path: kind already matches and is not a wrapper kind — reuse the Rc
        // directly.  Wrapper kinds (StaticMethod/ClassMethod) must always produce a
        // new Rc so that `staticmethod(sm)` gives a fresh object distinct from `sm`
        // (matching CPython identity semantics where each `staticmethod(x)` call
        // returns a new object regardless of whether `x` is already a staticmethod).
        let is_wrapper_kind = matches!(
            kind,
            UserFunctionKind::StaticMethod | UserFunctionKind::ClassMethod
        );
        if f.kind == kind && !is_wrapper_kind {
            return Value::opaque(Opaque::UserFunction(f));
        }
        // When wrapping as staticmethod/classmethod, record `f` directly so
        // `sm.__func__` returns the exact same Rc that was passed in, preserving
        // object identity (`sm.__func__ is f`).
        let wrapped_func = if is_wrapper_kind {
            Some(Rc::clone(&f))
        } else {
            None
        };
        let new_fn = UserFunction {
            id: f.id,
            kind,
            cold_meta: Rc::clone(&f.cold_meta),
            name_overrides: RefCell::new(f.name_overrides.borrow().clone()),
            module: RefCell::new(f.module.borrow().clone()),
            doc: RefCell::new(f.doc.borrow().clone()),
            // A staticmethod / classmethod object owns its `__dict__` (issue
            // #3816): it starts as the `functools.wraps` copies, filled in
            // lazily on first access, never as the wrapped function's dict.
            attrs: RefCell::new(if is_wrapper_kind {
                None
            } else {
                f.attrs.borrow().as_ref().map(Rc::clone)
            }),
            annotations: RefCell::new(f.annotations.borrow().clone()),
            // Carry over any per-object defaults override (#2395) so a
            // staticmethod/classmethod wrapper observes the same `__defaults__`
            // / `__kwdefaults__` state as the wrapped function.
            defaults_override: RefCell::new(f.defaults_override.borrow().clone()),
            params: f.params.clone(),
            param_binds: Rc::clone(&f.param_binds),
            memo_positional_parameter_count: f.memo_positional_parameter_count,
            trampoline_arity: std::cell::Cell::new(if matches!(kind, UserFunctionKind::Regular) {
                f.trampoline_arity.get()
            } else {
                UserFunction::TRAMPOLINE_INELIGIBLE
            }),
            self_bind: f.self_bind,
            env: Rc::clone(&f.env),
            closure_cells: f.closure_cells.clone(),
            is_memo_pure: std::cell::Cell::new(f.is_memo_pure.get()),
            iterable_coroutine: std::cell::Cell::new(f.iterable_coroutine.get()),
            code_rebound: std::cell::Cell::new(f.code_rebound.get()),
            gc: GcLink::new(),
            precompiled_code: f.precompiled_code.clone(),
            wrapped_func,
        };
        Value::opaque(Opaque::UserFunction(Rc::new(new_fn)))
    }

    pub fn class_method(f: Rc<UserFunction>) -> Self {
        Value::with_function_kind(f, UserFunctionKind::ClassMethod)
    }

    pub fn static_method(f: Rc<UserFunction>) -> Self {
        Value::with_function_kind(f, UserFunctionKind::StaticMethod)
    }

    pub fn class_bound_method(function: Rc<UserFunction>, class: Rc<RefCell<PyClass>>) -> Self {
        Value::opaque(Opaque::ClassBoundMethod {
            function,
            class,
            obj_id: next_obj_id(),
        })
    }

    pub fn super_proxy(class: Rc<RefCell<PyClass>>, instance: Rc<RefCell<PyInstance>>) -> Self {
        Value::opaque(Opaque::SuperProxy {
            class,
            instance,
            obj_id: next_obj_id(),
        })
    }

    pub fn super_proxy_class(class: Rc<RefCell<PyClass>>, obj_class: Rc<RefCell<PyClass>>) -> Self {
        Value::opaque(Opaque::SuperProxyClass {
            class,
            obj_class,
            obj_id: next_obj_id(),
        })
    }

    /// Construct the unbound super object produced by `super(cls)` (#2704).
    pub fn super_proxy_unbound(class: Rc<RefCell<PyClass>>) -> Self {
        Value::opaque(Opaque::SuperProxyUnbound {
            class,
            obj_id: next_obj_id(),
        })
    }

    /// Create a built-in iterator value (`map`, `zip`, `range_iterator`, a
    /// provider iterator, …).  `state` is the type-erased cursor managed by the
    /// interpreter; these iterators release the cell before running user code,
    /// so their exact type name is read back out of `state`.
    pub fn generator(state: Box<dyn std::any::Any>) -> Self {
        // Built-in iterators are not registered with the GC (U14b): only
        // Python frames are, by `generator_frame`.
        Value::opaque(Opaque::Generator(Rc::new(GeneratorCell {
            kind: GeneratorKind::Iterator,
            iterable_coroutine: false,
            gc: GcLink::new(),
            names: None,
            function: None,
            frame_ptr: None,
            state: RefCell::new(state),
        })))
    }

    /// Create a Python frame object — a generator, coroutine or async
    /// generator.  `state` is the type-erased `GeneratorFrame` managed by the
    /// VM; `kind`, the display names, the originating `UserFunction`, and the
    /// frame's stable heap address are stored beside it rather than inside it,
    /// because the cell is mutably checked out for as long as the body runs
    /// and the object must still be able to answer introspection queries
    /// (#2978, #2980).
    pub fn generator_frame(
        state: Box<dyn std::any::Any>,
        kind: GeneratorKind,
        names: Rc<RefCell<GeneratorNames>>,
        iterable_coroutine: bool,
        function: Rc<UserFunction>,
    ) -> Self {
        let frame_ptr =
            std::ptr::NonNull::new((&*state as *const dyn std::any::Any as *const ()).cast_mut());
        let cell = Rc::new(GeneratorCell {
            kind,
            iterable_coroutine,
            gc: GcLink::new(),
            names: Some(names),
            function: Some(function),
            frame_ptr,
            state: RefCell::new(state),
        });
        gc_track(&cell);
        Value::opaque(Opaque::Generator(cell))
    }

    pub fn generator_shared(cell: Rc<GeneratorCell>) -> Self {
        Value::opaque(Opaque::Generator(cell))
    }

    fn opaque(o: Opaque) -> Self {
        // SAFETY: `pool_opaque_alloc` returns a block sized/aligned for
        // `OpaqueSlot`
        // (either a recycled one from this thread's free list or a fresh
        // allocation).  Writing through the cast pointer initialises both the
        // refcount and payload; final `Drop` destroys the slot before returning
        // it to the pool.
        let ptr = unsafe { pool_opaque_alloc() as *mut OpaqueSlot };
        unsafe {
            std::ptr::write(
                ptr,
                OpaqueSlot {
                    strong: Cell::new(1),
                    weak: Cell::new(1),
                    value: std::mem::ManuallyDrop::new(o),
                },
            )
        };
        Value::from_bits(encode_nanbox_heap_pointer(TAG_OPAQUE_BITS, ptr))
    }
}
