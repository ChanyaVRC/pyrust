// Shared descriptor invocation support.

/// Evaluate `functools.cached_property.__get__(instance, owner)` (issue #2987).
///
/// Mirrors CPython 3.12's `functools.cached_property.__get__`:
/// - `instance is None` returns the descriptor itself;
/// - `attrname is None` raises `TypeError("Cannot use cached_property instance without calling __set_name__ on it.")`;
/// - instances without a `__dict__` (e.g. `__slots__ = ()` or built-ins) raise
///   `TypeError("No '__dict__' attribute on '<type>' instance to cache '<name>' property.")`;
/// - consults `instance.__dict__[attrname]` first so dunder-slot and explicit
///   `__get__` calls share the same cache without re-running `func`;
/// - otherwise calls `func(instance)` and stores the result under `attrname`.
pub(super) fn eval_cached_property(
    interp: &mut Interpreter,
    descriptor: &Value,
    instance: Value,
) -> Result<Value> {
    if instance.is_none() {
        return Ok(descriptor.clone());
    }
    let (func, attr_name_opt) =
        pyrust_builtins::cached_property::with_cached_property(descriptor, |s| {
            (s.func.clone(), s.attr_name.clone())
        })
        .ok_or_else(|| PyError::runtime("invalid cached_property state".to_string()))?;
    let Some(attr_name) = attr_name_opt else {
        return Err(pyrust_core::type_err!(
            "Cannot use cached_property instance without calling __set_name__ on it."
        ));
    };
    let holder = match instance.kind() {
        ValueKind::PyInstance(inst) => Some(Rc::clone(inst)),
        _ => None,
    };
    if let Some(holder) = holder {
        let inst_class = Rc::clone(&holder.borrow().class);
        if class_suppresses_instance_dict(&inst_class) {
            let class_name = inst_class.borrow().name.clone();
            let class_repr = Value::string(class_name).repr_raw();
            let attr_repr = Value::string(attr_name).repr_raw();
            return Err(pyrust_core::type_err!(
                "No '__dict__' attribute on {class_repr} instance to cache {attr_repr} property."
            ));
        }
        if let Some(cached) = holder.borrow().attrs.get(attr_name.as_str()) {
            return Ok(cached.clone());
        }
        let result = interp.call_function_expanded(
            func,
            &[ExpandedCallArg {
                name: None,
                value: instance,
            }],
        )?;
        holder.borrow_mut().attrs.insert(attr_name, result.clone());
        return Ok(result);
    }
    let type_name = value_type_name_str(&instance);
    let type_repr = Value::string(type_name).repr_raw();
    let attr_repr = Value::string(attr_name).repr_raw();
    Err(pyrust_core::type_err!(
        "No '__dict__' attribute on {type_repr} instance to cache {attr_repr} property."
    ))
}

impl Interpreter {
    /// Dispatch a direct `cached_property.__get__(instance[, owner])` call.
    pub(crate) fn call_cached_property_get(
        &mut self,
        descriptor: &Value,
        instance: Value,
    ) -> Result<Value> {
        eval_cached_property(self, descriptor, instance)
    }
}

