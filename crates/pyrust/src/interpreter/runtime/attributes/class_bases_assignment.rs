// `Cls.__bases__ = (...)` (CPython `type_set_bases`).
//
// A class's direct bases live in `PyClass::base` / `extra_bases`; the MRO is
// derived from them on demand, and every class-keyed cache (attribute and
// method inline caches, `super()` caches, construction plans, `isinstance`
// plans) is stamped with the class mutation version plus the global class
// epoch.  Re-parenting a class therefore has to publish both: bump the class
// version and the epoch after the swap, so descendants and anything resolved
// through the old MRO re-resolve instead of serving a stale hit.

/// Built-in exception families whose C struct adds fields beyond
/// `PyBaseExceptionObject`.  Two exception classes share an instance layout
/// exactly when their nearest extended ancestor (or the plain base layout)
/// agrees.
const EXTENDED_EXCEPTION_LAYOUTS: &[&str] = &[
    "OSError",
    "SyntaxError",
    "SystemExit",
    "StopIteration",
    "ImportError",
    "UnicodeDecodeError",
    "UnicodeEncodeError",
    "UnicodeTranslateError",
    "AttributeError",
    "NameError",
    "BaseExceptionGroup",
    "ExceptionGroup",
];

/// The exception instance-layout family of `class`, or `None` when no
/// built-in exception sits on its primary-base chain.
fn exception_layout_family(class: &Rc<RefCell<PyClass>>) -> Option<&'static str> {
    let mut current = Rc::clone(class);
    let mut saw_exception = false;
    loop {
        let (exception, base) = {
            let borrowed = current.borrow();
            (borrowed.builtin_exception_name, borrowed.base.clone())
        };
        if let Some(name) = exception {
            saw_exception = true;
            if let Some(family) = EXTENDED_EXCEPTION_LAYOUTS.iter().find(|f| **f == name) {
                return Some(family);
            }
        }
        match base {
            Some(base) => current = base,
            None => return saw_exception.then_some("BaseException"),
        }
    }
}

/// Whether instances of `class` are freed through the GC allocator
/// (`PyObject_GC_Del`) rather than `PyObject_Del`.  CPython rejects `__bases__`
/// assignments across that boundary with "deallocator differs".
fn class_uses_gc_dealloc(class: &Rc<RefCell<PyClass>>) -> bool {
    use pyrust_core::CanonicalClassTag as Tag;
    let (tag, exception, slots, base, extra_bases) = {
        let borrowed = class.borrow();
        (
            borrowed.canonical_tag,
            borrowed.builtin_exception_name,
            borrowed.slots.clone(),
            borrowed.base.clone(),
            borrowed.extra_bases.clone(),
        )
    };
    if let Some(tag) = tag {
        return !matches!(
            tag,
            Tag::Object
                | Tag::Bool
                | Tag::Bytearray
                | Tag::Bytes
                | Tag::Complex
                | Tag::Ellipsis
                | Tag::Float
                | Tag::Int
                | Tag::NoneType
                | Tag::NotImplementedType
                | Tag::Str
        );
    }
    if exception.is_some() {
        return true;
    }
    class_layout_features(class).0
        || slots.is_some_and(|names| {
            names
                .iter()
                .any(|name| name != "__dict__" && name != "__weakref__")
        })
        || base
            .iter()
            .chain(extra_bases.iter())
            .any(class_uses_gc_dealloc)
}

/// CPython `best_base`: the first base whose solid (layout-defining) ancestor
/// is the most derived one; unrelated solid bases are a layout conflict.
fn best_base_of(bases: &[Rc<RefCell<PyClass>>]) -> Result<Rc<RefCell<PyClass>>> {
    let object = object_class_singleton();
    let mut winner: Option<Rc<RefCell<PyClass>>> = None;
    let mut best: Option<Rc<RefCell<PyClass>>> = None;
    for base in bases {
        if let Some(name) = crate::interpreter::non_subclassable_builtin_name(base) {
            return Err(pyrust_core::type_err!(
                "type '{name}' is not an acceptable base type"
            ));
        }
        let candidate = crate::interpreter::solid_base(base).unwrap_or_else(|| Rc::clone(&object));
        match &winner {
            None => {
                winner = Some(candidate);
                best = Some(Rc::clone(base));
            }
            Some(current) => {
                if crate::interpreter::class_is_subclass_of(current, &candidate) {
                    // The current winner already subsumes this layout.
                } else if crate::interpreter::class_is_subclass_of(&candidate, current) {
                    winner = Some(candidate);
                    best = Some(Rc::clone(base));
                } else {
                    return Err(pyrust_core::type_err!(
                        "multiple bases have instance lay-out conflict"
                    ));
                }
            }
        }
    }
    best.ok_or_else(|| pyrust_core::type_err!("bases must be types"))
}

/// The direct-base list of `class` as written in `__bases__` (an absent base
/// means `object`).
fn class_direct_bases(class: &Rc<RefCell<PyClass>>) -> Vec<Rc<RefCell<PyClass>>> {
    let borrowed = class.borrow();
    match &borrowed.base {
        None => vec![object_class_singleton()],
        Some(base) => std::iter::once(Rc::clone(base))
            .chain(borrowed.extra_bases.iter().cloned())
            .collect(),
    }
}

/// `tp_name` spelling used in CPython's `__bases__ assignment` diagnostics.
fn bases_assignment_type_name(class: &Rc<RefCell<PyClass>>) -> String {
    let borrowed = class.borrow();
    borrowed
        .error_name
        .map_or_else(|| borrowed.name.clone(), str::to_string)
}

