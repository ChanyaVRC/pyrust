// CPython's `type_new` / `type_call` for the dynamic class constructors
// (`type(name, bases, ns, **kw)` and `type.__new__(meta, name, bases, ns, **kw)`):
// argument validation, `_PyType_CalculateMetaclass`, delegation to a more
// derived metaclass `__new__`, and the `type.__call__` `__init__` step.

/// The `ns` argument of `type.__new__`, as ordered string-keyed attributes.
/// Accepts a real `dict` or a `dict` subclass instance (a `__prepare__`
/// result) through its backing store; CPython rejects a `mappingproxy`.
/// `None` when the value is neither.
fn type_new_namespace_attrs(ns: &Value) -> Option<IndexMap<String, Value>> {
    let mut attrs: IndexMap<String, Value> = IndexMap::new();
    let backing;
    let mut source = ns;
    if ns.as_dict().is_none()
        && let Some(found) = crate::interpreter::builtin_data_backing(ns)
        && found.as_dict().is_some()
    {
        backing = found;
        source = &backing;
    }
    if let Some(map) = source.as_dict() {
        for (k, v) in map.iter() {
            if let PyKey::Str(key) = k
                && let Some(key) = key.as_str()
            {
                attrs.insert(key.to_owned(), v.clone());
            }
        }
        return Some(attrs);
    }
    None
}

impl Interpreter {
    /// `type.__new__(metatype, name, bases, ns, **kwds)` (CPython `type_new`).
    ///
    /// `args` holds the positional `name, bases, ns` followed by the keyword
    /// arguments (forwarded to `__init_subclass__`, or to a more derived
    /// metaclass `__new__`).  The most derived metaclass among `metatype` and
    /// the bases' metaclasses wins: when it overrides `__new__` the call is
    /// handed to it, otherwise the class is created with it as its metatype.
    pub(crate) fn type_new_dispatch(
        &mut self,
        metatype: Rc<RefCell<PyClass>>,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        let positional: Vec<&ExpandedCallArg> = args.iter().filter(|a| a.name.is_none()).collect();
        if positional.len() != 3 {
            return Err(pyrust_core::type_err!(
                "type.__new__() takes exactly 3 arguments ({} given)",
                positional.len()
            ));
        }
        let name_val = &positional[0].value;
        let bases_val = &positional[1].value;
        let ns_val = &positional[2].value;
        let kwargs: Vec<ExpandedCallArg> =
            args.iter().filter(|a| a.name.is_some()).cloned().collect();

        let Some(name) = name_val.as_str().map(str::to_owned) else {
            return Err(pyrust_core::type_err!(
                "type.__new__() argument 1 must be str, not {}",
                value_type_name_str(name_val)
            ));
        };
        let base_values: Vec<Value> = if let Some(items) = bases_val.as_tuple() {
            items.to_vec()
        } else if let Some(backing) = crate::interpreter::builtin_data_backing(bases_val)
            && let Some(items) = backing.as_tuple()
        {
            items.to_vec()
        } else {
            return Err(pyrust_core::type_err!(
                "type.__new__() argument 2 must be tuple, not {}",
                value_type_name_str(bases_val)
            ));
        };
        let Some(attrs) = type_new_namespace_attrs(ns_val) else {
            return Err(pyrust_core::type_err!(
                "type.__new__() argument 3 must be dict, not {}",
                value_type_name_str(ns_val)
            ));
        };

        // `type()` does no `__mro_entries__` resolution.
        for entry in &base_values {
            if !matches!(entry.kind(), ValueKind::PyClass(_))
                && self.get_attr(entry, "__mro_entries__").is_ok()
            {
                return Err(pyrust_core::type_err!(
                    "type() doesn't support MRO entry resolution; use types.new_class()"
                ));
            }
        }

        // `_PyType_CalculateMetaclass`.
        let mut winner = Rc::clone(&metatype);
        for entry in &base_values {
            let entry_meta = match value_class(entry).kind() {
                ValueKind::PyClass(class) => Rc::clone(class),
                _ => continue,
            };
            if class_is_subclass_of(&winner, &entry_meta) {
                continue;
            }
            if class_is_subclass_of(&entry_meta, &winner) {
                winner = entry_meta;
                continue;
            }
            return Err(pyrust_core::type_err!(
                "metaclass conflict: the metaclass of a derived class must be a \
                 (non-strict) subclass of the metaclasses of all its bases"
            ));
        }
        if !Rc::ptr_eq(&winner, &metatype)
            && let Some(new_val) = lookup_class_attr(&winner, "__new__")
            && !crate::interpreter::value_is_canonical_slot(
                &new_val,
                crate::interpreter::CanonicalSlot::TypeNew,
            )
        {
            // Pass the construction to the more derived metaclass.
            return self.call_metaclass_new(&winner, new_val, args);
        }

        let mut base: Option<Rc<RefCell<PyClass>>> = None;
        let mut extra_bases: Vec<Rc<RefCell<PyClass>>> = Vec::new();
        for (i, entry) in base_values.iter().enumerate() {
            let ValueKind::PyClass(class) = entry.kind() else {
                return Err(pyrust_core::type_err!("bases must be types"));
            };
            let class = Rc::clone(class);
            if let Some(type_name) = crate::interpreter::non_subclassable_builtin_name(&class) {
                return Err(pyrust_core::type_err!(
                    "type '{type_name}' is not an acceptable base type"
                ));
            }
            if i == 0 {
                base = Some(class);
            } else {
                extra_bases.push(class);
            }
        }
        {
            let all_bases: Vec<_> = base.iter().chain(extra_bases.iter()).cloned().collect();
            for (index, class) in all_bases.iter().enumerate() {
                if all_bases[..index]
                    .iter()
                    .any(|seen| Rc::ptr_eq(seen, class))
                {
                    return Err(pyrust_core::type_err!(
                        "duplicate base class {}",
                        class.borrow().name
                    ));
                }
            }
            if crate::interpreter::bases_have_layout_conflict(&all_bases) {
                return Err(pyrust_core::type_err!(
                    "multiple bases have instance lay-out conflict"
                ));
            }
        }
        // `type` itself is the default metatype and is represented as `None`;
        // only a custom metaclass is stored explicitly.
        let metatype = if Rc::ptr_eq(&winner, &type_class_singleton()) {
            None
        } else {
            Some(winner)
        };
        self.build_class_via_type(name, base, extra_bases, attrs, metatype, &kwargs)
    }