/// Handles both `property` (BuiltinObject with fget) and user-defined
/// descriptors (PyInstance with a class `__get__` method).
pub(crate) fn call_descriptor_get(
    interp: &mut Interpreter,
    descriptor: &Value,
    instance: Value,
    owner: Value,
    // Retained for call-site clarity; messages use the property's __set_name__
    // name (`prop_name`) rather than the lookup name.
    _attr_name: &str,
) -> Result<Value> {
    // Unbound `super(cls)` descriptor (#2704): binding it to the instance
    // yields `super(cls, instance)` (mirroring CPython's `super_descr_get`).
    // Class-level access (`instance is None`) leaves it unchanged.  `owner` is
    // unused here because supercheck binds against the instance's own type.
    if let ValueKind::SuperProxyUnbound { class } = descriptor.kind() {
        let class = Rc::clone(class);
        let _ = &owner;
        return interp.bind_unbound_super(class, instance);
    }
    // `__slots__` member_descriptor: read the instance's slot storage; an unset
    // slot raises AttributeError (issue #2084).  Class-level access (`S.x`)
    // never reaches here — get_attr_class returns the descriptor itself.
    if let Some(info) = pyrust_builtins::member_descriptor::as_member_descriptor_full(descriptor) {
        if instance.is_none() {
            return Ok(
                pyrust_builtins::member_descriptor::export_member_descriptor(descriptor)
                    .unwrap_or_else(|| descriptor.clone()),
            );
        }
        member_descriptor_check_receiver(
            &info.attr_name,
            &info.owner_name,
            info.owner.as_ref(),
            &instance,
        )?;
        return member_descriptor_get(&instance, info.slot_id, &info.attr_name);
    }
    // Native read-only getset descriptors bind through their concrete owner.
    // Wrong-owner errors are consumed by iteration/hash slot acquisition, while
    // a valid numeric-subclass receiver returns the backing numeric attribute.
    if let Some(info) =
        pyrust_builtins::numeric_attrs_descriptor::as_dict_view_mapping_descriptor(descriptor)
    {
        if instance.is_none() {
            return Ok(descriptor.clone());
        }
        if pyrust_builtins::dict_views::view_kind(&instance) != Some(info.view_kind) {
            let actual = value_type_name_str(&instance);
            return Err(pyrust_core::type_err!(
                "descriptor 'mapping' for '{}' objects doesn't apply to a '{}' object",
                info.class_name,
                actual
            ));
        }
        return interp.get_attr(&instance, "mapping");
    }
    if let Some((attr_name, class_name)) =
        pyrust_builtins::numeric_attrs_descriptor::as_getset_descriptor(descriptor)
    {
        if instance.is_none() {
            return Ok(descriptor.clone());
        }
        let backing =
            effective_builtin_receiver(&instance, &[]).unwrap_or_else(|| instance.clone());
        let applies = match class_name {
            "int" => matches!(
                backing.kind(),
                ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Bool(_)
            ),
            "float" => matches!(backing.kind(), ValueKind::Float(_)),
            _ => false,
        };
        if !applies {
            let actual = value_type_name_str(&instance);
            return Err(pyrust_core::type_err!(
                "descriptor '{attr_name}' for '{class_name}' objects doesn't apply to a '{actual}' object"
            ));
        }
        if let Some(value) =
            pyrust_builtins::numeric_attrs_descriptor::numeric_tower_attr(&backing, attr_name)
        {
            return Ok(value);
        }
    }
    // property special-case: use the stored fget directly.
    if let Some((fget, partial_slot, prop_name)) =
        pyrust_builtins::property::with_property(descriptor, |s| {
            (Rc::clone(&s.fget), s.partial_slot, s.name.clone())
        })
        && partial_slot.is_none()
    {
        // Class-level access (`instance is None`, e.g. `super(B, B).prop`):
        // CPython's `property.__get__(None, owner)` returns the property
        // itself rather than invoking the getter, mirroring `B.prop`.
        if instance.is_none() {
            return Ok(descriptor.clone());
        }
        return if fget.is_none() {
            // CPython 3.12: `property 'x' of 'C' object has no getter` (issue #1845).
            // The name comes from __set_name__ (issue #1846); anonymous
            // properties (never bound in a class body) use the unnamed form.
            let owner = value_type_name_str(&instance);
            let prop_desc = property_description(interp, prop_name.as_ref())?;
            Err(pyrust_core::py_err!(
                "AttributeError",
                "{prop_desc} of '{owner}' object has no getter"
            ))
        } else {
            let getter = (*fget).clone();
            interp.call_function_expanded(
                getter,
                &[ExpandedCallArg {
                    name: None,
                    value: instance,
                }],
            )
        };
    }
    // `functools.cached_property`: validate `__set_name__` & instance `__dict__`,
    // check cache first, then invoke the wrapped accessor and stash the result
    // (issue #2944 / #2987).
    if pyrust_builtins::cached_property::is_cached_property(descriptor) {
        return eval_cached_property(interp, descriptor, instance);
    }
    // Tuple item descriptor on a tuple receiver: `instance[index]` straight
    // from the storage (anything else takes the descriptor's own `__get__`).
    if let Some(index) = pyrust_builtins::tuple_getter::index_of(descriptor)
        && let Some(item) = pyrust_builtins::tuple_getter::tuple_item(&instance, index)
    {
        return Ok(item);
    }
    // General user-defined descriptor: look up __get__ on the descriptor's class.
    if let ValueKind::PyInstance(inst) = descriptor.kind() {
        let desc_class = Rc::clone(&inst.borrow().class);
        if let Some(get_fn) = lookup_class_attr(&desc_class, "__get__") {
            let get_args = [
                ExpandedCallArg {
                    name: None,
                    value: instance,
                },
                ExpandedCallArg {
                    name: None,
                    value: owner,
                },
            ];
            // `__get__` is the one special method CPython does *not* run through
            // the descriptor protocol: `slot_tp_descr_get` resolves it with a
            // raw `_PyType_Lookup` and calls it as `get(self, obj, objtype)`.
            // See `descriptor_get_slot_raw_call` — `__set__` / `__delete__`
            // above deliberately keep the binding path (issue #2939 review).
            if let ValueKind::UserFunction(f) = get_fn.kind()
                && f.kind != UserFunctionKind::Regular
                && let Some(result) = descriptor_get_slot_raw_call(interp, f, descriptor, &get_args)
            {
                return result;
            }
            // Same raw-lookup rule for a `__get__` that is not a plain
            // function: `slot_tp_descr_get` calls whatever `_PyType_Lookup`
            // returned as `get(descr, obj, objtype)` — the descriptor itself is
            // passed positionally and is never bound a second time.  Handing
            // such a value to `invoke_class_method` instead would descriptor-
            // bind it (issue #2944), which both diverges from CPython — a
            // `__get__` that is itself a descriptor must report `'InnerGet'
            // object is not callable` — and recurses forever for a class whose
            // `__get__` is an instance of that same class.  `UserFunction` /
            // `BuiltinFunction` keep their existing `invoke_class_method` tail,
            // where binding is exactly "prepend the receiver" and so already
            // agrees with the raw 3-argument call.
            if !matches!(
                get_fn.kind(),
                ValueKind::UserFunction(_) | ValueKind::BuiltinFunction(_)
            ) {
                let mut raw_args = Vec::with_capacity(3);
                raw_args.push(ExpandedCallArg {
                    name: None,
                    value: descriptor.clone(),
                });
                raw_args.extend(get_args);
                return call_slot_value_unbound(interp, get_fn, &raw_args);
            }
            return invoke_class_method(interp, get_fn, descriptor.clone(), &get_args);
        }
    }
    // Fallback: return the descriptor itself (shouldn't happen if callers
    // check is_data_descriptor / is_non_data_descriptor first, but be safe).
    Ok(descriptor.clone())
}

