// Unregistered, type-qualified builtin function descriptors.
//
// Exact Python type/method names and receiver policies intentionally live
// here. The generic callable router delegates after the registry misses.

/// Register-window positional fast path for `collections.deque.__init__`
/// (`deque()`, `deque(list|tuple)`, `deque(list|tuple, int>=0|None)`, #4153).
///
/// Lives in `builtin_methods` so `calls/` keeps zero `pyrust_builtins::`
/// coupling. Allocates from `POOL_INSTANCE_AUX` and installs the consolidated
/// `DequeStorageState` directly in `attrs.native_state`. Any other iterable,
/// negative/non-inline maxlen, or >2 args returns `Ok(None)` without side
/// effects so `deque_init` remains the single owner of every diagnostic.
fn deque_init_fast(
    interp: &mut Interpreter,
    class: &Rc<RefCell<PyClass>>,
    plan: &super::calls::PlainClassPlan,
    args: &[Value],
) -> Result<Option<Value>> {
    let (items, maxlen): (Vec<Value>, Option<usize>) = match args {
        [] => (Vec::new(), None),
        [iterable] => match iterable.kind() {
            ValueKind::List(items) => (items.to_vec(), None),
            ValueKind::Tuple(items) => (items.to_vec(), None),
            _ => return Ok(None),
        },
        [iterable, maxlen_arg] => {
            let maxlen = if maxlen_arg.is_none() {
                None
            } else if let Some(n) = maxlen_arg.as_inline_int()
                && n >= 0
            {
                Some(n as usize)
            } else {
                return Ok(None);
            };
            let take_slice = |slice: &[Value]| -> Vec<Value> {
                match maxlen {
                    Some(0) => Vec::new(),
                    Some(limit) if slice.len() > limit => slice[slice.len() - limit..].to_vec(),
                    _ => slice.to_vec(),
                }
            };
            let items = match iterable.kind() {
                ValueKind::List(items) => take_slice(&items),
                ValueKind::Tuple(items) => take_slice(items),
                _ => return Ok(None),
            };
            (items, maxlen)
        }
        _ => return Ok(None),
    };
    let instance = interp.allocate_plain_aux_instance(class, plan);
    if let ValueKind::PyInstance(inst) = instance.kind() {
        let storage = pyrust_builtins::deque_storage::deque_inline_storage(items, maxlen);
        let replaced = inst.borrow_mut().attrs.set_native_state_inline_ops(storage);
        drop(replaced);
    }
    Ok(Some(instance))
}

/// Builtin-backed register-window `__init__` fast paths delegated from `calls`
/// (#4153).
pub(super) fn builtin_native_init_fast(
    registry_name: &str,
) -> Option<super::calls::NativeInitFastFn> {
    if registry_name == pyrust_builtins::deque_storage::DEQUE_INIT_BUILTIN_NAME {
        return Some(deque_init_fast);
    }
    None
}

impl Interpreter {
    /// Resolve a `collections` container class by its bare name from an
    /// already-imported module. This supports type-qualified builtin
    /// descriptors whose sentinel stores only the class name.
    fn collections_class_by_name(&self, name: &str) -> Option<Rc<RefCell<PyClass>>> {
        self.cached_module_class_by_name("collections", name)
            // `collections.abc.Iterable.__class_getitem__` & co. (issue #3326).
            .or_else(|| self.cached_module_class_by_name("collections.abc", name))
    }

    fn cached_module_class_by_name(
        &self,
        module_name: &str,
        name: &str,
    ) -> Option<Rc<RefCell<PyClass>>> {
        let module_val = self.cold.module_cache.borrow().get(module_name).cloned()?;
        let ValueKind::PyModule(module) = module_val.kind() else {
            return None;
        };
        let attr = module.borrow().get_attr_value(name)?;
        match attr.kind() {
            ValueKind::PyClass(class) => Some(Rc::clone(class)),
            _ => None,
        }
    }

    fn call_dict_view_unbound_descriptor(
        &mut self,
        type_name: &str,
        method: &str,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        use pyrust_builtins::dict_views::DictViewKind;

        let (expected_kind, ordered_owner) = match type_name {
            "dict_keys" => (DictViewKind::Keys, false),
            "dict_items" => (DictViewKind::Items, false),
            "dict_values" => (DictViewKind::Values, false),
            "odict_keys" => (DictViewKind::Keys, true),
            "odict_items" => (DictViewKind::Items, true),
            "odict_values" => (DictViewKind::Values, true),
            _ => unreachable!("dictionary-view owner checked by caller"),
        };
        let descriptor_method = pyrust_builtins::dict_views::DictViewBoundMethod::from_name(method);
        let method_descriptor = descriptor_method.is_some();
        let receiver = args
            .first()
            .filter(|arg| arg.name.is_none())
            .map(|arg| arg.value.clone())
            .ok_or_else(|| {
                if method_descriptor {
                    pyrust_core::descriptor_needs_arg!(method, type_name, method)
                } else {
                    pyrust_core::descriptor_needs_arg!(method, type_name)
                }
            })?;
        let actual_kind = pyrust_builtins::dict_views::view_kind(&receiver);
        let receiver_matches = actual_kind == Some(expected_kind)
            && (!ordered_owner || pyrust_builtins::dict_views::is_ordered_view(&receiver));
        if !receiver_matches {
            let actual = value_type_name_str(&receiver);
            return Err(if method_descriptor {
                pyrust_core::descriptor_requires!(method, type_name, actual, method)
            } else {
                pyrust_core::descriptor_requires!(method, type_name, actual)
            });
        }
        if let Some(method) = descriptor_method {
            let method_args = args.get(1..).unwrap_or_default();
            let has_kw = method_args.iter().any(|arg| arg.name.is_some());
            let positional = method_args
                .iter()
                .filter(|arg| arg.name.is_none())
                .map(|arg| arg.value.clone())
                .collect();
            return self
                .call_dict_view_bound_method(receiver, method, type_name, positional, has_kw);
        }
        self.call_bound_method_dispatch(
            Rc::new(method.to_string()),
            receiver,
            args.get(1..).unwrap_or_default(),
        )
    }

