// ─────────────────────────────────────────────────────────────────────────────
// Representation-level GC edge traversal & strong-count inspection (U14a)
//
// Included in `object_model.rs` so it can inspect private `OpaqueSlot`,
// `Opaque`, `InstanceAttrs`, `PyDict`, `PySet`, and `PyModule` fields without
// turning representation invariants into public APIs.
// ─────────────────────────────────────────────────────────────────────────────

#[inline]
unsafe fn rc_strong_count<T>(ptr: *const T) -> usize {
    // SAFETY: caller guarantees `ptr` came from a live `Rc<T>` allocation.
    let rc = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(ptr) });
    Rc::strong_count(&rc)
}

#[inline]
fn traverse_py_set(set: &PySet, visitor: &mut GcVisitor<'_>) {
    for k in set.entries.iter() {
        visitor.key(k);
    }
    if visitor.include_internal_caches()
        && let Some(index) = set.python_hash_index.get()
    {
        for bucket in index.buckets.values() {
            for k in bucket.iter() {
                visitor.key(k);
            }
        }
    }
}

#[inline]
fn for_each_edge_opaque(opaque: &Opaque, visitor: &mut GcVisitor<'_>) {
    match opaque {
        Opaque::PyBigInt(_)
        | Opaque::PyInt64(_)
        | Opaque::Range { .. }
        | Opaque::BigRange(_)
        | Opaque::Bytes(_)
        | Opaque::SmallBytes { .. }
        | Opaque::Complex(_, _) => {}
        Opaque::Dict(rc) => visitor.dict(rc),
        Opaque::Set(rc) => visitor.set(rc),
        Opaque::UserFunction(rc) => visitor.function(rc),
        Opaque::PyClass(rc) => visitor.class(rc),
        Opaque::PyInstance(rc) => visitor.instance(rc),
        Opaque::PyModule(rc) => visitor.module(rc),
        Opaque::BoundMethod {
            function, receiver, ..
        } => {
            visitor.function(function);
            visitor.instance(receiver);
        }
        Opaque::ClassBoundMethod {
            function, class, ..
        } => {
            visitor.function(function);
            visitor.class(class);
        }
        Opaque::SuperProxy {
            class, instance, ..
        } => {
            visitor.class(class);
            visitor.instance(instance);
        }
        Opaque::SuperProxyClass {
            class, obj_class, ..
        } => {
            visitor.class(class);
            visitor.class(obj_class);
        }
        Opaque::SuperProxyUnbound { class, .. } => {
            visitor.class(class);
        }
        Opaque::Generator(rc) => visitor.generator(rc),
        Opaque::SmallTuple1 { items, .. } => {
            visitor.value(&items[0]);
        }
        Opaque::SmallTuple2 { items, .. } => {
            visitor.value(&items[0]);
            visitor.value(&items[1]);
        }
        Opaque::SmallTuple3 { items, .. } => {
            visitor.value(&items[0]);
            visitor.value(&items[1]);
            visitor.value(&items[2]);
        }
        Opaque::BuiltinObject { ops, state } => {
            visitor.builtin_state(*ops, state);
        }
    }
}

/// Return the top-level GC graph node referenced by `value`, or `None` for
/// immediate primitives, strings, and `unset`.
#[inline]
pub fn gc_value_node(value: &Value) -> Option<GcNodeRef> {
    if value.is_float() || value.is_unset() || value.is_not_implemented() || value.is_ellipsis() {
        return None;
    }
    match top16(value.0) {
        TAG_LIST => Some(GcNodeRef::List(unsafe { value.list_inner_ptr() })),
        TAG_TUPLE => Some(GcNodeRef::Tuple(unsafe { value.tuple_inner_ptr() })),
        TAG_OPAQUE => Some(GcNodeRef::Slot(unsafe {
            value.opaque_slot_ptr() as *const ()
        })),
        _ => None,
    }
}