/// Try to call `descriptor.__set__(instance, value)` for a data descriptor.
///
/// Returns `Some(Ok(()))` if the descriptor handled the set,
/// `Some(Err(_))` if it raised, or `None` if the class attribute is not a
/// data descriptor (caller should fall through to instance dict write).
fn call_descriptor_set(
    interp: &mut Interpreter,
    class_val: &Value,
    instance: Value,
    value: Value,
    // Retained for call-site clarity; messages use the property's __set_name__
    // name (`prop_name`) rather than the lookup name.
    _attr_name: &str,
) -> Result<Option<Result<()>>> {
    // `__slots__` member_descriptor: store into the instance's slot storage
    // (issue #2084).
    if let Some(info) = pyrust_builtins::member_descriptor::as_member_descriptor_full(class_val) {
        member_descriptor_check_receiver(
            &info.attr_name,
            &info.owner_name,
            info.owner.as_ref(),
            &instance,
        )?;
        if let ValueKind::PyInstance(inst) = instance.kind() {
            inst.borrow_mut()
                .attrs
                .insert_member_slot(info.slot_id, value);
            return Ok(Some(Ok(())));
        }
        return Ok(Some(Ok(())));
    }
    // property special-case.
    if let Some((fset, partial_slot, prop_name)) =
        pyrust_builtins::property::with_property(class_val, |s| {
            (Rc::clone(&s.fset), s.partial_slot, s.name.clone())
        })
        && partial_slot.is_none()
    {
        return Ok(Some(if fset.is_none() {
            // CPython 3.12: `property 'x' of 'C' object has no setter` (issue #1845).
            // The name comes from __set_name__ (issue #1846); anonymous
            // properties (never bound in a class body) use the unnamed form.
            let owner = value_type_name_str(&instance);
            let prop_desc = property_description(interp, prop_name.as_ref())?;
            Err(pyrust_core::py_err!(
                "AttributeError",
                "{prop_desc} of '{owner}' object has no setter"
            ))
        } else {
            let setter = (*fset).clone();
            interp.call_function_expanded(
                setter,
                &[
                    ExpandedCallArg {
                        name: None,
                        value: instance,
                    },
                    ExpandedCallArg { name: None, value },
                ],
            )?;
            Ok(())
        }));
    }
    // General user-defined data descriptor: look up __set__ on the descriptor's class.
    if let ValueKind::PyInstance(inst) = class_val.kind() {
        let desc_class = Rc::clone(&inst.borrow().class);
        if let Some(set_fn) = lookup_class_attr(&desc_class, "__set__") {
            let result = invoke_class_method(
                interp,
                set_fn,
                class_val.clone(),
                &[
                    ExpandedCallArg {
                        name: None,
                        value: instance,
                    },
                    ExpandedCallArg { name: None, value },
                ],
            );
            return Ok(Some(result.map(|_| ())));
        }
        // CPython: a descriptor with __delete__ but no __set__ is still a data
        // descriptor and blocks assignment.  Raise AttributeError: __set__
        // (CPython's exact message) rather than falling through to instance dict.
        if lookup_class_attr(&desc_class, "__delete__").is_some() {
            return Ok(Some(Err(pyrust_core::py_err!("AttributeError", "__set__"))));
        }
    }
    Ok(None)
}

