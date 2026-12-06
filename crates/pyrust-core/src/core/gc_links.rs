// ─────────────────────────────────────────────────────────────────────────────
// GC tracking-registry glue for the representation types (U14b).
//
// The registry itself (`gc_registry.rs`) only knows payload addresses and
// `GcKind`s. Reaching a payload's `GcLink` and turning a registered address
// back into a strong `Value` needs the private representation, so both live
// here, inside `object_model`.
// ─────────────────────────────────────────────────────────────────────────────

impl GcTracked for ListInner {
    const KIND: GcKind = GcKind::List;

    #[inline(always)]
    fn gc_link(&self) -> Option<&GcLink> {
        Some(&self.gc)
    }
}

impl GcTracked for SetInner {
    const KIND: GcKind = GcKind::Set;

    #[inline(always)]
    fn gc_link(&self) -> Option<&GcLink> {
        Some(&self.gc)
    }
}

impl GcTracked for UserFunction {
    const KIND: GcKind = GcKind::Function;

    #[inline(always)]
    fn gc_link(&self) -> Option<&GcLink> {
        Some(&self.gc)
    }
}

impl GcTracked for GeneratorCell {
    const KIND: GcKind = GcKind::Generator;

    #[inline(always)]
    fn gc_link(&self) -> Option<&GcLink> {
        Some(&self.gc)
    }
}

impl GcTracked for RefCell<PyDict> {
    const KIND: GcKind = GcKind::Dict;

    #[inline(always)]
    fn gc_link(&self) -> Option<&GcLink> {
        // SAFETY: the link is a `Cell`, written only through this shared
        // reference; `try_borrow_unguarded` proves no `&mut PyDict` is live.
        unsafe { self.try_borrow_unguarded() }
            .ok()
            .map(|dict| &dict.gc)
    }
}

impl GcTracked for RefCell<PyInstance> {
    const KIND: GcKind = GcKind::Instance;

    #[inline(always)]
    fn gc_link(&self) -> Option<&GcLink> {
        // SAFETY: as for `RefCell<PyDict>`; the link lives in `InstanceAttrs`
        // so the many `PyInstance { class, attrs }` literals stay unchanged.
        unsafe { self.try_borrow_unguarded() }
            .ok()
            .map(|instance| &instance.attrs.gc)
    }
}

impl GcTracked for RefCell<PyClass> {
    const KIND: GcKind = GcKind::Class;

    #[inline(always)]
    fn gc_link(&self) -> Option<&GcLink> {
        // SAFETY: as for `RefCell<PyDict>`; the link is `PyClass::gc`, which
        // untracks itself when the class body is dropped (U14d).
        unsafe { self.try_borrow_unguarded() }
            .ok()
            .map(|class| &*class.gc)
    }
}

/// Materialize a strong `Value` for a registered payload.
///
/// # Safety
/// `addr` must be the `Rc::as_ptr` of a live payload of `kind`, as recorded by
/// the registry (an entry is removed before its payload is freed).
unsafe fn value_from_gc_payload(kind: GcKind, addr: usize) -> Value {
    unsafe {
        match kind {
            GcKind::List => {
                let ptr = addr as *const ListInner;
                Rc::increment_strong_count(ptr);
                Value::list_from_rc(Rc::from_raw(ptr))
            }
            GcKind::Dict => {
                let ptr = addr as *const RefCell<PyDict>;
                Rc::increment_strong_count(ptr);
                Value::dict_shared(Rc::from_raw(ptr))
            }
            GcKind::Set => {
                let ptr = addr as *const SetInner;
                Rc::increment_strong_count(ptr);
                Value::set_shared(Rc::from_raw(ptr))
            }
            GcKind::Instance => {
                let ptr = addr as *const RefCell<PyInstance>;
                Rc::increment_strong_count(ptr);
                Value::py_instance(Rc::from_raw(ptr))
            }
            GcKind::Function => {
                let ptr = addr as *const UserFunction;
                Rc::increment_strong_count(ptr);
                Value::user_function(Rc::from_raw(ptr))
            }
            GcKind::Generator => {
                let ptr = addr as *const GeneratorCell;
                Rc::increment_strong_count(ptr);
                Value::generator_shared(Rc::from_raw(ptr))
            }
            GcKind::Class => {
                let ptr = addr as *const RefCell<PyClass>;
                Rc::increment_strong_count(ptr);
                Value::py_class(Rc::from_raw(ptr))
            }
        }
    }
}

/// Every tracked object of `generation` (`0..=2`, or
/// [`GC_PERMANENT_GENERATION`]) as a strong `Value`, oldest first: the
/// registry side of `gc.get_objects(generation)`.
///
/// Empty once the registry is poisoned (a link failed to round-trip), since
/// an entry may then name a freed payload.
pub fn gc_generation_values(generation: usize) -> Vec<Value> {
    if generation > GC_PERMANENT_GENERATION || crate::gc_registry::gc_registry_poisoned() {
        return Vec::new();
    }
    #[cfg(debug_assertions)]
    debug_assert_eq!(
        crate::gc_registry::gc_invalid_link_count(),
        0,
        "gc registry entry does not round-trip to its payload link"
    );
    gc_generation_payloads(generation)
        .into_iter()
        // SAFETY: the snapshot was taken just now and nothing has run since;
        // registered payloads are live until their `Drop` untracks them.
        .map(|(kind, addr)| unsafe { value_from_gc_payload(kind, addr) })
        .collect()
}

/// The registry address (`Rc::as_ptr` of the payload) `value` would be
/// tracked under, if its type is trackable. Lets callers match values found
/// elsewhere against registry snapshots without borrowing the payload.
pub fn gc_value_payload_addr(value: &Value) -> Option<usize> {
    if value.is_float() || value.is_unset() || value.is_not_implemented() || value.is_ellipsis() {
        return None;
    }
    match top16(value.0) {
        TAG_LIST => Some(unsafe { value.list_inner_ptr() } as usize),
        TAG_OPAQUE => match unsafe { &*value.opaque_ptr() } {
            Opaque::Dict(rc) => Some(Rc::as_ptr(rc) as usize),
            Opaque::Set(rc) => Some(Rc::as_ptr(rc) as usize),
            Opaque::PyInstance(rc) => Some(Rc::as_ptr(rc) as usize),
            Opaque::UserFunction(rc) => Some(Rc::as_ptr(rc) as usize),
            Opaque::Generator(rc) => Some(Rc::as_ptr(rc) as usize),
            Opaque::PyClass(rc) => Some(Rc::as_ptr(rc) as usize),
            _ => None,
        },
        _ => None,
    }
}

/// Registry addresses of every tracked object in `generation`.
pub fn gc_generation_payload_addrs(generation: usize) -> Vec<usize> {
    gc_generation_payloads(generation)
        .into_iter()
        .map(|(_, addr)| addr)
        .collect()
}