/// Traverse the direct Python-level referents of `value`, unwrapping the
/// intermediate `OpaqueSlot` wrapper for `Rc`-backed payloads (`dict`, `set`,
/// instance, class, function, generator, builtin object, module).
pub fn gc_traverse_value_referents(value: &Value, visitor: &mut GcVisitor<'_>) -> GcTraverse {
    if value.is_float() || value.is_unset() || value.is_not_implemented() || value.is_ellipsis() {
        return GcTraverse::Complete;
    }
    match top16(value.0) {
        TAG_LIST => unsafe { for_each_edge(GcNodeRef::List(value.list_inner_ptr()), visitor) },
        TAG_TUPLE => unsafe { for_each_edge(GcNodeRef::Tuple(value.tuple_inner_ptr()), visitor) },
        TAG_OPAQUE => {
            let opaque = unsafe { &*value.opaque_ptr() };
            match opaque {
                Opaque::Dict(rc) => unsafe {
                    for_each_edge(GcNodeRef::Dict(Rc::as_ptr(rc)), visitor)
                },
                Opaque::Set(rc) => unsafe {
                    for_each_edge(GcNodeRef::Set(Rc::as_ptr(rc)), visitor)
                },
                Opaque::PyInstance(rc) => unsafe {
                    for_each_edge(GcNodeRef::Instance(Rc::as_ptr(rc)), visitor)
                },
                Opaque::PyClass(rc) => unsafe {
                    for_each_edge(GcNodeRef::Class(Rc::as_ptr(rc)), visitor)
                },
                Opaque::UserFunction(rc) => unsafe {
                    for_each_edge(GcNodeRef::Function(Rc::as_ptr(rc)), visitor)
                },
                Opaque::Generator(rc) => unsafe {
                    for_each_edge(GcNodeRef::Generator(Rc::as_ptr(rc)), visitor)
                },
                Opaque::PyModule(rc) => unsafe {
                    for_each_edge(GcNodeRef::Module(Rc::as_ptr(rc)), visitor)
                },
                Opaque::BuiltinObject { ops, state } => ops.gc_traverse(state, visitor),
                Opaque::BoundMethod { .. }
                | Opaque::ClassBoundMethod { .. }
                | Opaque::SuperProxy { .. }
                | Opaque::SuperProxyClass { .. }
                | Opaque::SuperProxyUnbound { .. }
                | Opaque::SmallTuple1 { .. }
                | Opaque::SmallTuple2 { .. }
                | Opaque::SmallTuple3 { .. }
                | Opaque::PyBigInt(_)
                | Opaque::PyInt64(_)
                | Opaque::Range { .. }
                | Opaque::BigRange(_)
                | Opaque::Bytes(_)
                | Opaque::SmallBytes { .. }
                | Opaque::Complex(_, _) => {
                    for_each_edge_opaque(opaque, visitor);
                    GcTraverse::Complete
                }
            }
        }
        _ => GcTraverse::Complete,
    }
}