/// Try to call `descriptor.__delete__(instance)` for a data descriptor.
///
/// Returns `Some(Ok(()))` if handled, `Some(Err(_))` if it raised, or
/// `None` if no `__delete__` is found (caller falls through to instance
/// dict removal).
fn call_descriptor_delete(
    interp: &mut Interpreter,
    class_val: &Value,
    instance: Value,
    // Retained for call-site clarity; messages use the property's __set_name__
    // name (`prop_name`) rather than the lookup name.
    _attr_name: &str,
) -> Result<Option<Result<()>>> {
    // `__slots__` member_descriptor: clear the instance's slot storage; an
    // already-unset slot raises AttributeError (issue #2084).
    if let Some(info) = pyrust_builtins::member_descriptor::as_member_descriptor_full(class_val) {
        member_descriptor_check_receiver(
            &info.attr_name,
            &info.owner_name,
            info.owner.as_ref(),
            &instance,
        )?;
        if let ValueKind::PyInstance(inst) = instance.kind() {
            let removed = inst
                .borrow_mut()
                .attrs
                .shift_remove_member_slot(info.slot_id)
                .is_some();
            if !removed {
                // CPython's `member_delete` raises AttributeError with just the
                // slot name as the message (not the full "'C' object has no
                // attribute 'x'" form), issue #2084.
                let slot = &info.attr_name;
                return Ok(Some(Err(pyrust_core::py_err!("AttributeError", "{slot}"))));
            }
        }
        return Ok(Some(Ok(())));
    }
    // property special-case.
    if let Some((fdel, partial_slot, prop_name)) =
        pyrust_builtins::property::with_property(class_val, |s| {
            (Rc::clone(&s.fdel), s.partial_slot, s.name.clone())
        })
        && partial_slot.is_none()
    {
        return Ok(Some(if fdel.is_none() {
            // CPython 3.12: `property 'x' of 'C' object has no deleter` (issue #1845).
            // The name comes from __set_name__ (issue #1846); anonymous
            // properties (never bound in a class body) use the unnamed form.
            let owner = value_type_name_str(&instance);
            let prop_desc = property_description(interp, prop_name.as_ref())?;
            Err(pyrust_core::py_err!(
                "AttributeError",
                "{prop_desc} of '{owner}' object has no deleter"
            ))
        } else {
            let deleter = (*fdel).clone();
            interp.call_function_expanded(
                deleter,
                &[ExpandedCallArg {
                    name: None,
                    value: instance,
                }],
            )?;
            Ok(())
        }));
    }
    // General user-defined data descriptor: look up __delete__ on the descriptor's class.
    if let ValueKind::PyInstance(inst) = class_val.kind() {
        let desc_class = Rc::clone(&inst.borrow().class);
        if let Some(del_fn) = lookup_class_attr(&desc_class, "__delete__") {
            let result = invoke_class_method(
                interp,
                del_fn,
                class_val.clone(),
                &[ExpandedCallArg {
                    name: None,
                    value: instance,
                }],
            );
            return Ok(Some(result.map(|_| ())));
        }
    }
    Ok(None)
}