    /// Dispatch unbound class-level methods and slot wrappers on `type`,
    /// `function`, `method`, the 5 descriptor types (`method_descriptor`,
    /// `member_descriptor`, `getset_descriptor`, `wrapper_descriptor`,
    /// `classmethod_descriptor`), `types.GenericAlias`, and `types.UnionType`
    /// (issue #3881).
    #[cold]
    #[inline(never)]
    fn call_object_protocol_type_unbound(
        &mut self,
        owner: &str,
        method: &str,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        if method == "__new__" {
            return self.call_object_protocol_type_new(owner, args);
        }
        let qualified = format!("{owner}.{method}");
        let is_method_desc = method_descriptor_parts(&qualified).is_some();
        let (self_index, self_arg) = args
            .iter()
            .enumerate()
            .find(|(_, arg)| arg.name.is_none())
            .ok_or_else(|| {
                if is_method_desc {
                    pyrust_core::descriptor_needs_arg!(method, owner, method)
                } else {
                    pyrust_core::descriptor_needs_arg!(method, owner)
                }
            })?;
        let self_val = self_arg.value.clone();
        let receiver_ok = match owner {
            "type" => matches!(self_val.kind(), ValueKind::PyClass(_)),
            "function" => matches!(
                self_val.kind(),
                ValueKind::UserFunction(f) if f.kind == pyrust_core::UserFunctionKind::Regular
            ),
            "method" => crate::interpreter::attributes::is_method_value(&self_val),
            "method_descriptor" => {
                crate::interpreter::attributes::is_method_descriptor_value(&self_val)
            }
            "member_descriptor" => {
                crate::interpreter::attributes::is_member_descriptor_value(&self_val)
            }
            "getset_descriptor" => {
                crate::interpreter::attributes::is_getset_descriptor_value(&self_val)
            }
            "wrapper_descriptor" => {
                crate::interpreter::attributes::is_wrapper_descriptor_value(&self_val)
            }
            "classmethod_descriptor" => {
                pyrust_builtins::classmethod::is_native_class_method_descriptor(&self_val)
            }
            "method-wrapper" => crate::interpreter::attributes::is_method_wrapper_value(&self_val),
            "builtin_function_or_method" => {
                crate::interpreter::attributes::is_builtin_function_or_method_value(&self_val)
            }
            "module" => match self_val.kind() {
                ValueKind::PyModule(_) => true,
                ValueKind::PyInstance(inst) => class_is_subclass_of(
                    &inst.borrow().class,
                    &crate::interpreter::module_type_singleton(),
                ),
                _ => false,
            },
            "types.GenericAlias" => {
                let backing =
                    effective_builtin_receiver(&self_val, &[]).unwrap_or_else(|| self_val.clone());
                pyrust_builtins::generic_alias::is_generic_alias(&backing)
            }
            "types.UnionType" => pyrust_builtins::union_type::is_union_type(&self_val),
            _ => false,
        };
        if !receiver_ok {
            let actual = pyrust_core::builtin_type_name(&self_val);
            return Err(if is_method_desc {
                pyrust_core::descriptor_requires!(method, owner, actual, method)
            } else {
                pyrust_core::descriptor_requires!(method, owner, actual)
            });
        }

        // Methods that forward arbitrary `*args, **kwargs` (no keyword rejection).
        if method == "__call__" {
            let forwarded: Vec<ExpandedCallArg> = args
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != self_index)
                .map(|(_, a)| a.clone())
                .collect();
            if owner == "classmethod_descriptor" {
                let (cls_idx, cls_arg) = forwarded
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.name.is_none())
                    .ok_or_else(|| {
                        let desc_name = self
                            .get_attr(&self_val, "__name__")
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_string))
                            .unwrap_or_default();
                        pyrust_core::type_err!("descriptor '{desc_name}' needs an argument")
                    })?;
                let cls_val = cls_arg.value.clone();
                let bound = self.call_descriptor_protocol_method(
                    &self_val,
                    "__get__",
                    &[Value::none(), cls_val],
                    false,
                )?;
                let rest: Vec<ExpandedCallArg> = forwarded
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| *i != cls_idx)
                    .map(|(_, a)| a)
                    .collect();
                return self.call_function_expanded(bound, &rest);
            }
            return self.call_function_expanded(self_val, &forwarded);
        }

        let mut pos: Vec<Value> = Vec::with_capacity(args.len().saturating_sub(1));
        let mut kw: PyDict = PyDict::default();
        for (index, a) in args.iter().enumerate() {
            if index == self_index {
                continue;
            }
            match &a.name {
                Some(n) => {
                    kw.insert(PyKey::str_from(n.as_str()), a.value.clone());
                }
                None => pos.push(a.value.clone()),
            }
        }
        let reject_kw = || -> Result<()> {
            if !kw.is_empty() {
                return Err(if is_method_desc {
                    pyrust_core::type_err!("{owner}.{method}() takes no keyword arguments")
                } else {
                    pyrust_core::type_err!("wrapper {method}() takes no keyword arguments")
                });
            }
            Ok(())
        };

        match (owner, method) {
            (_, "__repr__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "expected 0 arguments, got {}",
                        pos.len()
                    ));
                }
                Ok(Value::string(crate::interpreter::render_value_repr(
                    self, &self_val,
                )?))
            }
            (_, "__getattribute__") => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        pos.len()
                    ));
                }
                let ValueKind::Str(attr_name) = pos[0].kind() else {
                    return Err(pyrust_core::type_err!(
                        "attribute name must be string, not '{}'",
                        pyrust_core::builtin_type_name(&pos[0])
                    ));
                };
                let attr_name = attr_name.to_string();
                self.get_attr(&self_val, &attr_name)
            }
            ("method", "__setattr__") => {
                reject_kw()?;
                if pos.len() != 2 {
                    return Err(pyrust_core::type_err!(
                        "expected 2 arguments, got {}",
                        pos.len()
                    ));
                }
                let ValueKind::Str(attr_name) = pos[0].kind() else {
                    return Err(pyrust_core::type_err!(
                        "attribute name must be string, not '{}'",
                        pyrust_core::builtin_type_name(&pos[0])
                    ));
                };
                let attr_name = attr_name.to_string();
                self.assign_attr(self_val, &attr_name, pos[1].clone())?;
                Ok(Value::none())
            }
            ("method", "__delattr__") => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        pos.len()
                    ));
                }
                let ValueKind::Str(attr_name) = pos[0].kind() else {
                    return Err(pyrust_core::type_err!(
                        "attribute name must be string, not '{}'",
                        pyrust_core::builtin_type_name(&pos[0])
                    ));
                };
                let attr_name = attr_name.to_string();
                self.delete_attr(self_val, &attr_name)?;
                Ok(Value::none())
            }
            ("type", "mro") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "type.mro() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                let ValueKind::PyClass(cls) = self_val.kind() else {
                    unreachable!("receiver checked above");
                };
                Ok(Value::list(class_mro_items(cls)?))
            }
            ("type", "__subclasses__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "type.__subclasses__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                let ValueKind::PyClass(cls) = self_val.kind() else {
                    unreachable!("receiver checked above");
                };
                Ok(Value::list(class_direct_subclasses(cls)))
            }
            ("type", "__dir__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "type.__dir__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                let mut names = dir_names(&self_val);
                names.sort();
                names.dedup();
                Ok(Value::list(names.into_iter().map(Value::string).collect()))
            }
            ("type", "__sizeof__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "type.__sizeof__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                self.call_object_protocol_method("__sizeof__", &self_val, &[], false)
            }
            ("type", "__instancecheck__") => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "type.__instancecheck__() takes exactly one argument ({} given)",
                        pos.len()
                    ));
                }
                let ValueKind::PyClass(expected) = self_val.kind() else {
                    unreachable!("receiver checked above");
                };
                let expected = Rc::clone(expected);
                let obj = &pos[0];
                let obj_type = value_class(obj);
                let direct = match obj_type.kind() {
                    ValueKind::PyClass(actual) => class_is_subclass_of(actual, &expected),
                    _ => false,
                };
                if direct {
                    return Ok(Value::bool_(true));
                }
                if let ValueKind::PyInstance(inst) = obj.kind() {
                    let actual_cls = Rc::clone(&inst.borrow().class);
                    if let Ok(dyn_cls) = self.get_attr(obj, "__class__")
                        && let ValueKind::PyClass(dyn_rc) = dyn_cls.kind()
                        && !Rc::ptr_eq(dyn_rc, &actual_cls)
                    {
                        return Ok(Value::bool_(class_is_subclass_of(dyn_rc, &expected)));
                    }
                }
                Ok(Value::bool_(false))
            }
            ("type", "__subclasscheck__") => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "type.__subclasscheck__() takes exactly one argument ({} given)",
                        pos.len()
                    ));
                }
                let ValueKind::PyClass(expected) = self_val.kind() else {
                    unreachable!("receiver checked above");
                };
                let ValueKind::PyClass(sub) = pos[0].kind() else {
                    return Err(pyrust_core::type_err!("issubclass() arg 1 must be a class"));
                };
                Ok(Value::bool_(class_is_subclass_of(sub, expected)))
            }
            ("type" | "types.GenericAlias", "__or__" | "__ror__") => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        pos.len()
                    ));
                }
                let other = pos.pop().unwrap();
                let reflected = method == "__ror__";
                Ok(crate::interpreter::type_alias_union(
                    self_val, other, reflected,
                ))
            }
            ("function", "__get__") => {
                reject_kw()?;
                let forwarded: Vec<ExpandedCallArg> = pos
                    .into_iter()
                    .map(|value| ExpandedCallArg { name: None, value })
                    .collect();
                self.call_function_descr_get(self_val, &forwarded)
            }
            ("module", "__dir__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "module.__dir__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                let dict = self.get_attr(&self_val, "__dict__")?;
                let list_fn =
                    crate::builtin_registry::lookup("list").expect("list must be in the registry");
                list_fn(
                    self,
                    &[ExpandedCallArg {
                        name: None,
                        value: dict,
                    }],
                )
            }
            (
                "method" | "method-wrapper" | "builtin_function_or_method" | "types.GenericAlias",
                "__hash__",
            ) => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "expected 0 arguments, got {}",
                        pos.len()
                    ));
                }
                let h = hash_value_with_interp(self, &self_val)?;
                Ok(Value::int(h))
            }
            (
                "method"
                | "method-wrapper"
                | "builtin_function_or_method"
                | "types.GenericAlias"
                | "types.UnionType",
                "__eq__" | "__ne__" | "__lt__" | "__le__" | "__gt__" | "__ge__",
            ) => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        pos.len()
                    ));
                }
                let other = pos.pop().unwrap();
                if !matches!(method, "__eq__" | "__ne__") {
                    return Ok(Value::not_implemented());
                }
                let same_family = match owner {
                    "method" => crate::interpreter::attributes::is_method_value(&other),
                    "method-wrapper" => {
                        crate::interpreter::attributes::is_method_wrapper_value(&other)
                    }
                    "builtin_function_or_method" => {
                        crate::interpreter::attributes::is_builtin_function_or_method_value(&other)
                    }
                    "types.GenericAlias" => {
                        let b = effective_builtin_receiver(&other, &[])
                            .unwrap_or_else(|| other.clone());
                        pyrust_builtins::generic_alias::is_generic_alias(&b)
                            || pyrust_builtins::union_type::is_union_type(&other)
                    }
                    "types.UnionType" => {
                        pyrust_builtins::union_type::is_union_type(&other)
                            || pyrust_builtins::generic_alias::as_typing_union_args(&other)
                                .is_some()
                    }
                    _ => false,
                };
                if !same_family {
                    return Ok(Value::not_implemented());
                }
                let eq = self_val == other;
                Ok(Value::bool_(if method == "__eq__" { eq } else { !eq }))
            }
            ("method", "__reduce__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "method.__reduce__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                let receiver = self.get_attr(&self_val, "__self__")?;
                let func = self.get_attr(&self_val, "__func__")?;
                let func_name = self.get_attr(&func, "__name__")?;
                let getattr_fn = Value::builtin_function("getattr");
                Ok(Value::tuple(vec![
                    getattr_fn,
                    Value::tuple(vec![receiver, func_name]),
                ]))
            }
            ("method-wrapper", "__reduce__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "method-wrapper.__reduce__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                let receiver = self.get_attr(&self_val, "__self__")?;
                let attr_name = self.get_attr(&self_val, "__name__")?;
                let getattr_fn = Value::builtin_function("getattr");
                Ok(Value::tuple(vec![
                    getattr_fn,
                    Value::tuple(vec![receiver, attr_name]),
                ]))
            }
            ("builtin_function_or_method", "__reduce__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "builtin_function_or_method.__reduce__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                if let Some((method_name, receiver)) =
                    pyrust_builtins::bound_method::as_bound_method(&self_val)
                {
                    let getattr_fn = Value::builtin_function("getattr");
                    return Ok(Value::tuple(vec![
                        getattr_fn,
                        Value::tuple(vec![receiver, Value::string(method_name.as_str())]),
                    ]));
                }
                self.get_attr(&self_val, "__name__")
            }
            ("method_descriptor" | "member_descriptor" | "wrapper_descriptor", "__reduce__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "{owner}.__reduce__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                let objclass = self.get_attr(&self_val, "__objclass__")?;
                let desc_name = self.get_attr(&self_val, "__name__")?;
                let getattr_fn = Value::builtin_function("getattr");
                Ok(Value::tuple(vec![
                    getattr_fn,
                    Value::tuple(vec![objclass, desc_name]),
                ]))
            }
            (
                "method_descriptor"
                | "member_descriptor"
                | "getset_descriptor"
                | "wrapper_descriptor"
                | "classmethod_descriptor",
                "__get__" | "__set__" | "__delete__",
            ) => self.call_descriptor_protocol_method(&self_val, method, &pos, !kw.is_empty()),
            ("types.GenericAlias", "__iter__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "expected 0 arguments, got {}",
                        pos.len()
                    ));
                }
                let backing =
                    effective_builtin_receiver(&self_val, &[]).unwrap_or_else(|| self_val.clone());
                make_iterator(self, &backing)
            }
            ("types.GenericAlias", "__getitem__") => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        pos.len()
                    ));
                }
                let backing =
                    effective_builtin_receiver(&self_val, &[]).unwrap_or_else(|| self_val.clone());
                crate::interpreter::typing_generic_alias_getitem(self, &backing, pos.pop().unwrap())
            }
            ("types.GenericAlias", "__mro_entries__") => {
                let backing =
                    effective_builtin_receiver(&self_val, &[]).unwrap_or_else(|| self_val.clone());
                self.call_builtin_object_bound_method(&backing, "__mro_entries__", &mut pos, &kw)
            }
            ("types.GenericAlias", "__instancecheck__") => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "GenericAlias.__instancecheck__() takes exactly one argument ({} given)",
                        pos.len()
                    ));
                }
                Err(pyrust_core::type_err!(
                    "isinstance() argument 2 cannot be a parameterized generic"
                ))
            }
            ("types.GenericAlias", "__subclasscheck__") => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "GenericAlias.__subclasscheck__() takes exactly one argument ({} given)",
                        pos.len()
                    ));
                }
                Err(pyrust_core::type_err!(
                    "issubclass() argument 2 cannot be a parameterized generic"
                ))
            }
            ("types.GenericAlias", "__reduce__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "GenericAlias.__reduce__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                let backing =
                    effective_builtin_receiver(&self_val, &[]).unwrap_or_else(|| self_val.clone());
                if pyrust_builtins::generic_alias::is_unpacked_generic_alias(&backing) {
                    let (origin, ga_args) =
                        pyrust_builtins::generic_alias::as_generic_alias_origin_args(&backing)
                            .unwrap_or_else(|| (Value::none(), Value::tuple(Vec::new())));
                    let plain = pyrust_builtins::generic_alias::generic_alias(origin, ga_args);
                    let iter = make_iterator(self, &plain)?;
                    return Ok(Value::tuple(vec![
                        Value::builtin_function("next"),
                        Value::tuple(vec![iter]),
                    ]));
                }
                let (origin, ga_args) =
                    pyrust_builtins::generic_alias::as_generic_alias_origin_args(&backing)
                        .unwrap_or_else(|| (Value::none(), Value::tuple(Vec::new())));
                let cls = value_class(&self_val);
                Ok(Value::tuple(vec![cls, Value::tuple(vec![origin, ga_args])]))
            }
            ("types.GenericAlias", "__dir__") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "GenericAlias.__dir__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                let backing =
                    effective_builtin_receiver(&self_val, &[]).unwrap_or_else(|| self_val.clone());
                let origin = pyrust_builtins::generic_alias::as_generic_alias_origin(&backing)
                    .unwrap_or_else(Value::none);
                let mut names = dir_names(&origin);
                for attr in [
                    "__origin__",
                    "__args__",
                    "__parameters__",
                    "__unpacked__",
                    "__typing_unpacked_tuple_args__",
                    "__mro_entries__",
                    "__reduce__",
                ] {
                    names.push(attr.to_string());
                }
                names.sort();
                names.dedup();
                Ok(Value::list(names.into_iter().map(Value::string).collect()))
            }
            _ => Err(PyError::attribute_error(
                format!("'{owner}' object has no attribute '{method}'"),
                Some(method.to_string()),
                Some(self_val),
            )),
        }
    }

    #[cold]
    #[inline(never)]
    fn call_object_protocol_type_new(
        &mut self,
        owner: &str,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        let Some(first) = args.first().filter(|arg| arg.name.is_none()) else {
            return Err(pyrust_core::type_err!(
                "{owner}.__new__(): not enough arguments"
            ));
        };
        let expected_cls = match owner {
            "function" => crate::interpreter::function_type_singleton(),
            "method" => crate::interpreter::method_type_singleton(),
            "types.GenericAlias" => crate::interpreter::generic_alias_class_singleton(),
            _ => {
                return Err(PyError::runtime(format!(
                    "internal: unexpected __new__ owner '{owner}'"
                )));
            }
        };
        let subtype_ok = match first.value.kind() {
            ValueKind::PyClass(cls) => class_is_subclass_of(cls, &expected_cls),
            _ => false,
        };
        if !subtype_ok {
            let actual = match first.value.kind() {
                ValueKind::PyClass(cls) => cls.borrow().name.clone(),
                _ => {
                    return Err(pyrust_core::type_err!(
                        "{owner}.__new__(X): X is not a type object ({})",
                        value_type_name_str(&first.value)
                    ));
                }
            };
            return Err(pyrust_core::type_err!(
                "{owner}.__new__({actual}): {actual} is not a subtype of {owner}"
            ));
        }
        let rest = &args[1..];
        match owner {
            "function" => self.construct_function_from_code(rest),
            "method" => self.construct_method_object(rest),
            "types.GenericAlias" => {
                if rest.iter().any(|arg| arg.name.is_some()) {
                    return Err(pyrust_core::type_err!(
                        "GenericAlias() takes no keyword arguments"
                    ));
                }
                if rest.len() != 2 {
                    return Err(pyrust_core::type_err!(
                        "GenericAlias expected 2 arguments, got {}",
                        rest.len()
                    ));
                }
                let origin = rest[0].value.clone();
                let index = rest[1].value.clone();
                let type_args = if matches!(index.kind(), ValueKind::Tuple(_)) {
                    index
                } else {
                    Value::tuple(vec![index])
                };
                Ok(pyrust_builtins::generic_alias::generic_alias(
                    origin, type_args,
                ))
            }
            _ => unreachable!(),
        }
    }

    #[cold]
    #[inline(never)]
    fn call_descriptor_protocol_method(
        &mut self,
        descriptor: &Value,
        method: &str,
        pos: &[Value],
        has_kw: bool,
    ) -> Result<Value> {
        if method == "__get__"
            && let ValueKind::BuiltinFunction(func_name) = descriptor.kind()
            && let Some((owner_name, method_name)) =
                slot_wrapper_parts(func_name).or_else(|| method_descriptor_parts(func_name))
        {
            return self.builtin_descriptor_get(
                descriptor.clone(),
                func_name,
                owner_name,
                method_name,
                pos,
                has_kw,
            );
        }
        if let Some(info) =
            pyrust_builtins::native_field_descriptor::as_native_field_descriptor(descriptor)
        {
            return self.native_field_protocol_call(descriptor, info, method, pos, has_kw);
        }
        if pyrust_builtins::member_descriptor::is_member_descriptor(descriptor) {
            if has_kw {
                return Err(pyrust_core::type_err!(
                    "wrapper {method}() takes no keyword arguments"
                ));
            }
            return self.member_descriptor_protocol_call(descriptor.clone(), method, pos.to_vec());
        }
        if let Some(info) =
            pyrust_builtins::numeric_attrs_descriptor::as_dict_view_mapping_descriptor(descriptor)
            && let Some(dm) =
                pyrust_builtins::numeric_attrs_descriptor::DictViewMappingDescriptorMethod::from_name(
                    method,
                )
        {
            return self.dict_view_mapping_descriptor_protocol_call(
                descriptor.clone(),
                info,
                dm,
                pos,
                has_kw,
            );
        }
        if let Some((attr_name, class_name)) =
            pyrust_builtins::numeric_attrs_descriptor::as_getset_descriptor(descriptor)
        {
            return self.numeric_getset_protocol_call(
                descriptor, attr_name, class_name, method, pos, has_kw,
            );
        }
        if pyrust_builtins::classmethod::is_native_class_method_descriptor(descriptor)
            && method == "__get__"
        {
            if has_kw {
                return Err(pyrust_core::type_err!(
                    "wrapper __get__() takes no keyword arguments"
                ));
            }
            if pos.is_empty() {
                return Err(pyrust_core::type_err!(
                    " expected at least 1 argument, got 0"
                ));
            }
            if pos.len() > 2 {
                return Err(pyrust_core::type_err!(
                    " expected at most 2 arguments, got {}",
                    pos.len()
                ));
            }
            let ValueKind::BuiltinObject { ops, state } = descriptor.kind() else {
                unreachable!();
            };
            let empty_kw = indexmap::IndexMap::new();
            return ops.call_method(state, "__get__", pos.to_vec(), &empty_kw);
        }
        if let Some((owner_value, method_name, callable)) =
            pyrust_builtins::unbound_method_descriptor::as_unbound_method_descriptor(descriptor)
            && method == "__get__"
        {
            if has_kw {
                return Err(pyrust_core::type_err!(
                    "wrapper __get__() takes no keyword arguments"
                ));
            }
            if pos.is_empty() {
                return Err(pyrust_core::type_err!(
                    " expected at least 1 argument, got 0"
                ));
            }
            if pos.len() > 2 {
                return Err(pyrust_core::type_err!(
                    " expected at most 2 arguments, got {}",
                    pos.len()
                ));
            }
            if pos[0].is_none() {
                if pos.get(1).is_none_or(Value::is_none) {
                    return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
                }
                return Ok(descriptor.clone());
            }
            let ValueKind::PyClass(owner_cls) = owner_value.kind() else {
                return Ok(descriptor.clone());
            };
            let obj_cls = value_class(&pos[0]);
            let applies = match obj_cls.kind() {
                ValueKind::PyClass(oc) => class_is_subclass_of(oc, owner_cls),
                _ => false,
            };
            if !applies {
                let actual = pyrust_core::error_type_name(&pos[0]);
                return Err(pyrust_core::type_err!(
                    "descriptor '{method_name}' for '{}' objects doesn't apply to a '{actual}' object",
                    owner_cls.borrow().name
                ));
            }
            return Ok(pyrust_builtins::classmethod::bound_method_any(
                callable,
                pos[0].clone(),
            ));
        }
        if let Some((attr_name, class_name)) =
            pyrust_builtins::numeric_attrs_descriptor::as_method_descriptor(descriptor)
            && method == "__get__"
        {
            if has_kw {
                return Err(pyrust_core::type_err!(
                    "wrapper __get__() takes no keyword arguments"
                ));
            }
            if pos.is_empty() {
                return Err(pyrust_core::type_err!(
                    " expected at least 1 argument, got 0"
                ));
            }
            if pos.len() > 2 {
                return Err(pyrust_core::type_err!(
                    " expected at most 2 arguments, got {}",
                    pos.len()
                ));
            }
            if pos[0].is_none() {
                if pos.get(1).is_none_or(Value::is_none) {
                    return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
                }
                return Ok(descriptor.clone());
            }
            let applies =
                resolve_builtin_owner_class(class_name).is_some_and(|owner_cls| match value_class(
                    &pos[0],
                )
                .kind()
                {
                    ValueKind::PyClass(oc) => class_is_subclass_of(oc, &owner_cls),
                    _ => false,
                });
            if !applies {
                let actual = pyrust_core::error_type_name(&pos[0]);
                return Err(pyrust_core::type_err!(
                    "descriptor '{attr_name}' for '{class_name}' objects doesn't apply to a '{actual}' object"
                ));
            }
            return Ok(pyrust_builtins::bound_method::bound_method(
                attr_name,
                pos[0].clone(),
            ));
        }
        Err(PyError::attribute_error(
            format!(
                "'{}' object has no attribute '{method}'",
                value_type_name_str(descriptor)
            ),
            Some(method.to_string()),
            Some(descriptor.clone()),
        ))
    }

    /// Dispatch unbound class-level methods and slot wrappers on the opaque
    /// CPython runtime types (`code`, `frame`, `traceback`, `generator`,
    /// `coroutine`, `async_generator`, `cell`), issue #3870.
    fn call_opaque_type_unbound(
        &mut self,
        owner: &str,
        method: &str,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        if method == "__new__" && matches!(owner, "code" | "traceback" | "cell") {
            return crate::interpreter::opaque_type_new(owner, self, args);
        }
        let qualified = format!("{owner}.{method}");
        let is_method_desc = method_descriptor_parts(&qualified).is_some();
        let (self_index, self_arg) = args
            .iter()
            .enumerate()
            .find(|(_, arg)| arg.name.is_none())
            .ok_or_else(|| {
                if is_method_desc {
                    pyrust_core::descriptor_needs_arg!(method, owner, method)
                } else {
                    pyrust_core::descriptor_needs_arg!(method, owner)
                }
            })?;
        let self_val = self_arg.value.clone();
        let receiver_ok = match owner {
            "code" => pyrust_builtins::code::is_code(&self_val),
            "frame" => pyrust_builtins::frame::is_frame(&self_val),
            "traceback" => pyrust_builtins::traceback::is_traceback(&self_val),
            "cell" => pyrust_builtins::cell::is_cell(&self_val),
            "generator" => matches!(
                self_val.kind(),
                ValueKind::Generator(cell) if cell.kind() == GeneratorKind::Generator
            ),
            "coroutine" => matches!(
                self_val.kind(),
                ValueKind::Generator(cell) if cell.kind() == GeneratorKind::Coroutine
            ),
            "async_generator" => matches!(
                self_val.kind(),
                ValueKind::Generator(cell) if cell.kind() == GeneratorKind::AsyncGenerator
            ),
            _ => false,
        };
        if !receiver_ok {
            let actual = pyrust_core::builtin_type_name(&self_val);
            return Err(if is_method_desc {
                pyrust_core::descriptor_requires!(method, owner, actual, method)
            } else {
                pyrust_core::descriptor_requires!(method, owner, actual)
            });
        }
        let mut pos: Vec<Value> = Vec::with_capacity(args.len().saturating_sub(1));
        let mut kw: PyDict = PyDict::default();
        for (index, a) in args.iter().enumerate() {
            if index == self_index {
                continue;
            }
            match &a.name {
                Some(n) => {
                    kw.insert(PyKey::str_from(n.as_str()), a.value.clone());
                }
                None => pos.push(a.value.clone()),
            }
        }
        let reject_kw = || -> Result<()> {
            if !kw.is_empty() {
                return Err(if is_method_desc {
                    pyrust_core::type_err!("{owner}.{method}() takes no keyword arguments")
                } else {
                    pyrust_core::type_err!("wrapper {method}() takes no keyword arguments")
                });
            }
            Ok(())
        };
        match method {
            "__getattribute__" => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        pos.len()
                    ));
                }
                let ValueKind::Str(attr_name) = pos[0].kind() else {
                    return Err(pyrust_core::type_err!(
                        "attribute name must be string, not '{}'",
                        pyrust_core::builtin_type_name(&pos[0])
                    ));
                };
                let attr_name = attr_name.to_string();
                self.get_attr(&self_val, &attr_name)
            }
            "__setattr__" if owner == "frame" => {
                reject_kw()?;
                if pos.len() != 2 {
                    return Err(pyrust_core::type_err!(
                        "expected 2 arguments, got {}",
                        pos.len()
                    ));
                }
                let ValueKind::Str(attr_name) = pos[0].kind() else {
                    return Err(pyrust_core::type_err!(
                        "attribute name must be string, not '{}'",
                        pyrust_core::builtin_type_name(&pos[0])
                    ));
                };
                let attr_name = attr_name.to_string();
                self.assign_attr(self_val, &attr_name, pos[1].clone())?;
                Ok(Value::none())
            }
            "__delattr__" if owner == "frame" => {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        pos.len()
                    ));
                }
                let ValueKind::Str(attr_name) = pos[0].kind() else {
                    return Err(pyrust_core::type_err!(
                        "attribute name must be string, not '{}'",
                        pyrust_core::builtin_type_name(&pos[0])
                    ));
                };
                let attr_name = attr_name.to_string();
                self.delete_attr(self_val, &attr_name)?;
                Ok(Value::none())
            }
            "__repr__" => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "expected 0 arguments, got {}",
                        pos.len()
                    ));
                }
                Ok(Value::string(crate::interpreter::render_value_repr(
                    self, &self_val,
                )?))
            }
            "__hash__" if owner == "code" => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "expected 0 arguments, got {}",
                        pos.len()
                    ));
                }
                let h = hash_value_with_interp(self, &self_val)?;
                Ok(Value::int(h))
            }
            "__eq__" | "__ne__" | "__lt__" | "__le__" | "__gt__" | "__ge__"
                if matches!(owner, "code" | "cell") =>
            {
                reject_kw()?;
                if pos.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "expected 1 argument, got {}",
                        pos.len()
                    ));
                }
                let other = pos.pop().unwrap();
                if owner == "code" {
                    if !pyrust_builtins::code::is_code(&other)
                        || !matches!(method, "__eq__" | "__ne__")
                    {
                        return Ok(Value::not_implemented());
                    }
                    let eq = self_val == other;
                    return Ok(Value::bool_(if method == "__eq__" { eq } else { !eq }));
                }
                // `cell` rich comparison (CPython `cell_richcompare`).
                let Some((a_opt, b_opt)) =
                    pyrust_builtins::cell::cell_contents_pair(&self_val, &other)
                else {
                    return Ok(Value::not_implemented());
                };
                match (a_opt, b_opt) {
                    (Some(va), Some(vb)) => {
                        let op = match method {
                            "__eq__" => crate::ast::BinaryOp::Eq,
                            "__ne__" => crate::ast::BinaryOp::Ne,
                            "__lt__" => crate::ast::BinaryOp::Lt,
                            "__le__" => crate::ast::BinaryOp::Le,
                            "__gt__" => crate::ast::BinaryOp::Gt,
                            _ => crate::ast::BinaryOp::Ge,
                        };
                        self.eval_binary(va, op, vb)
                    }
                    (a, b) => {
                        let lhs = a.is_some();
                        let rhs = b.is_some();
                        let res = match method {
                            "__eq__" => lhs == rhs,
                            "__ne__" => lhs != rhs,
                            "__lt__" => !lhs && rhs,
                            "__le__" => !lhs || rhs,
                            "__gt__" => lhs && !rhs,
                            _ => lhs || !rhs,
                        };
                        Ok(Value::bool_(res))
                    }
                }
            }
            "__sizeof__" => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "{owner}.__sizeof__() takes no arguments ({} given)",
                        pos.len()
                    ));
                }
                self.call_object_protocol_method("__sizeof__", &self_val, &[], false)
            }
            "__dir__" if owner == "traceback" => {
                self.call_builtin_object_bound_method(&self_val, "__dir__", &mut pos, &kw)
            }
            "__del__" if matches!(owner, "generator" | "coroutine" | "async_generator") => {
                reject_kw()?;
                if !pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "expected 0 arguments, got {}",
                        pos.len()
                    ));
                }
                if owner == "async_generator" {
                    Ok(Value::none())
                } else {
                    self.call_generator_method(self_val, "close", Vec::new())
                }
            }
            _ if matches!(owner, "code" | "frame") => {
                self.call_builtin_object_bound_method(&self_val, method, &mut pos, &kw)
            }
            _ if matches!(owner, "generator" | "coroutine" | "async_generator") => {
                reject_kw()?;
                self.call_generator_method(self_val, method, pos)
            }
            _ => Err(PyError::attribute_error(
                format!("'{owner}' object has no attribute '{method}'"),
                Some(method.to_string()),
                Some(self_val),
            )),
        }
    }

    pub(super) fn call_unregistered_builtin_function(
        &mut self,
        function: &Value,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        match function.kind() {
            // PEP 654: BaseExceptionGroup.derive / subgroup / split.  These need
            // interpreter access (to call a user predicate or a subclass's
            // overridden `derive`), so they are intercepted here rather than
            // declared as registry builtins.
            ValueKind::BuiltinFunction("BaseExceptionGroup.derive") => {
                self.exception_group_derive(args)
            }
            ValueKind::BuiltinFunction("BaseExceptionGroup.subgroup") => {
                self.exception_group_subgroup_or_split(args, false)
            }
            ValueKind::BuiltinFunction("BaseExceptionGroup.split") => {
                self.exception_group_subgroup_or_split(args, true)
            }
            ValueKind::BuiltinFunction("collections.deque._get_maxlen") => {
                let Some(ValueKind::PyInstance(inst)) = args.first().map(|a| a.value.kind()) else {
                    return Err(pyrust_core::type_err!(
                        "descriptor 'maxlen' for 'collections.deque' objects doesn't apply"
                    ));
                };
                Ok(
                    match pyrust_builtins::deque_storage::try_instance_maxlen(&inst.borrow()) {
                        Some(n) => Value::int(n as i64),
                        None => Value::none(),
                    },
                )
            }
            ValueKind::BuiltinFunction("collections.defaultdict._get_default_factory") => {
                let Some(ValueKind::PyInstance(inst)) = args.first().map(|a| a.value.kind()) else {
                    return Err(pyrust_core::type_err!(
                        "descriptor 'default_factory' for 'collections.defaultdict' objects doesn't apply"
                    ));
                };
                Ok(inst
                    .borrow()
                    .attrs
                    .get_slot("default_factory")
                    .cloned()
                    .unwrap_or_else(Value::none))
            }
            ValueKind::BuiltinFunction("collections.defaultdict._set_default_factory") => {
                let Some(ValueKind::PyInstance(inst)) = args.first().map(|a| a.value.kind()) else {
                    return Err(pyrust_core::type_err!(
                        "descriptor 'default_factory' for 'collections.defaultdict' objects doesn't apply"
                    ));
                };
                let value = args
                    .get(1)
                    .map(|a| a.value.clone())
                    .unwrap_or_else(Value::none);
                inst.borrow_mut()
                    .attrs
                    .insert_slot("default_factory", value);
                Ok(Value::none())
            }
            ValueKind::BuiltinFunction("collections.defaultdict._del_default_factory") => {
                let Some(ValueKind::PyInstance(inst)) = args.first().map(|a| a.value.kind()) else {
                    return Err(pyrust_core::type_err!(
                        "descriptor 'default_factory' for 'collections.defaultdict' objects doesn't apply"
                    ));
                };
                inst.borrow_mut()
                    .attrs
                    .insert_slot("default_factory", Value::none());
                Ok(Value::none())
            }
            ValueKind::BuiltinFunction("module.__init__") => call_module_init(args),
            ValueKind::BuiltinFunction("module.__repr__") => call_module_repr(args),
            ValueKind::BuiltinFunction("cell") => {
                if args.iter().any(|a| a.name.is_some()) {
                    return Err(pyrust_core::type_err!("cell() takes no keyword arguments"));
                }
                match args.len() {
                    0 => Ok(pyrust_builtins::cell::cell_empty()),
                    1 => Ok(pyrust_builtins::cell::cell_with_value(
                        args[0].value.clone(),
                    )),
                    n => Err(pyrust_core::type_err!(
                        "cell expected at most 1 argument, got {n}"
                    )),
                }
            }
            // Issue #2276: the unbound type-qualified object-level dunders
            // (`str.__hash__` / `int.__repr__` / `str.__str__` /
            // `int.__format__` / …) synthesised by `get_attr_class` for the
            // primitives that override them in CPython.  CPython attributes the
            // receiver guard to the *called* type (not `object`) and dispatches
            // through the type's own slot; emulate that by validating the
            // receiver here (slot-wrapper wording for `__hash__`/`__repr__`/
            // `__str__`, method_descriptor wording for `__format__`) and then
            // delegating to the shared `object.__X__` body / `apply_format_spec`
            // — the implementations that already render a bare primitive and a
            // subclass `PyInstance` correctly.
            ValueKind::BuiltinFunction(name)
                if name.split_once('.').is_some_and(|(_, m)| {
                    matches!(m, "__hash__" | "__repr__" | "__str__" | "__format__")
                }) && primitive_object_dunder_owner(name).is_some() =>
            {
                let (type_name, method) = name.split_once('.').unwrap();
                self.call_primitive_object_dunder(type_name, method, args)
            }
            ValueKind::BuiltinFunction(name)
                if name.split_once('.').is_some_and(|(owner, _)| {
                    matches!(
                        owner,
                        "dict_keys"
                            | "dict_items"
                            | "dict_values"
                            | "odict_keys"
                            | "odict_items"
                            | "odict_values"
                    )
                }) =>
            {
                let (type_name, method) = name.split_once('.').unwrap();
                self.call_dict_view_unbound_descriptor(type_name, method, args)
            }
            // Issue #3852: the class-level slot wrappers / method descriptors
            // of the `builtins` iterator types (`list_iterator.__next__`,
            // `range_iterator.__setstate__`, …).
            ValueKind::BuiltinFunction(name)
                if name.split_once('.').is_some_and(|(owner, _)| {
                    NativeIteratorClass::builtin_iterator_type_by_name(owner).is_some()
                }) =>
            {
                let (owner, method) = name.split_once('.').unwrap();
                let kind = NativeIteratorClass::builtin_iterator_type_by_name(owner)
                    .expect("owner checked by the arm guard");
                self.call_native_iterator_unbound(args, kind, method)
            }
            // `float.fromhex` is a classmethod: the first positional arg is the
            // string to parse.  It must be dispatched before the generic
            // `"float.*"` arm below so that the arg-0-is-receiver assumption
            // in that arm is not applied here.
            ValueKind::BuiltinFunction("float.fromhex") => {
                // Issue #2767: `float.fromhex` takes no keyword arguments; the
                // kwarg must be rejected before the string is parsed (CPython
                // raises TypeError even for a garbage/absent string arg).
                if args.iter().any(|a| a.name.is_some()) {
                    return Err(pyrust_core::type_err!(
                        "float.fromhex() takes no keyword arguments"
                    ));
                }
                // Accept both `float.fromhex(s)` and `(1.0).fromhex(s)`: a
                // leading float or class receiver is not part of the payload.
                let (receiver, payload) = float_classmethod_payload(args);
                if payload.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "float.fromhex() takes exactly one argument (0 given)"
                    ));
                }
                if payload.len() > 1 {
                    return Err(pyrust_core::type_err!(
                        "float.fromhex() takes exactly one argument ({} given)",
                        payload.len()
                    ));
                }
                let s_val = payload[0];
                if !crate::interpreter::is_str_or_str_subclass(s_val) {
                    return Err(pyrust_core::type_err!(
                        "bad argument type for built-in operation"
                    ));
                }
                let s = crate::interpreter::extract_str_value(s_val);
                let f = Value::float(pyrust_builtins::float::fromhex(&s)?);
                // `cls.fromhex(s)` on a float subclass returns `cls(result)`.
                if let Some(ValueKind::PyClass(class)) = receiver.map(Value::kind)
                    && primitive_class_kind(class).is_none()
                    && crate::interpreter::find_scalar_primitive_base(class) == Some("float")
                {
                    return self.call_class_expanded(
                        Rc::clone(class),
                        &[ExpandedCallArg {
                            name: None,
                            value: f,
                        }],
                    );
                }
                Ok(f)
            }
            // `float.__getformat__` is a classmethod answering which IEEE
            // layout the C `double`/`float` types use (CPython 3.12.3
            // `float___getformat___impl`).  Every supported target is
            // little-endian IEEE 754.
            ValueKind::BuiltinFunction("float.__getformat__") => {
                if args.iter().any(|a| a.name.is_some()) {
                    return Err(pyrust_core::type_err!(
                        "float.__getformat__() takes no keyword arguments"
                    ));
                }
                let (_, payload) = float_classmethod_payload(args);
                if payload.len() != 1 {
                    return Err(pyrust_core::type_err!(
                        "float.__getformat__() takes exactly one argument ({} given)",
                        payload.len()
                    ));
                }
                let arg = payload[0];
                if !crate::interpreter::is_str_or_str_subclass(arg) {
                    return Err(pyrust_core::type_err!(
                        "__getformat__() argument must be str, not {}",
                        pyrust_core::builtin_type_name(arg)
                    ));
                }
                match crate::interpreter::extract_str_value(arg).as_str() {
                    "double" | "float" => Ok(Value::string(if cfg!(target_endian = "big") {
                        "IEEE, big-endian"
                    } else {
                        "IEEE, little-endian"
                    })),
                    _ => Err(PyError::named(
                        "ValueError",
                        "__getformat__() argument 1 must be 'double' or 'float'",
                    )),
                }
            }
            // Issue #3881: class-level unbound methods and slot wrappers on
            // `type`, `function`, `method`, the 5 descriptor types,
            // `types.GenericAlias`, and `types.UnionType`.
            ValueKind::BuiltinFunction(name)
                if name.rsplit_once('.').is_some_and(|(t, _)| {
                    matches!(
                        t,
                        "type"
                            | "function"
                            | "method"
                            | "method_descriptor"
                            | "member_descriptor"
                            | "getset_descriptor"
                            | "wrapper_descriptor"
                            | "classmethod_descriptor"
                            | "method-wrapper"
                            | "builtin_function_or_method"
                            | "module"
                            | "types.GenericAlias"
                            | "types.UnionType"
                    )
                }) =>
            {
                let (owner, method) = name.rsplit_once('.').unwrap();
                self.call_object_protocol_type_unbound(owner, method, args)
            }
            // Issues #1413, #3870: class-level unbound methods and slot
            // wrappers on `code`, `frame`, `traceback`, `generator`,
            // `coroutine`, `async_generator`, and `cell`.
            ValueKind::BuiltinFunction(name)
                if name.split_once('.').is_some_and(|(t, m)| {
                    matches!(
                        t,
                        "code"
                            | "frame"
                            | "traceback"
                            | "generator"
                            | "coroutine"
                            | "async_generator"
                            | "cell"
                    ) && m != "__class_getitem__"
                }) =>
            {
                let (owner, method) = name.split_once('.').unwrap();
                self.call_opaque_type_unbound(owner, method, args)
            }
            // PEP 585: `__class_getitem__` classmethods on built-in collection
            // types.  Sentinel names follow the pattern
            // `"<type>.__class_getitem__"` (declared by provider metadata and
            // materialized by primitive-class bootstrap).
            // This arm handles the direct-call path:
            //   `list.__class_getitem__(int)` → GenericAlias(list, (int,))
            // The `list[int]` subscript path is handled directly in
            // `eval_index` without passing through here.
            // This arm must come before the instance-method arm below because
            // `"list.__class_getitem__"` would otherwise match that arm's
            // `"list"` prefix guard and raise a spurious descriptor TypeError.
            ValueKind::BuiltinFunction(name)
                if name
                    .split_once('.')
                    .is_some_and(|(_, m)| m == "__class_getitem__") =>
            {
                let type_name = name.split_once('.').unwrap().0;
                // Recover the origin class value.  Built-in primitives
                // (`list`/`dict`/…) come from the per-thread singleton; the
                // `collections` container classes (issue #2603) are looked up
                // on the already-imported `collections` module by name, since
                // their sentinel carries only the bare class name.
                let origin_class = primitive_class_by_name(type_name)
                    .or_else(|| self.collections_class_by_name(type_name))
                    .ok_or_else(|| {
                        PyError::runtime(format!(
                            "internal: unknown class for __class_getitem__: {type_name}"
                        ))
                    })?;
                // Accept one positional argument: the type parameter(s).
                //   `list.__class_getitem__(int)`       → args[0] = int
                //   `list.__class_getitem__((str, int))` → args[0] = (str, int)
                let index = args
                    .iter()
                    .find(|a| a.name.is_none())
                    .map(|a| a.value.clone())
                    .ok_or_else(|| {
                        pyrust_core::type_err!(
                            "descriptor '__class_getitem__' of '{type_name}' object \
                                 needs an argument"
                        )
                    })?;
                let is_tuple = matches!(index.kind(), ValueKind::Tuple(_));
                let type_args = if is_tuple {
                    index
                } else {
                    Value::tuple(vec![index])
                };
                Ok(pyrust_builtins::generic_alias::generic_alias(
                    Value::py_class(origin_class),
                    type_args,
                ))
            }
            // `bytes.fromhex` is a classmethod: the first positional arg is the
            // hex string to decode.  Must appear before the generic `bytes.*`
            // arm so that the arg-0-is-receiver assumption there is not applied.
            ValueKind::BuiltinFunction("bytes.fromhex") => {
                pyrust_builtins::bytes::validate_method_keywords(
                    "fromhex",
                    args.iter().any(|arg| arg.name.is_some()),
                )?;
                // Strip any leading bytes receiver or PyClass arg (from instance
                // calls like `b''.fromhex(s)` or `bytes.fromhex(s)`), then
                // enforce exactly one remaining positional argument.
                let positional_args: Vec<_> = args
                    .iter()
                    .filter(|a| {
                        a.name.is_none()
                            && !matches!(
                                a.value.kind(),
                                ValueKind::Bytes(_) | ValueKind::PyClass(_)
                            )
                    })
                    .collect();
                let n_payload = positional_args.len();
                if n_payload == 0 {
                    return Err(pyrust_core::type_err!(
                        "bytes.fromhex() takes exactly one argument (0 given)"
                    ));
                }
                if n_payload > 1 {
                    return Err(pyrust_core::type_err!(
                        "bytes.fromhex() takes exactly one argument ({n_payload} given)"
                    ));
                }
                let s_val = positional_args
                    .first()
                    .map(|a| a.value.clone())
                    .ok_or_else(|| {
                        pyrust_core::type_err!(
                            "bytes.fromhex() takes exactly one argument (0 given)"
                        )
                    })?;
                let s = match s_val.kind() {
                    ValueKind::Str(s) => s.to_string(),
                    _ => {
                        return Err(pyrust_core::type_err!(
                            "fromhex() argument must be str, not {}",
                            pyrust_core::builtin_type_name(&s_val)
                        ));
                    }
                };
                pyrust_builtins::bytes::bytes_fromhex(&s).map(Value::bytes)
            }
            // `bytearray.fromhex` is a classmethod, same pattern as `bytes.fromhex`.
            ValueKind::BuiltinFunction("bytearray.fromhex") => {
                pyrust_builtins::bytearray::validate_method_keywords(
                    "fromhex",
                    args.iter().any(|arg| arg.name.is_some()),
                )?;
                let positional_args: Vec<_> = args
                    .iter()
                    .filter(|a| {
                        a.name.is_none()
                            && !matches!(
                                a.value.kind(),
                                ValueKind::BuiltinObject { ops, .. }
                                    if ops.canonical_class_tag()
                                        == Some(pyrust_core::CanonicalClassTag::Bytearray)
                            )
                            && !matches!(a.value.kind(), ValueKind::PyClass(_))
                    })
                    .collect();
                let n_payload = positional_args.len();
                if n_payload == 0 {
                    return Err(pyrust_core::type_err!(
                        "bytearray.fromhex() takes exactly one argument (0 given)"
                    ));
                }
                if n_payload > 1 {
                    return Err(pyrust_core::type_err!(
                        "bytearray.fromhex() takes exactly one argument ({n_payload} given)"
                    ));
                }
                let s_val = positional_args
                    .first()
                    .map(|a| a.value.clone())
                    .ok_or_else(|| {
                        pyrust_core::type_err!(
                            "bytearray.fromhex() takes exactly one argument (0 given)"
                        )
                    })?;
                let s = match s_val.kind() {
                    ValueKind::Str(s) => s.to_string(),
                    _ => {
                        return Err(pyrust_core::type_err!(
                            "fromhex() argument must be str, not {}",
                            pyrust_core::builtin_type_name(&s_val)
                        ));
                    }
                };
                pyrust_builtins::bytes::bytes_fromhex(&s).map(pyrust_builtins::bytearray::bytearray)
            }
            // `bytes.maketrans` is a staticmethod: args contains only the two
            // from/to bytes arguments (no implicit receiver).  Both `bytes.maketrans(f, t)`
            // and `b''.maketrans(f, t)` resolve to the same unbound BuiltinFunction,
            // so args is always exactly [from, to] without a prepended receiver.
            // Must appear before the generic `bytes.*` arm, which expects args[0]
            // to be the bytes receiver.
            ValueKind::BuiltinFunction("bytes.maketrans") => {
                pyrust_builtins::bytes::validate_method_keywords(
                    "maketrans",
                    args.iter().any(|arg| arg.name.is_some()),
                )?;
                // Coerce bytes/bytearray subclass instances to their backing
                // bytes-like value so `bytes_maketrans` accepts them (#2677).
                let positional: Vec<Value> = args
                    .iter()
                    .filter(|a| a.name.is_none())
                    .map(|a| a.value.clone())
                    .collect();
                pyrust_builtins::bytes::validate_method_positional_arity(
                    "maketrans",
                    positional.len(),
                )?;
                let positional: Vec<Value> = positional
                    .into_iter()
                    .map(coerce_bytes_subclass_arg)
                    .collect();
                pyrust_builtins::bytes::bytes_maketrans(&positional)
            }
            // `bytearray.maketrans` is a staticmethod that returns `bytes`,
            // identical to `bytes.maketrans`. Same arg-handling pattern: no
            // implicit receiver, delegate to the shared `bytes_maketrans` impl.
            ValueKind::BuiltinFunction("bytearray.maketrans") => {
                pyrust_builtins::bytearray::validate_method_keywords(
                    "maketrans",
                    args.iter().any(|arg| arg.name.is_some()),
                )?;
                let positional: Vec<Value> = args
                    .iter()
                    .filter(|a| a.name.is_none())
                    .map(|a| a.value.clone())
                    .collect();
                pyrust_builtins::bytearray::validate_method_positional_arity(
                    "maketrans",
                    positional.len(),
                )?;
                let positional: Vec<Value> = positional
                    .into_iter()
                    .map(coerce_bytes_subclass_arg)
                    .collect();
                pyrust_builtins::bytes::bytes_maketrans(&positional)
            }
            // `str.maketrans` is a staticmethod: same pattern as `bytes.maketrans`.
            // Must appear before the generic `str.*` arm.
            ValueKind::BuiltinFunction("str.maketrans") => {
                pyrust_builtins::string::validate_method_keywords(
                    "maketrans",
                    args.iter().any(|arg| arg.name.is_some()),
                )?;
                let positional: Vec<Value> = args
                    .iter()
                    .filter(|a| a.name.is_none())
                    .map(|a| a.value.clone())
                    .collect();
                pyrust_builtins::string::validate_method_positional_arity(
                    "maketrans",
                    positional.len(),
                )?;
                pyrust_builtins::string::str_maketrans(&positional)
            }
            // `int.from_bytes` is a classmethod.  Must appear before the generic
            // `int.*` arm so that the arg-0-is-receiver assumption there is not
            // applied here.  Both `int.from_bytes(b, 'big')` and
            // `(5).from_bytes(b, 'big')` bind the canonical class through the
            // explicit native-classmethod descriptor. Strip that typed receiver
            // before the interpreter-aware source conversion.
            ValueKind::BuiltinFunction("int.from_bytes") => {
                let mut pos: Vec<Value> = args
                    .iter()
                    .filter(|a| a.name.is_none())
                    .map(|a| a.value.clone())
                    .collect();
                if pos
                    .first()
                    .is_some_and(|value| matches!(value.kind(), ValueKind::PyClass(_)))
                {
                    pos.remove(0);
                }
                let mut kw: PyDict = PyDict::default();
                for a in args {
                    if let Some(name) = &a.name {
                        kw.insert(PyKey::str_from(name.as_str()), a.value.clone());
                    }
                }
                // The `bytes` source may be any bytes-like object (bytes,
                // bytearray, memoryview) or any iterable of ints in 0..=255.
                // Resolve it to concrete `bytes` here — where the interpreter is
                // available to drive user `__iter__` — before the receiver-only
                // `int_from_bytes` decodes the big-endian/little-endian integer.
                self.resolve_from_bytes_source(&mut pos, &mut kw)?;
                pyrust_builtins::int::int_from_bytes(&pos, &kw)
            }
            // #462: class-method-of-primitive dispatch.  When a primitive
            // class's provider metadata materializes an ordinary
            // `BuiltinFunction("<type>.<method>")`, calling it dispatches like
            // a bound method with `args[0]` as the receiver. Mirrors the bound
            // arm above so `str.upper(s)` and `s.upper()` share a per-type
            // `call` fn. `str.format` is handled by the preceding arm because
            // it threads kwargs into the template.
            ValueKind::BuiltinFunction(name)
                if name.split_once('.').is_some_and(|(t, _)| {
                    matches!(
                        t,
                        "int"
                            | "bool"
                            | "float"
                            | "bytes"
                            | "bytearray"
                            | "str"
                            | "list"
                            | "tuple"
                            | "dict"
                            | "set"
                            | "complex"
                            | "frozenset"
                            | "mappingproxy"
                            | "range"
                            | "slice"
                            | "memoryview"
                    )
                }) =>
            {
                let (type_name, method) = name.split_once('.').unwrap();
                // CPython exposes most dunders (`str.__getitem__`, `list.__add__`,
                // …) as *slot wrappers* and regular methods (`str.upper`, …) as
                // *method_descriptors*; the two raise differently worded receiver
                // guards.  See issue #2266.  A handful of dunders are *per-type*
                // method_descriptors rather than slot wrappers — e.g.
                // `dict`/`set`/`frozenset`.__contains__ (but `str`/`list`/`tuple`/
                // `bytes`.__contains__ stay slot wrappers).  Treat those as
                // method_descriptors so they get the "unbound method …" / "doesn't
                // apply to …" wording.
                let is_method_descriptor_dunder = matches!(
                    (type_name, method),
                    ("dict" | "set" | "frozenset", "__contains__")
                        // Issue #2297: `int.__round__`/`__trunc__`/`__floor__`/
                        // `__ceil__` are method_descriptors (the "doesn't apply
                        // to" receiver-guard wording); `int.__index__` stays a
                        // slot wrapper.
                        | ("int", "__round__" | "__trunc__" | "__floor__" | "__ceil__")
                        // Issue #3326: method_descriptors since CPython 3.11.
                        | ("complex", "__complex__")
                        | ("bytes", "__bytes__")
                        | ("range", "__reversed__" | "__reduce__")
                        | ("slice", "__reduce__")
                        | ("memoryview", "__enter__" | "__exit__")
                        // Issue #2760: `__getnewargs__` is a method_descriptor on
                        // every numeric/immutable-sequence primitive, so its
                        // receiver-guard uses the "doesn't apply to" wording.
                        | (
                            "int" | "bool" | "float" | "complex" | "str" | "bytes" | "tuple",
                            "__getnewargs__"
                        )
                );
                let is_dunder = method.starts_with("__")
                    && method.ends_with("__")
                    && !is_method_descriptor_dunder;
                // Builtin descriptor receivers are positional-only.  Locate
                // the first positional value rather than treating a leading
                // keyword as `self`; calls with keywords but no receiver must
                // keep the descriptor-needs-argument error (#2847).
                let (self_index, self_arg) = args
                    .iter()
                    .enumerate()
                    .find(|(_, arg)| arg.name.is_none())
                    .ok_or_else(|| {
                        if is_dunder {
                            pyrust_core::descriptor_needs_arg!(method, type_name)
                        } else {
                            pyrust_core::descriptor_needs_arg!(method, type_name, method)
                        }
                    })?;
                let self_val = self_arg.value.clone();
                let mut pos: Vec<Value> = Vec::with_capacity(args.len().saturating_sub(1));
                let mut kw: PyDict = PyDict::default();
                for (index, a) in args.iter().enumerate() {
                    if index == self_index {
                        continue;
                    }
                    match &a.name {
                        Some(n) => {
                            kw.insert(PyKey::str_from(n.as_str()), a.value.clone());
                        }
                        None => pos.push(a.value.clone()),
                    }
                }
                // Issue #976/#994: if `self_val` is a PyInstance with a
                // `__builtin_data__` backing value (set at construction for
                // subclasses of dict/list/set/frozenset/tuple), use that
                // backing value as the effective receiver so the kind_ok
                // check and dispatch below see the expected primitive type.
                // Issue #1204: same for str/int/float/bytes subclasses.
                // Whether the ORIGINAL receiver was an OrderedDict (or
                // subclass) instance — the view-constructing dict methods
                // need this AFTER backing normalisation erases it (#2436:
                // the bound `dict.keys` route lost the odict tag).
                let mut receiver_ordered = false;
                let self_val = if is_subclassable_builtin_type_name(type_name) {
                    // Extract the Rc before kind() drops its borrow.
                    let maybe_inst = if let ValueKind::PyInstance(inst) = self_val.kind() {
                        Some(Rc::clone(inst))
                    } else {
                        None
                    };
                    if let Some(inst) = maybe_inst {
                        receiver_ordered =
                            is_ordered_dict_class_or_subclass(&Rc::clone(&inst.borrow().class));
                        coerce_subclass_backing(&self_val, &[]).unwrap_or(self_val)
                    } else {
                        self_val
                    }
                } else {
                    self_val
                };
                // Receiver-type guard: validate `self_val`'s kind matches
                // `type_name` before dispatch — otherwise the per-type call fn
                // surfaces an internal `"expected dict"` / `"receiver is not a
                // list"` runtime error instead of the descriptor TypeError that
                // CPython raises.  See Copilot review on #463.
                let kind_ok = match (type_name, self_val.kind()) {
                    ("int", ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Bool(_)) => true,
                    // Issue #2424: `bool.__and__(True, False)` — the bool-owned
                    // slot wrappers only accept a `bool` receiver in CPython.
                    ("bool", ValueKind::Bool(_)) => true,
                    ("float", ValueKind::Float(_)) => true,
                    ("bytes", ValueKind::Bytes(_)) => true,
                    // Issue #2770: `bytearray` is a `BuiltinObject`, not a
                    // dedicated `ValueKind`; gate on its ops `type_name` so the
                    // unbound form (`bytearray.replace(ba, …)`) accepts a real
                    // bytearray receiver and rejects everything else with the
                    // descriptor TypeError.
                    ("bytearray", ValueKind::BuiltinObject { ops, .. })
                        if ops.canonical_class_tag()
                            == Some(pyrust_core::CanonicalClassTag::Bytearray) =>
                    {
                        true
                    }
                    ("str", ValueKind::Str(_)) => true,
                    ("list", ValueKind::List(_)) => true,
                    ("tuple", ValueKind::Tuple(_)) => true,
                    ("dict", ValueKind::Dict(_)) => true,
                    ("set", ValueKind::Set(_)) => true,
                    ("complex", ValueKind::Complex(_, _)) => true,
                    ("frozenset", ValueKind::BuiltinObject { ops, .. })
                        if ops.canonical_class_tag()
                            == Some(pyrust_core::CanonicalClassTag::Frozenset) =>
                    {
                        true
                    }
                    ("mappingproxy", ValueKind::BuiltinObject { ops, .. })
                        if ops.canonical_class_tag()
                            == Some(pyrust_core::CanonicalClassTag::MappingProxy) =>
                    {
                        true
                    }
                    ("range", ValueKind::Range { .. } | ValueKind::BigRange { .. }) => true,
                    ("slice", ValueKind::BuiltinObject { ops, .. })
                        if pyrust_builtins::slice::is_slice_ops(ops) =>
                    {
                        true
                    }
                    ("memoryview", ValueKind::BuiltinObject { ops, .. })
                        if pyrust_builtins::memoryview::is_memoryview_ops(ops) =>
                    {
                        true
                    }
                    _ => false,
                };
                if !kind_ok {
                    let actual = pyrust_core::builtin_type_name(&self_val);
                    return Err(if is_dunder {
                        pyrust_core::descriptor_requires!(method, type_name, actual)
                    } else {
                        pyrust_core::descriptor_requires!(method, type_name, actual, method)
                    });
                }
                // Issue #2387 / #1909: protocol dunders (`__iter__`, `__add__`,
                // `__mod__`, `__getitem__`, …) called type-level with a
                // builtin-*subclass* receiver (`list.__iter__(LI([1]))`,
                // `list.__add__(LI([1]), [2])`) reach this arm because the
                // non-subclass form was already intercepted upstream.  Route the
                // unwrapped backing through the shared dispatcher (the per-type
                // `call` below has no body for several of these slots and would
                // leak a RuntimeError).
                if method.starts_with("__") && is_protocol_dunder(type_name, method) {
                    if !kw.is_empty() {
                        // Issue #2398: named method-wrapper vs anonymous slot
                        // wrapper keyword-rejection wording (issue #2291).
                        return Err(if is_named_protocol_wrapper(method, type_name) {
                            pyrust_core::type_err!(
                                "{type_name}.{method}() takes no keyword arguments"
                            )
                        } else {
                            pyrust_core::type_err!("wrapper {method}() takes no keyword arguments")
                        });
                    }
                    if matches!(self_arg.value.kind(), ValueKind::PyInstance(_))
                        && (is_mutable_builtin_inplace_dunder(method)
                            || (method == "__iter__" && type_name == "bytearray"))
                    {
                        return self.dispatch_builtin_subclass_protocol_dunder(
                            method,
                            &self_arg.value,
                            self_val,
                            pos,
                        );
                    }
                    // `int.__rand__`/`__ror__`/`__rxor__` are the int-owned slots:
                    // `bool` overrides them to stay a `bool`, so the int form
                    // normalises `bool` operands (`int.__rand__(True, True)` is
                    // the int `1`, not `True`).
                    if type_name == "int" && matches!(method, "__rand__" | "__ror__" | "__rxor__") {
                        let to_int = |v: &Value| match v.kind() {
                            ValueKind::Bool(b) => Value::int(b as i64),
                            _ => v.clone(),
                        };
                        let self_val = to_int(&self_val);
                        let pos: Vec<Value> = pos.iter().map(to_int).collect();
                        return self.dispatch_builtin_protocol_dunder(method, self_val, pos);
                    }
                    return self.dispatch_builtin_protocol_dunder(method, self_val, pos);
                }

                // Exact container methods have one interpreter adapter shared
                // with bound methods and both CallMethod opcodes.  The generic
                // callable router validates the descriptor receiver above, then
                // hands off without owning any list/dict/tuple/str/set names.
                if type_name == "dict"
                    && matches!(self_arg.value.kind(), ValueKind::PyInstance(_))
                    && let Some(spec) = pyrust_builtins::dict::method_spec(method)
                    && spec.view_method().is_some()
                {
                    spec.validate_keywords(!kw.is_empty())?;
                    spec.validate_positional_arity(pos.len())?;
                    return Self::dict_view_for_owner(
                        &self_val,
                        spec.method().name(),
                        receiver_ordered,
                        self_arg.value.clone(),
                    );
                }
                if let Some(kind) = BuiltinContainerKind::from_type_name(type_name)
                    .filter(|kind| kind.supports_direct_method(method))
                {
                    return self.dispatch_builtin_container_method(
                        kind,
                        self_val,
                        method,
                        pos.into(),
                        &kw,
                        receiver_ordered,
                    );
                }

                match type_name {
                    "int" => {
                        self.resolve_to_bytes_length(method, &mut pos, &mut kw)?;
                        pyrust_builtins::int::call(method, &self_val, &pos, &kw)
                    }
                    "float" => {
                        if !kw.is_empty() {
                            return Err(pyrust_core::type_err!(
                                "float.{method}() takes no keyword arguments"
                            ));
                        }
                        let f = match self_val.kind() {
                            ValueKind::Float(f) => f,
                            _ => unreachable!("kind_ok guard above"),
                        };
                        pyrust_builtins::float::call(method, f, &pos)
                    }
                    "bytes" => {
                        // Accept bytes-subclass / bytearray args (#1928);
                        // partition/rpartition echo the original separator
                        // object as the middle element (#2680).
                        self.call_bytes_method_with_protocols(method, &self_val, pos, &kw)
                    }
                    "complex" => {
                        // Issue #2760: `__getnewargs__` takes no keyword
                        // arguments; the receiver-only `complex::call` discards
                        // `kw` otherwise.
                        if method == "__getnewargs__" && !kw.is_empty() {
                            return Err(pyrust_core::type_err!(
                                "complex.__getnewargs__() takes no keyword arguments"
                            ));
                        }
                        // Issue #2767: complex methods take no keyword
                        // arguments; the receiver-only `complex::call` discards
                        // `kw`, so guard here before delegating.
                        if !kw.is_empty() {
                            return Err(pyrust_core::type_err!(
                                "complex.{method}() takes no keyword arguments"
                            ));
                        }
                        pyrust_builtins::complex::call(method, &self_val, pos)
                    }
                    "frozenset" => {
                        pyrust_builtins::frozenset::validate_method_keywords(
                            method,
                            !kw.is_empty(),
                        )?;
                        self.call_frozenset_method(method, self_val, pos)
                    }
                    // Issue #2770: the unbound `bytearray.<method>(ba, …)` form.
                    // `bytearray` is a `BuiltinObject`, so dispatch through its
                    // ops table exactly like the bound `ba.<method>(…)` path
                    // (kwarg rejection + bytes-subclass arg coercion + lazy
                    // iterator driving for `join`/`extend`).
                    "bytearray" => {
                        pyrust_builtins::bytearray::validate_method_keywords(
                            method,
                            !kw.is_empty(),
                        )?;
                        let mut args_vec = pos;
                        let splitlines = method == "splitlines";
                        if let Some(bound) =
                            self.bind_bytearray_splitlines_keepends(method, &args_vec, &kw)?
                        {
                            args_vec = bound;
                        }
                        if method == "join" {
                            args_vec = self.prepare_bytearray_join_args(args_vec)?;
                        } else {
                            args_vec = coerce_bytes_subclass_method_args(method, args_vec);
                        }
                        if method == "extend" {
                            args_vec = self.prepare_bytearray_extend_args(args_vec)?;
                        }
                        let empty_kw = PyDict::default();
                        let coerced_kw = if splitlines {
                            None
                        } else {
                            coerce_bytes_subclass_method_kwargs(method, &kw)
                        };
                        let kw = if splitlines {
                            &empty_kw
                        } else {
                            coerced_kw.as_ref().unwrap_or(&kw)
                        };
                        if method == "decode" {
                            return self.call_bytearray_decode(&self_val, &args_vec, kw);
                        }
                        let kw_str: indexmap::IndexMap<String, Value> = kw
                            .iter()
                            .map(|(k, v)| {
                                let key = match k {
                                    PyKey::Str(s) => s.as_str().unwrap_or("").to_owned(),
                                    _ => String::new(),
                                };
                                (key, v.clone())
                            })
                            .collect();
                        match self_val.kind() {
                            ValueKind::BuiltinObject { ops, state } => {
                                ops.call_method(state, method, args_vec, &kw_str)
                            }
                            _ => unreachable!("kind_ok guard above"),
                        }
                    }
                    "mappingproxy" => {
                        self.call_builtin_object_bound_method(&self_val, method, &mut pos, &kw)
                    }
                    "range" => {
                        if method == "__reduce__" {
                            if !kw.is_empty() {
                                return Err(pyrust_core::type_err!(
                                    "range.__reduce__() takes no keyword arguments"
                                ));
                            }
                            return self.eval_object_reduce(&self_val, None);
                        }
                        match self_val.kind() {
                            ValueKind::Range { .. } => {
                                self.call_range_bound_method(&self_val, method, &mut pos, &kw)
                            }
                            ValueKind::BigRange { .. } => {
                                self.call_big_range_bound_method(&self_val, method, &mut pos, &kw)
                            }
                            _ => unreachable!("kind_ok guard above"),
                        }
                    }
                    "slice" => {
                        if method == "__reduce__" {
                            if !kw.is_empty() {
                                return Err(pyrust_core::type_err!(
                                    "slice.__reduce__() takes no keyword arguments"
                                ));
                            }
                            if !pos.is_empty() {
                                return Err(pyrust_core::type_err!(
                                    "slice.__reduce__() takes no arguments ({} given)",
                                    pos.len()
                                ));
                            }
                            return self.eval_object_reduce(&self_val, None);
                        }
                        self.call_builtin_object_bound_method(&self_val, method, &mut pos, &kw)
                    }
                    "memoryview" => {
                        self.call_builtin_object_bound_method(&self_val, method, &mut pos, &kw)
                    }
                    _ => unreachable!("guard matched type_name above"),
                }
            }
            _ => Err(pyrust_core::type_err!(
                "'{}' object is not callable",
                pyrust_core::error_type_name(function)
            )),
        }
    }
}

/// Split the positional arguments of a `float` classmethod call (`fromhex`,
/// `__getformat__`) into its receiver and payload.  Class calls
/// (`float.fromhex(s)`, `Sub.fromhex(s)`) pass the class first and instance
/// calls (`(1.0).fromhex(s)`) pass the float first.
fn float_classmethod_payload(args: &[ExpandedCallArg]) -> (Option<&Value>, Vec<&Value>) {
    let positional: Vec<&Value> = args
        .iter()
        .filter(|a| a.name.is_none())
        .map(|a| &a.value)
        .collect();
    match positional.as_slice() {
        [first, rest @ ..]
            if matches!(first.kind(), ValueKind::PyClass(_))
                || (!rest.is_empty() && matches!(first.kind(), ValueKind::Float(_))) =>
        {
            (Some(*first), rest.to_vec())
        }
        _ => (None, positional),
    }
}