/// Visit every outgoing strong edge owned by `node` in the two-level refcount
/// graph.
///
/// # Safety
/// The allocation referenced by `node` must remain live for the duration of
/// this call.
pub(crate) unsafe fn for_each_edge(node: GcNodeRef, visitor: &mut GcVisitor<'_>) -> GcTraverse {
    match node {
        GcNodeRef::Slot(ptr) => {
            let slot = unsafe { &*(ptr as *const OpaqueSlot) };
            for_each_edge_opaque(&slot.value, visitor);
            if slot.strong.get() == u32::MAX {
                GcTraverse::Opaque
            } else {
                GcTraverse::Complete
            }
        }
        GcNodeRef::List(ptr) => {
            let inner = unsafe { &*ptr };
            let Ok(items) = inner.items.try_borrow() else {
                return GcTraverse::Opaque;
            };
            for item in items.iter() {
                visitor.value(item);
            }
            GcTraverse::Complete
        }
        GcNodeRef::Tuple(ptr) => {
            let inner = unsafe { &*ptr };
            for item in &inner.items {
                visitor.value(item);
            }
            GcTraverse::Complete
        }
        GcNodeRef::Dict(ptr) => {
            let cell = unsafe { &*ptr };
            let Ok(dict) = cell.try_borrow() else {
                return GcTraverse::Opaque;
            };
            // CPython 3.12's `dict_traverse` skips keys in `DICT_KEYS_UNICODE`
            // tables (exact strings cannot form cycles) and visits both keys
            // and values in `DICT_KEYS_GENERAL` tables. Internal cyclic GC
            // walks (`include_internal_caches() == true`) still visit every
            // entry defensively.
            let visit_keys =
                visitor.include_internal_caches() || !dict.python_key_table_kind.is_unicode();
            for (k, v) in dict.entries.iter() {
                if visit_keys {
                    visitor.key(k);
                }
                visitor.value(v);
            }
            if visitor.include_internal_caches()
                && let Some(index) = dict.python_hash_index.as_deref()
            {
                for k in index.entry_keys.iter().flatten() {
                    visitor.key(k);
                }
            }
            GcTraverse::Complete
        }
        GcNodeRef::Set(ptr) => {
            let inner = unsafe { &*ptr };
            let Ok(set) = inner.items.try_borrow() else {
                return GcTraverse::Opaque;
            };
            traverse_py_set(&set, visitor);
            GcTraverse::Complete
        }
        GcNodeRef::Instance(ptr) => {
            let cell = unsafe { &*ptr };
            let Ok(inst) = cell.try_borrow() else {
                return GcTraverse::Opaque;
            };
            visitor.class(&inst.class);
            for (_, v) in &inst.attrs.entries {
                visitor.value(v);
            }
            if let Some(d) = inst.attrs.dict_ref() {
                visitor.value(d);
            }
            let mut outcome = GcTraverse::Complete;
            if let Some(aux) = inst.attrs.aux.as_deref() {
                for (_, v) in &aux.native_slots {
                    visitor.value(v);
                }
                match &aux.native_state {
                    NativeStatePayload::Builtin(v) => visitor.value(v),
                    NativeStatePayload::InlineOps(cell) => {
                        if let Some(traverse) = cell.ops.gc_traverse
                            && traverse(cell, visitor) == GcTraverse::Opaque
                        {
                            outcome = GcTraverse::Opaque;
                        }
                    }
                    NativeStatePayload::None | NativeStatePayload::Inline(_) => {}
                }
                for (_, v) in &aux.member_slots {
                    visitor.value(v);
                }
                if !aux.builtin_data.is_unset() {
                    visitor.value(&aux.builtin_data);
                }
            }
            outcome
        }
        GcNodeRef::Class(ptr) => {
            let cell = unsafe { &*ptr };
            let Ok(cls) = cell.try_borrow() else {
                return GcTraverse::Opaque;
            };
            let mut outcome = GcTraverse::Complete;
            if let Some(name_attr) = &cls.name_attr {
                visitor.value(name_attr);
            }
            if let Some(base) = &cls.base {
                visitor.class(base);
            }
            for extra in &cls.extra_bases {
                visitor.class(extra);
            }
            for (_, v) in &cls.attrs {
                visitor.value(v);
            }
            if let Some(meta) = &cls.metatype {
                visitor.class(meta);
            }
            if visitor.include_internal_caches() {
                match cls.construction_cache.try_borrow() {
                    Ok(cache) => {
                        if let Some(plan) = cache.as_deref() {
                            if let Some(v) = &plan.new_val {
                                visitor.value(v);
                            }
                            if let Some(v) = &plan.init_val {
                                visitor.value(v);
                            }
                        }
                    }
                    Err(_) => {
                        outcome = GcTraverse::Opaque;
                    }
                }
            }
            outcome
        }
        GcNodeRef::Function(ptr) => {
            let f = unsafe { &*ptr };
            let mut outcome = GcTraverse::Complete;
            match f.name_overrides.try_borrow() {
                Ok(ov) => {
                    if let Some(ov) = ov.as_deref() {
                        if let Some(tp) = &ov.type_params {
                            visitor.value(tp);
                        }
                        if let Some(code) = &ov.code_object {
                            visitor.value(code);
                        }
                        if let Some(closure) = &ov.closure {
                            visitor.value(closure);
                        }
                        if let Some(builtins) = &ov.builtins {
                            visitor.value(builtins);
                        }
                        if let Some(target) = &ov.rebound_target {
                            visitor.function(target);
                        }
                    }
                }
                Err(_) => outcome = GcTraverse::Opaque,
            }
            match f.module.try_borrow() {
                Ok(val) => {
                    if !val.is_unset() {
                        visitor.value(&val);
                    }
                }
                Err(_) => outcome = GcTraverse::Opaque,
            }
            match f.doc.try_borrow() {
                Ok(val) => {
                    if !val.is_unset() {
                        visitor.value(&val);
                    }
                }
                Err(_) => outcome = GcTraverse::Opaque,
            }
            match f.attrs.try_borrow() {
                Ok(opt) => {
                    if let Some(box_rc) = opt.as_ref() {
                        visitor.value_box(box_rc);
                    }
                }
                Err(_) => outcome = GcTraverse::Opaque,
            }
            match f.annotations.try_borrow() {
                Ok(ann) => match &*ann {
                    UserFunctionAnnotations::Empty => {}
                    UserFunctionAnnotations::Pending(boxed) => {
                        for val in &boxed.vals {
                            visitor.value(val);
                        }
                    }
                    UserFunctionAnnotations::Materialized(val) => {
                        if !val.is_unset() {
                            visitor.value(val);
                        }
                    }
                },
                Err(_) => outcome = GcTraverse::Opaque,
            }
            match f.defaults_override.try_borrow() {
                Ok(ov) => {
                    if let Some(d) = ov.as_deref() {
                        if !d.defaults.is_unset() {
                            visitor.value(&d.defaults);
                        }
                        if !d.kwdefaults.is_unset() {
                            visitor.value(&d.kwdefaults);
                        }
                    }
                }
                Err(_) => outcome = GcTraverse::Opaque,
            }
            for def in f.params.defaults.as_slice() {
                visitor.value(def);
            }
            visitor.env(&f.env);
            for cell in &f.closure_cells {
                visitor.cell(cell);
            }
            if let Some(wf) = &f.wrapped_func {
                visitor.function(wf);
            }
            outcome
        }
        GcNodeRef::Generator(ptr) => {
            let cell = unsafe { &*ptr };
            if let Some(func) = cell.function() {
                visitor.function(func);
            }
            let Ok(state) = cell.try_borrow() else {
                return GcTraverse::Opaque;
            };
            let Some((traverse_fn, _clear_fn, _needs_fin_fn)) =
                crate::gc_traverse::generator_gc_hooks()
            else {
                return GcTraverse::Opaque;
            };
            traverse_fn(&**state, visitor)
        }
        GcNodeRef::Cell(ptr) => {
            let cell = unsafe { &*ptr };
            let Ok(opt) = cell.try_borrow() else {
                return GcTraverse::Opaque;
            };
            if let Some(v) = opt.as_ref() {
                visitor.value(v);
            }
            GcTraverse::Complete
        }
        GcNodeRef::Env(ptr) => {
            let cell = unsafe { &*ptr };
            let Ok(env) = cell.try_borrow() else {
                return GcTraverse::Opaque;
            };
            env.gc_traverse(visitor)
        }
        GcNodeRef::ValueBox(ptr) => {
            let cell = unsafe { &*ptr };
            let Ok(val) = cell.try_borrow() else {
                return GcTraverse::Opaque;
            };
            if !val.is_unset() {
                visitor.value(&val);
            }
            GcTraverse::Complete
        }
        GcNodeRef::OnceValueBox(ptr) => {
            let cell = unsafe { &*ptr };
            if let Some(val) = cell.get()
                && !val.is_unset()
            {
                visitor.value(val);
            }
            GcTraverse::Complete
        }
        GcNodeRef::FrozenSetKey(ptr) => {
            let fs = unsafe { &*ptr };
            traverse_py_set(fs.items(), visitor);
            GcTraverse::Complete
        }
        GcNodeRef::Builtin { ops, state } => {
            let rc = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(state) });
            ops.gc_traverse(&rc, visitor)
        }
        GcNodeRef::Module(ptr) => {
            let cell = unsafe { &*ptr };
            let Ok(module) = cell.try_borrow() else {
                return GcTraverse::Opaque;
            };
            let mut outcome = GcTraverse::Complete;
            for (_, v) in &module.attrs {
                visitor.value(v);
            }
            if let Some(live) = &module.live_namespace {
                visitor.value(live);
            }
            if let Some(fs) = module.filesystem_namespace.as_deref() {
                visitor.value(&fs.globals);
            }
            if let Some(lazy) = module.lazy_attrs.as_deref() {
                match lazy.owned.try_borrow() {
                    Ok(owned) => {
                        for (_, slot) in owned.iter() {
                            match slot {
                                LazyOwnedSlot::Ready(v) => visitor.value(v),
                                LazyOwnedSlot::Seeded(_) => outcome = GcTraverse::Opaque,
                            }
                        }
                    }
                    Err(_) => outcome = GcTraverse::Opaque,
                }
            }
            outcome
        }
    }
}