/// Compute the MRO (method resolution order) for a class using C3 linearization.
///
/// Implements the C3 superclass linearization algorithm as used by CPython:
///
///   L[C(B1, B2, ...)] = C + merge(L[B1], L[B2], ..., [B1, B2, ...])
///
/// The merge operation repeatedly selects the head of the first list whose
/// head does not appear in the tail of any other list.  If no such head
/// exists the bases are inconsistent and a TypeError is returned.
///
/// Used by both `__mro__` (returns a tuple) and `mro()` (returns a list).
pub(super) fn class_mro_items(class: &Rc<RefCell<PyClass>>) -> Result<Vec<Value>> {
    /// Compute L[c] recursively.  Returns a `Vec` of class pointers in MRO
    /// order; the first element is always `c` itself and the last element is
    /// always `object`.
    fn c3_linearize(
        c: &Rc<RefCell<PyClass>>,
        obj: &Rc<RefCell<PyClass>>,
        obj_ptr: *const RefCell<PyClass>,
    ) -> Result<Vec<Rc<RefCell<PyClass>>>> {
        if Rc::as_ptr(c) == obj_ptr {
            return Ok(vec![Rc::clone(obj)]);
        }

        let (base, extra_bases) = {
            let borrowed = c.borrow();
            (borrowed.base.clone(), borrowed.extra_bases.clone())
        };

        // Collect all direct bases in declaration order.
        let mut all_bases: Vec<Rc<RefCell<PyClass>>> = Vec::new();
        if let Some(ref b) = base {
            all_bases.push(Rc::clone(b));
        }
        for eb in &extra_bases {
            all_bases.push(Rc::clone(eb));
        }

        if all_bases.is_empty() {
            // No explicit bases: implicitly inherits from `object`, so L[c] = [c, object].
            return Ok(vec![Rc::clone(c), Rc::clone(obj)]);
        }

        // Build the lists to merge: L[B1], L[B2], ..., [B1, B2, ...]
        let mut lists: Vec<Vec<Rc<RefCell<PyClass>>>> = Vec::new();
        for b in &all_bases {
            lists.push(c3_linearize(b, obj, obj_ptr)?);
        }
        // The final list is the sequence of direct bases.
        lists.push(all_bases.clone());

        // C3 merge.
        let mut result: Vec<Rc<RefCell<PyClass>>> = vec![Rc::clone(c)];
        loop {
            // Remove all empty lists.
            lists.retain(|l| !l.is_empty());
            if lists.is_empty() {
                break;
            }

            // Find a good head: first element of some list that does not
            // appear in the tail of any other list.  Because L[object] = [object]
            // and every other class's linearization ends with `object`, standard
            // C3 merge guarantees `object` is always chosen last and rejects
            // inconsistent hierarchies such as `(object, Sub)`.
            let mut chosen: Option<Rc<RefCell<PyClass>>> = None;
            'outer: for list in &lists {
                let head_ptr = Rc::as_ptr(&list[0]);
                // Check that head_ptr does not appear in the tail of any list.
                for other in &lists {
                    for tail_item in other.iter().skip(1) {
                        if Rc::as_ptr(tail_item) == head_ptr {
                            continue 'outer;
                        }
                    }
                }
                chosen = Some(Rc::clone(&list[0]));
                break;
            }

            let chosen = match chosen {
                Some(c) => c,
                None => {
                    // No consistent linearization exists.  CPython's
                    // `set_mro_error` names the heads of the sequences still
                    // left to merge (deduplicated, in sequence order), not the
                    // class's direct bases.
                    let mut head_ptrs: Vec<*const RefCell<PyClass>> = Vec::new();
                    let mut base_names: Vec<String> = Vec::new();
                    for list in &lists {
                        let head = &list[0];
                        let ptr = Rc::as_ptr(head);
                        if !head_ptrs.contains(&ptr) {
                            head_ptrs.push(ptr);
                            base_names.push(head.borrow().name.clone());
                        }
                    }
                    let bases_str = base_names.join(", ");
                    return Err(pyrust_core::type_err!(
                        "Cannot create a consistent method resolution\norder (MRO) for bases {bases_str}"
                    ));
                }
            };

            let chosen_ptr = Rc::as_ptr(&chosen);
            result.push(chosen);
            // Remove chosen from the front of every list where it appears.
            for list in &mut lists {
                if !list.is_empty() && Rc::as_ptr(&list[0]) == chosen_ptr {
                    list.remove(0);
                }
            }
        }

        Ok(result)
    }

    let obj = object_class_singleton();
    let obj_ptr = Rc::as_ptr(&obj);
    let mro = c3_linearize(class, &obj, obj_ptr)?;
    debug_assert!(
        mro.last().is_some_and(|c| Rc::as_ptr(c) == obj_ptr),
        "C3 linearization must always place `object` last"
    );

    Ok(mro.into_iter().map(Value::py_class).collect())
}