    /// Call a metaclass's own `__new__` with `metaclass` as the explicit first
    /// argument (`winner->tp_new(winner, args, kwds)`).
    fn call_metaclass_new(
        &mut self,
        metaclass: &Rc<RefCell<PyClass>>,
        new_val: Value,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        if matches!(new_val.kind(), ValueKind::UserFunction(_)) {
            return self.call_user_new_expanded(metaclass, new_val, args);
        }
        let mut combined: ExpandedArgBuf = ExpandedArgBuf::with_capacity(args.len() + 1);
        combined.push(ExpandedCallArg {
            name: None,
            value: Value::py_class(Rc::clone(metaclass)),
        });
        combined.extend(args.iter().cloned());
        self.call_function_expanded(new_val, &combined)
    }

    /// `type(name, bases, ns, **kwds)` (CPython `type_call` on `type`):
    /// `type.__new__`, then the result's metaclass `__init__` when the result is
    /// an instance of `type` (a more derived metaclass won).
    pub(crate) fn type_call_three_arg(&mut self, args: &[ExpandedCallArg]) -> Result<Value> {
        let result = self.type_new_dispatch(type_class_singleton(), args)?;
        let ValueKind::PyClass(new_class) = result.kind() else {
            return Ok(result);
        };
        let meta = metaclass_of(new_class);
        if Rc::ptr_eq(&meta, &type_class_singleton()) {
            return Ok(result);
        }
        if let Some(init) = lookup_class_attr(&meta, "__init__")
            && !crate::interpreter::value_is_canonical_slot(
                &init,
                crate::interpreter::CanonicalSlot::TypeInit,
            )
        {
            let outcome = invoke_class_method(self, init, result.clone(), args)?;
            if !outcome.is_none() {
                return Err(pyrust_core::type_err!(
                    "__init__() should return None, not '{}'",
                    pyrust_core::builtin_type_name(&outcome)
                ));
            }
        }
        Ok(result)
    }
}