/// Read the live strong reference count of `node` without cloning or bumping
/// any counter.
///
/// # Safety
/// The allocation referenced by `node` must remain live for the duration of
/// this call.
pub(crate) unsafe fn strong_count(node: GcNodeRef) -> usize {
    match node {
        GcNodeRef::Slot(ptr) => unsafe { (*(ptr as *const OpaqueSlot)).strong.get() as usize },
        GcNodeRef::List(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Tuple(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Dict(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Set(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Instance(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Class(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Function(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Generator(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Cell(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Env(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::ValueBox(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::OnceValueBox(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::FrozenSetKey(ptr) => unsafe { rc_strong_count(ptr) },
        GcNodeRef::Builtin { state, .. } => unsafe { rc_strong_count(state) },
        GcNodeRef::Module(ptr) => unsafe { rc_strong_count(ptr) },
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Representation-level collector helpers (U14c)
// ─────────────────────────────────────────────────────────────────────────────

/// Strong owner keeping one unreachable graph node alive from step 5 until the
/// release (step 7), so neither a finalizer nor clearing an earlier node can
/// free a later node's allocation.
///
/// Each hold owns **exactly one** strong count of its node, which the
/// resurrection check (step 5c) subtracts again. `Rc` payloads are therefore
/// held as bare `Rc`s rather than as `Value`s: a `Value` for them is a fresh
/// handle slot that Python code could share (a finalizer storing `self`),
/// which would hide a resurrection behind the hold's own count.
#[allow(dead_code)] // Inner strong owners are held solely for their `Drop`.
pub(crate) enum GcHeldNode {
    /// A handle slot (sharing the node's own slot), a list or a tuple.
    Value(Value),
    Dict(Rc<RefCell<PyDict>>),
    Set(Rc<SetInner>),
    Instance(Rc<RefCell<PyInstance>>),
    Class(Rc<RefCell<PyClass>>),
    Function(Rc<UserFunction>),
    Generator(Rc<GeneratorCell>),
    Module(Rc<RefCell<PyModule>>),
    Builtin {
        ops: &'static dyn BuiltinTypeOps,
        state: BuiltinState,
    },
    Cell(crate::environment::CellSlot),
    Env(EnvRef),
    ValueBox(Rc<RefCell<Value>>),
    OnceValueBox(Rc<std::cell::OnceCell<Value>>),
    FrozenSetKey(Rc<FrozenSetKey>),
}

impl GcHeldNode {
    /// A Python-visible `Value` for the held object (`DEBUG_SAVEALL` /
    /// `gc.garbage`), without releasing the hold. Internal helper nodes have
    /// none.
    #[inline]
    pub(crate) fn clone_value(&self) -> Option<Value> {
        match self {
            Self::Value(v) => Some(v.clone()),
            Self::Dict(rc) => Some(Value::dict_shared(Rc::clone(rc))),
            Self::Set(rc) => Some(Value::set_shared(Rc::clone(rc))),
            Self::Instance(rc) => Some(Value::py_instance(Rc::clone(rc))),
            Self::Class(rc) => Some(Value::py_class(Rc::clone(rc))),
            Self::Function(rc) => Some(Value::user_function(Rc::clone(rc))),
            Self::Generator(rc) => Some(Value::generator_shared(Rc::clone(rc))),
            Self::Module(rc) => Some(Value::py_module(Rc::clone(rc))),
            Self::Builtin { ops, state } => {
                Some(Value::builtin_object_shared(*ops, Rc::clone(state)))
            }
            Self::Cell(_)
            | Self::Env(_)
            | Self::ValueBox(_)
            | Self::OnceValueBox(_)
            | Self::FrozenSetKey(_) => None,
        }
    }
}

/// Construct a [`GcNodeRef`] from a registry `(GcKind, payload address)` pair.
#[inline]
pub(crate) fn gc_node_ref_from_kind(kind: GcKind, addr: usize) -> GcNodeRef {
    match kind {
        GcKind::List => GcNodeRef::List(addr as *const ListInner),
        GcKind::Dict => GcNodeRef::Dict(addr as *const RefCell<PyDict>),
        GcKind::Set => GcNodeRef::Set(addr as *const SetInner),
        GcKind::Instance => GcNodeRef::Instance(addr as *const RefCell<PyInstance>),
        GcKind::Function => GcNodeRef::Function(addr as *const UserFunction),
        GcKind::Generator => GcNodeRef::Generator(addr as *const GeneratorCell),
        GcKind::Class => GcNodeRef::Class(addr as *const RefCell<PyClass>),
    }
}

/// Unwrap the inner payload [`GcNodeRef`] of an `Opaque`-wrapped `Value` (for
/// the active-register safety veto, alongside [`gc_value_node`]).
#[inline]
pub(crate) fn gc_value_payload_node(value: &Value) -> Option<GcNodeRef> {
    if value.is_float() || value.is_unset() || value.is_not_implemented() || value.is_ellipsis() {
        return None;
    }
    if top16(value.0) != TAG_OPAQUE {
        return None;
    }
    match unsafe { &*value.opaque_ptr() } {
        Opaque::Dict(rc) => Some(GcNodeRef::Dict(Rc::as_ptr(rc))),
        Opaque::Set(rc) => Some(GcNodeRef::Set(Rc::as_ptr(rc))),
        Opaque::PyInstance(rc) => Some(GcNodeRef::Instance(Rc::as_ptr(rc))),
        Opaque::PyClass(rc) => Some(GcNodeRef::Class(Rc::as_ptr(rc))),
        Opaque::UserFunction(rc) => Some(GcNodeRef::Function(Rc::as_ptr(rc))),
        Opaque::Generator(rc) => Some(GcNodeRef::Generator(Rc::as_ptr(rc))),
        Opaque::PyModule(rc) => Some(GcNodeRef::Module(Rc::as_ptr(rc))),
        Opaque::BuiltinObject { ops, state } => Some(GcNodeRef::Builtin {
            ops: *ops,
            state: Rc::as_ptr(state),
        }),
        _ => None,
    }
}

/// Whether a trackable payload currently carries a non-zero [`GcLink`].
///
/// Used to distinguish untracked mutable payloads (eligible as pass-through in
/// full collections) from tracked payloads belonging to older or permanent
/// generations (always barriers). If a payload's `RefCell` is mutably borrowed,
/// conservatively reports `true` (barrier).
///
/// # Safety
/// The allocation referenced by `node` must remain live for this call.
pub(crate) unsafe fn is_node_tracked(node: GcNodeRef) -> bool {
    match node {
        GcNodeRef::List(ptr) => unsafe { (*ptr).gc.is_tracked() },
        GcNodeRef::Set(ptr) => unsafe { (*ptr).gc.is_tracked() },
        GcNodeRef::Function(ptr) => unsafe { (*ptr).gc.is_tracked() },
        GcNodeRef::Generator(ptr) => unsafe { (*ptr).gc.is_tracked() },
        GcNodeRef::Dict(ptr) => unsafe { (*ptr).try_borrow().map_or(true, |d| d.gc.is_tracked()) },
        GcNodeRef::Instance(ptr) => unsafe {
            (*ptr)
                .try_borrow()
                .map_or(true, |inst| inst.attrs.gc.is_tracked())
        },
        GcNodeRef::Class(ptr) => unsafe {
            (*ptr).try_borrow().map_or(true, |cls| cls.gc.is_tracked())
        },
        _ => false,
    }
}

/// Whether `node`'s primary `RefCell` is currently mutably borrowed (or `node`
/// is an immortal slot), which pins it as externally reachable in step 1.
///
/// # Safety
/// The allocation referenced by `node` must remain live for this call.
pub(crate) unsafe fn is_node_borrow_pinned(node: GcNodeRef) -> bool {
    match node {
        GcNodeRef::Slot(ptr) => unsafe { (*(ptr as *const OpaqueSlot)).strong.get() == u32::MAX },
        GcNodeRef::List(ptr) => unsafe { (*ptr).items.try_borrow().is_err() },
        GcNodeRef::Dict(ptr) => unsafe { (*ptr).try_borrow().is_err() },
        GcNodeRef::Set(ptr) => unsafe { (*ptr).items.try_borrow().is_err() },
        GcNodeRef::Instance(ptr) => unsafe { (*ptr).try_borrow().is_err() },
        GcNodeRef::Class(ptr) => unsafe { (*ptr).try_borrow().is_err() },
        GcNodeRef::Generator(ptr) => unsafe { (*ptr).try_borrow().is_err() },
        GcNodeRef::Cell(ptr) => unsafe { (*ptr).try_borrow().is_err() },
        GcNodeRef::Env(ptr) => unsafe { (*ptr).try_borrow().is_err() },
        GcNodeRef::ValueBox(ptr) => unsafe { (*ptr).try_borrow().is_err() },
        GcNodeRef::Builtin { state, .. } => unsafe { (*state).try_borrow().is_err() },
        GcNodeRef::Module(ptr) => unsafe { (*ptr).try_borrow().is_err() },
        GcNodeRef::Tuple(_)
        | GcNodeRef::Function(_)
        | GcNodeRef::OnceValueBox(_)
        | GcNodeRef::FrozenSetKey(_) => false,
    }
}

/// Whether `node` represents a Python-visible object counted in `gc.collect()`'s
/// return value and exposed to `gc.garbage` under `DEBUG_SAVEALL`.
///
/// Internal helper nodes (handle wrapper slots around `Rc`-backed payloads,
/// `Cell` slots, `Env`, `ValueBox`, `OnceValueBox`, `FrozenSetKey`, and
/// internal helper built-ins such as deferred tracebacks / native-state
/// carriers) return `false`.
///
/// # Safety
/// The allocation referenced by `node` must remain live for this call.
pub(crate) unsafe fn node_is_python_visible(node: GcNodeRef) -> bool {
    match node {
        GcNodeRef::List(_)
        | GcNodeRef::Tuple(_)
        | GcNodeRef::Dict(_)
        | GcNodeRef::Set(_)
        | GcNodeRef::Instance(_)
        | GcNodeRef::Class(_)
        | GcNodeRef::Function(_)
        | GcNodeRef::Generator(_) => true,
        GcNodeRef::Builtin { ops, .. } => !ops.is_internal_gc_helper(),
        GcNodeRef::Slot(ptr) => {
            let slot = unsafe { &*(ptr as *const OpaqueSlot) };
            matches!(
                &*slot.value,
                Opaque::SmallTuple1 { .. }
                    | Opaque::SmallTuple2 { .. }
                    | Opaque::SmallTuple3 { .. }
                    | Opaque::BoundMethod { .. }
                    | Opaque::ClassBoundMethod { .. }
                    | Opaque::SuperProxy { .. }
                    | Opaque::SuperProxyClass { .. }
                    | Opaque::SuperProxyUnbound { .. }
            )
        }
        GcNodeRef::Cell(_)
        | GcNodeRef::Env(_)
        | GcNodeRef::ValueBox(_)
        | GcNodeRef::OnceValueBox(_)
        | GcNodeRef::FrozenSetKey(_)
        | GcNodeRef::Module(_) => false,
    }
}

/// PEP 442 `finalize_garbage` for one unreachable node (U14d step 5b): when
/// `node` has a finalizer that has not run yet — `__del__` on an instance, or
/// a suspended generator whose `close()` would run code — mark it finalized
/// (CPython's `_PyGCHead_SET_FINALIZED`) and return a fresh `Value` for the
/// interpreter to finalize. The flag is checked and set at the moment the
/// node is reached, so a node finalized meanwhile (by another finalizer's
/// side effects) is skipped, and no finalizer ever runs twice.
///
/// # Safety
/// The allocation referenced by `node` must remain live for this call.
pub(crate) unsafe fn claim_node_finalizer(node: GcNodeRef) -> Option<Value> {
    match node {
        GcNodeRef::Instance(ptr) => {
            if !finalizers_armed() {
                return None;
            }
            let rc = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(ptr) });
            {
                let mut inst = rc.try_borrow_mut().ok()?;
                if inst.attrs.is_finalized() || !class_has_finalizer(&inst.class) {
                    return None;
                }
                inst.attrs.mark_finalized();
            }
            // The instance leaves the "awaiting `__del__`" population, as it
            // does when the refcount path queues it (`push_pending_finalizer`).
            let _ = LIVE_FINALIZABLE.try_with(|c| c.set(c.get().saturating_sub(1)));
            Some(Value::py_instance(Rc::clone(&rc)))
        }
        GcNodeRef::Generator(ptr) => {
            let (_traverse_fn, _clear_fn, claim_fn) = crate::gc_traverse::generator_gc_hooks()?;
            let rc = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(ptr) });
            claim_fn(&rc.state).then(|| Value::generator_shared(Rc::clone(&rc)))
        }
        _ => None,
    }
}

/// Canonical weakref registry address key for `node` (matching
/// [`weakref_target_addr`]), or `None` if `node` is not weak-referenceable.
///
/// # Safety
/// The allocation referenced by `node` must remain live for this call.
pub(crate) unsafe fn node_weakref_target_addr(node: GcNodeRef) -> Option<usize> {
    match node {
        GcNodeRef::Instance(ptr) => {
            let cell = unsafe { &*ptr };
            let inst = cell.try_borrow().ok()?;
            Some(&*inst as *const PyInstance as usize)
        }
        GcNodeRef::Class(ptr) => {
            let cell = unsafe { &*ptr };
            let cls = cell.try_borrow().ok()?;
            Some(&cls.subclasses as *const _ as usize)
        }
        GcNodeRef::Function(ptr) => Some(ptr as usize),
        GcNodeRef::Set(ptr) => Some(ptr as usize),
        GcNodeRef::Generator(ptr) => {
            let cell = unsafe { &*ptr };
            if cell.kind() != GeneratorKind::Iterator {
                Some(ptr as usize)
            } else {
                None
            }
        }
        GcNodeRef::Builtin { state, .. } => Some(state as usize),
        GcNodeRef::Slot(ptr) => {
            let slot = unsafe { &*(ptr as *const OpaqueSlot) };
            match &*slot.value {
                Opaque::BoundMethod { .. } | Opaque::ClassBoundMethod { .. } => Some(ptr as usize),
                _ => None,
            }
        }
        GcNodeRef::Module(ptr) => {
            let cell = unsafe { &*ptr };
            let m = cell.try_borrow().ok()?;
            Some(&*m as *const PyModule as usize)
        }
        _ => None,
    }
}

/// Materialize an owning strong handle for `node` so it cannot be freed before
/// the release (step 5). The hold owns exactly one strong count of `node`.
///
/// # Safety
/// The allocation referenced by `node` must currently be live with strong count
/// >= 1 (and `< u32::MAX` for `Slot`).
pub(crate) unsafe fn hold_node(node: GcNodeRef) -> GcHeldNode {
    unsafe {
        match node {
            GcNodeRef::Slot(ptr) => {
                let slot_ptr = ptr as *const OpaqueSlot;
                let strong = (*slot_ptr).strong.get();
                debug_assert!(strong > 0 && strong < u32::MAX);
                (*slot_ptr).strong.set(strong + 1);
                GcHeldNode::Value(Value::from_bits(encode_nanbox_heap_pointer(
                    TAG_OPAQUE_BITS,
                    slot_ptr,
                )))
            }
            GcNodeRef::List(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Value(Value::list_from_rc(Rc::from_raw(ptr)))
            }
            GcNodeRef::Tuple(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Value(Value::tuple_from_rc(Rc::from_raw(ptr)))
            }
            GcNodeRef::Dict(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Dict(Rc::from_raw(ptr))
            }
            GcNodeRef::Set(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Set(Rc::from_raw(ptr))
            }
            GcNodeRef::Instance(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Instance(Rc::from_raw(ptr))
            }
            GcNodeRef::Class(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Class(Rc::from_raw(ptr))
            }
            GcNodeRef::Function(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Function(Rc::from_raw(ptr))
            }
            GcNodeRef::Generator(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Generator(Rc::from_raw(ptr))
            }
            GcNodeRef::Cell(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Cell(crate::environment::CellSlot::from_rc(Rc::from_raw(ptr)))
            }
            GcNodeRef::Env(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Env(Rc::from_raw(ptr))
            }
            GcNodeRef::ValueBox(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::ValueBox(Rc::from_raw(ptr))
            }
            GcNodeRef::OnceValueBox(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::OnceValueBox(Rc::from_raw(ptr))
            }
            GcNodeRef::FrozenSetKey(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::FrozenSetKey(Rc::from_raw(ptr))
            }
            GcNodeRef::Builtin { ops, state } => {
                Rc::increment_strong_count(state);
                GcHeldNode::Builtin {
                    ops,
                    state: Rc::from_raw(state),
                }
            }
            GcNodeRef::Module(ptr) => {
                Rc::increment_strong_count(ptr);
                GcHeldNode::Module(Rc::from_raw(ptr))
            }
        }
    }
}

/// Break outgoing strong edges of `node` through its canonical mutation API
/// (`tp_clear` equivalent, step 6).
///
/// Uses `try_borrow_mut()` everywhere so a borrowed container is skipped rather
/// than panicking, and drops all detached `Value`s *after* releasing every
/// `RefCell` borrow.
///
/// # Safety
/// The caller must hold a strong reference to `node` (via [`hold_node`]) for
/// the duration of this call.
pub(crate) unsafe fn clear_node(node: GcNodeRef) {
    match node {
        GcNodeRef::List(ptr) => {
            let inner = unsafe { &*ptr };
            let dropped = {
                let Ok(mut items) = inner.items.try_borrow_mut() else {
                    return;
                };
                std::mem::take(&mut *items)
            };
            drop(dropped);
        }
        GcNodeRef::Dict(ptr) => {
            let rc = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(ptr) });
            let mutation_state = active_collection_mutation_state(dict_container_key(&rc));
            let before = if mutation_state.is_some() {
                if rc.try_borrow().is_err() {
                    return;
                }
                begin_tracked_dict_mutation(&mutation_state, &rc)
            } else {
                None
            };
            let (changed, module, dropped_entries, dropped_index) = {
                let Ok(mut dict) = rc.try_borrow_mut() else {
                    return;
                };
                let module = dict.is_module_namespace();
                let (changed, entries, hash_index) = dict.clear_detached();
                (changed, module, entries, hash_index)
            };
            if mutation_state.is_some() {
                finish_tracked_dict_mutation(mutation_state, before, &rc, true);
            }
            if changed {
                notify_module_namespace_if(&rc, module);
                crate::environment::notify_namespace_dict_mutation(&rc);
            }
            drop((dropped_entries, dropped_index));
        }
        GcNodeRef::Set(ptr) => {
            let rc = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(ptr) });
            let (changed, dropped_entries, dropped_index) = {
                let Ok(mut items) = rc.items.try_borrow_mut() else {
                    return;
                };
                items.clear_detached()
            };
            if changed {
                bump_collection_mutation_state(set_container_key(&rc));
            }
            drop((dropped_entries, dropped_index));
        }
        GcNodeRef::Instance(ptr) => {
            let cell = unsafe { &*ptr };
            let dropped = {
                let Ok(mut inst) = cell.try_borrow_mut() else {
                    return;
                };
                inst.attrs.gc_clear_detached()
            };
            drop(dropped);
        }
        GcNodeRef::Function(ptr) => {
            let f = unsafe { &*ptr };
            let dropped_overrides = f.name_overrides.try_borrow_mut().ok().and_then(|mut ov| {
                let ov = ov.as_deref_mut()?;
                Some((
                    ov.type_params.take(),
                    ov.code_object.take(),
                    ov.closure.take(),
                    ov.builtins.take(),
                    ov.rebound_target.take(),
                ))
            });
            let dropped_module = f
                .module
                .try_borrow_mut()
                .ok()
                .map(|mut val| std::mem::replace(&mut *val, Value::unset()));
            let dropped_doc = f
                .doc
                .try_borrow_mut()
                .ok()
                .map(|mut val| std::mem::replace(&mut *val, Value::unset()));
            let dropped_attrs = f.attrs.try_borrow_mut().ok().and_then(|mut opt| opt.take());
            let dropped_annotations = f
                .annotations
                .try_borrow_mut()
                .ok()
                .map(|mut ann| std::mem::replace(&mut *ann, UserFunctionAnnotations::Empty));
            let dropped_defaults = f
                .defaults_override
                .try_borrow_mut()
                .ok()
                .and_then(|mut ov| ov.take());
            drop((
                dropped_overrides,
                dropped_module,
                dropped_doc,
                dropped_attrs,
                dropped_annotations,
                dropped_defaults,
            ));
        }
        GcNodeRef::Generator(ptr) => {
            let cell = unsafe { &*ptr };
            let Some((_traverse_fn, clear_fn, _needs_fin_fn)) =
                crate::gc_traverse::generator_gc_hooks()
            else {
                return;
            };
            clear_fn(&cell.state);
        }
        GcNodeRef::Cell(ptr) => {
            let cell = unsafe { &*ptr };
            let dropped = {
                let Ok(mut slot) = cell.try_borrow_mut() else {
                    return;
                };
                slot.take()
            };
            drop(dropped);
        }
        GcNodeRef::Env(ptr) => {
            let cell = unsafe { &*ptr };
            let dropped = {
                let Ok(mut env) = cell.try_borrow_mut() else {
                    return;
                };
                env.gc_clear_detached()
            };
            drop(dropped);
        }
        GcNodeRef::ValueBox(ptr) => {
            let cell = unsafe { &*ptr };
            let dropped = {
                let Ok(mut val) = cell.try_borrow_mut() else {
                    return;
                };
                std::mem::replace(&mut *val, Value::unset())
            };
            drop(dropped);
        }
        GcNodeRef::Builtin { ops, state } => {
            let rc = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(state) });
            ops.gc_clear(&rc);
        }
        GcNodeRef::Class(ptr) => {
            // CPython's `type_clear`: invalidate the class's caches, then clear
            // its namespace. Bases, metaclass and MRO stay, so the class remains
            // a valid type for any instance finalized while the garbage is
            // released.
            let cell = unsafe { &*ptr };
            let dropped = {
                let Ok(mut cls) = cell.try_borrow_mut() else {
                    return;
                };
                cls.bump_mutation_version();
                let attrs: Vec<(String, Value)> = cls.attrs.drain(..).collect();
                let plan = cls.construction_cache.get_mut().take();
                (attrs, plan)
            };
            crate::class_epoch::bump_class_epoch();
            drop(dropped);
        }
        // Immutable or barrier.
        GcNodeRef::Slot(_)
        | GcNodeRef::Tuple(_)
        | GcNodeRef::OnceValueBox(_)
        | GcNodeRef::FrozenSetKey(_)
        | GcNodeRef::Module(_) => {}
    }
}