/// CPython `compatible_for_assignment(old_base, new_base, "__bases__")`.
fn check_bases_assignment_layout(
    old_best: &Rc<RefCell<PyClass>>,
    new_best: &Rc<RefCell<PyClass>>,
) -> Result<()> {
    if class_uses_gc_dealloc(old_best) != class_uses_gc_dealloc(new_best) {
        return Err(pyrust_core::type_err!(
            "__bases__ assignment: '{}' deallocator differs from '{}'",
            bases_assignment_type_name(new_best),
            bases_assignment_type_name(old_best)
        ));
    }
    let compatible = match (
        exception_layout_family(old_best),
        exception_layout_family(new_best),
    ) {
        (Some(old_family), Some(new_family)) => old_family == new_family,
        _ => instance_layouts_compatible(old_best, new_best),
    };
    if !compatible {
        return Err(pyrust_core::type_err!(
            "__bases__ assignment: '{}' object layout differs from '{}'",
            bases_assignment_type_name(new_best),
            bases_assignment_type_name(old_best)
        ));
    }
    Ok(())
}

/// Recompute the MRO of `class` and every transitive subclass, so an
/// inconsistent hierarchy is reported before the new bases are committed.
fn validate_mro_hierarchy(class: &Rc<RefCell<PyClass>>) -> Result<()> {
    let mut seen: Vec<Rc<RefCell<PyClass>>> = Vec::new();
    let mut pending = vec![Rc::clone(class)];
    while let Some(current) = pending.pop() {
        if seen.iter().any(|known| Rc::ptr_eq(known, &current)) {
            continue;
        }
        class_mro_items(&current)?;
        for sub in class_direct_subclasses(&current) {
            if let ValueKind::PyClass(sub) = sub.kind() {
                pending.push(Rc::clone(sub));
            }
        }
        seen.push(current);
    }
    Ok(())
}

/// Drop `class` from `base`'s weak subclass registry.
fn unregister_subclass(base: &Rc<RefCell<PyClass>>, class: &Rc<RefCell<PyClass>>) {
    let base = base.borrow();
    base.subclasses
        .borrow_mut()
        .retain(|weak| weak.upgrade().is_some_and(|rc| !Rc::ptr_eq(&rc, class)));
}

impl Interpreter {
    /// `Cls.__bases__ = value` for a mutable (heap) class.
    pub(crate) fn assign_class_bases(
        &mut self,
        class: &Rc<RefCell<PyClass>>,
        value: &Value,
    ) -> Result<()> {
        let class_name = class.borrow().name.clone();
        let Some(items) = value.as_tuple() else {
            return Err(pyrust_core::type_err!(
                "can only assign tuple to {class_name}.__bases__, not {}",
                pyrust_core::builtin_type_name(value)
            ));
        };
        if items.is_empty() {
            return Err(pyrust_core::type_err!(
                "can only assign non-empty tuple to {class_name}.__bases__, not ()"
            ));
        }
        let mut new_bases: Vec<Rc<RefCell<PyClass>>> = Vec::with_capacity(items.len());
        for item in items {
            let ValueKind::PyClass(base) = item.kind() else {
                return Err(pyrust_core::type_err!(
                    "{class_name}.__bases__ must be tuple of classes, not '{}'",
                    pyrust_core::builtin_type_name(item)
                ));
            };
            if crate::interpreter::class_is_subclass_of(base, class) {
                return Err(pyrust_core::type_err!(
                    "a __bases__ item causes an inheritance cycle"
                ));
            }
            new_bases.push(Rc::clone(base));
        }
        let old_bases = class_direct_bases(class);
        let new_best = best_base_of(&new_bases)?;
        let old_best = best_base_of(&old_bases).unwrap_or_else(|_| Rc::clone(&old_bases[0]));
        check_bases_assignment_layout(&old_best, &new_best)?;
        for (index, base) in new_bases.iter().enumerate() {
            if new_bases[..index].iter().any(|seen| Rc::ptr_eq(seen, base)) {
                return Err(pyrust_core::type_err!(
                    "duplicate base class {}",
                    base.borrow().name
                ));
            }
        }

        let (previous_base, previous_extra) = {
            let borrowed = class.borrow();
            (borrowed.base.clone(), borrowed.extra_bases.clone())
        };
        // `(object,)` is the canonical shape of "no explicit base".
        let only_object = new_bases.len() == 1
            && new_bases[0].borrow().canonical_tag == Some(pyrust_core::CanonicalClassTag::Object);
        {
            let mut borrowed = class.borrow_mut();
            if only_object {
                borrowed.base = None;
                borrowed.extra_bases = Vec::new();
            } else {
                let mut iter = new_bases.iter().cloned();
                borrowed.base = iter.next();
                borrowed.extra_bases = iter.collect();
            }
            borrowed.bump_mutation_version();
        }
        pyrust_core::bump_class_epoch();
        if let Err(error) = validate_mro_hierarchy(class) {
            {
                let mut borrowed = class.borrow_mut();
                borrowed.base = previous_base;
                borrowed.extra_bases = previous_extra;
                borrowed.bump_mutation_version();
            }
            pyrust_core::bump_class_epoch();
            return Err(error);
        }
        for old in &old_bases {
            unregister_subclass(old, class);
        }
        if !only_object {
            for base in &new_bases {
                base.borrow()
                    .subclasses
                    .borrow_mut()
                    .push(Rc::downgrade(class));
            }
        }
        Ok(())
    }
}