/// Index in `mro` at which a `super()` lookup should begin: the entry *after*
/// `class` (found by pointer identity), or `0` if `class` is not present.
///
/// Shared by the instance and classmethod `super()` paths, which both walk the
/// receiver's full MRO from the position following the defining class
/// (cooperative multiple inheritance).
fn mro_search_start(mro: &[Value], class: &Rc<RefCell<PyClass>>) -> usize {
    let class_ptr = Rc::as_ptr(class);
    mro.iter()
        .position(|v| match v.kind() {
            ValueKind::PyClass(c) => Rc::as_ptr(c) == class_ptr,
            _ => false,
        })
        .map(|i| i + 1)
        .unwrap_or(0)
}

/// The raw class attribute an instance-bound `super(class, obj).name` lookup
/// selects: the value stored under `name` by the first class *after* `class`
/// in the MRO of `instance_class` (`type(obj)`) that defines it, before any
/// descriptor binding. `Ok(None)` when no class on that tail defines `name`.
///
/// This is the single MRO walk shared by `super` attribute access and the
/// fused `super().name(...)` call (#3424), so both always agree on which
/// attribute a lookup resolves to.
fn super_instance_mro_lookup(
    instance_class: &Rc<RefCell<PyClass>>,
    class: &Rc<RefCell<PyClass>>,
    name: &str,
) -> Result<Option<Value>> {
    let mro = class_mro_items(instance_class)?;
    // Find `class` in the MRO, then search from the next entry.
    let start = mro_search_start(&mro, class);
    for mro_entry in mro.iter().skip(start) {
        let ValueKind::PyClass(entry_class) = mro_entry.kind() else {
            continue;
        };
        let value = entry_class.borrow().attrs.get(name).cloned().or_else(|| {
            super::builtin_methods::primitive_class_direct_object_dunder(entry_class, name)
                .map(Value::builtin_function)
        });
        if value.is_some() {
            return Ok(value);
        }
    }
    Ok(None)
}

/// Resolve a zero-argument `super().name` whose result is a plain bound
/// method, without building the `super` object or the bound method (#3424).
///
/// `start_class` is the frame's `__class__` cell and `instance` its first
/// argument. Returns the unbound Python function exactly when the generic
/// sequence — `super(start_class, instance)` followed by attribute access —
/// would succeed and produce `function.__get__(instance)`:
///
/// - `instance` is an instance of `start_class` (the `super(type, obj)` check);
/// - `name` is not one of the attributes a `super` object answers itself;
/// - the MRO walk above selects a regular Python function, which `super`
///   binds to `instance`. A `classmethod`, `staticmethod`, `property`, any
///   other descriptor, a builtin, or a missing name all return `None`.
///
/// `None` never means failure: the caller then runs the generic sequence,
/// which produces the right value or raises the right exception. Like every
/// class-attribute read in this domain, the walk runs no Python code.
pub(crate) fn super_plain_method(
    start_class: &Rc<RefCell<PyClass>>,
    instance: &Rc<RefCell<PyInstance>>,
    name: &str,
) -> Option<Value> {
    // `__class__` / `__doc__` are answered by `get_attr` before it reaches the
    // `super` lookup; the other three are the `super` object's own members.
    if matches!(
        name,
        "__class__" | "__doc__" | "__thisclass__" | "__self__" | "__self_class__"
    ) {
        return None;
    }
    let instance_class = Rc::clone(&instance.borrow().class);
    if !class_is_subclass_of(&instance_class, start_class) {
        return None;
    }
    let value = super_instance_mro_lookup(&instance_class, start_class, name).ok()??;
    match value.kind() {
        ValueKind::UserFunction(function) if function.kind == UserFunctionKind::Regular => {}
        _ => return None,
    }
    Some(value)
}

/// Returns the list of direct subclasses of `class`, pruning stale weak refs.
/// Used by `__subclasses__()` dispatch (issue #1354).
pub(super) fn class_direct_subclasses(class: &Rc<RefCell<PyClass>>) -> Vec<Value> {
    let borrowed = class.borrow();
    let mut subclasses = borrowed.subclasses.borrow_mut();
    // Retain only live weak refs and collect as Values.
    let mut result = Vec::new();
    subclasses.retain(|weak| {
        if let Some(rc) = weak.upgrade() {
            result.push(Value::py_class(rc));
            true
        } else {
            false
        }
    });
    result
}
