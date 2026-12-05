// ─────────────────────────────────────────────────────────────────────────────
// Representation-level GC edge traversal & strong-count inspection (U14a)
//
// Included in `object_model.rs` so it can inspect private `OpaqueSlot`,
// `Opaque`, `InstanceAttrs`, `PyDict`, `PySet`, and `PyModule` fields without
// turning representation invariants into public APIs.
// ─────────────────────────────────────────────────────────────────────────────

#[allow(dead_code)] // Consumed by `strong_count` (U14c collector & core exactness tests).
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
            for (k, v) in dict.entries.iter() {
                visitor.key(k);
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
            if let Some(aux) = inst.attrs.aux.as_deref() {
                for (_, v) in &aux.native_slots {
                    visitor.value(v);
                }
                for (_, v) in &aux.member_slots {
                    visitor.value(v);
                }
                if let Some(bd) = &aux.builtin_data {
                    visitor.value(bd);
                }
            }
            GcTraverse::Complete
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
                Ok(val) => {
                    if !val.is_unset() {
                        visitor.value(&val);
                    }
                }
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
            for param in &f.params {
                if let Some(def) = &param.default {
                    visitor.value(def);
                }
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
            let Some((traverse_fn, _clear_fn)) = crate::gc_traverse::generator_gc_hooks() else {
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
#[allow(dead_code)] // Consumed by U14c collector and core exactness tests.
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
