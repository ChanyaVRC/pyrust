impl Interpreter {
    fn call_class_bound_builtin_method(
        &mut self,
        receiver: &Value,
        method: &str,
        pos: &[Value],
        kw: &PyDict,
    ) -> Result<Value> {
        let ValueKind::PyClass(class) = receiver.kind() else {
            unreachable!("receiver family checked by bound method dispatcher");
        };
        // `type.mro()` — returns the MRO as a list (same entries
        // as `__mro__` tuple).  CPython's `type.mro(self)` is a
        // C slot that returns `list(self.__mro__)`.
        //
        // Two call forms:
        //   B.mro()          → bound receiver is B, pos is empty
        //   type.mro(B)      → bound receiver is `type`, pos[0] is B
        let class = Rc::clone(class);
        match method {
            "mro" => {
                // Determine the target class.  When the bound receiver
                // IS the `type` metaclass, the first positional arg is
                // the self argument (unbound descriptor form).  When
                // the receiver is any other class, mro() takes no
                // extra arguments.
                let receiver_is_type = Rc::ptr_eq(&class, &type_class_singleton());
                let target_class: Rc<RefCell<PyClass>> = if receiver_is_type {
                    // Unbound descriptor call: type.mro(B).
                    // Requires exactly one positional arg that is a type,
                    // with no extra positional or keyword arguments.
                    if pos.is_empty() {
                        return Err(pyrust_core::descriptor_needs_arg!("mro", "type", method));
                    }
                    // pos[0] is the self (type) argument.
                    let maybe_class = match pos[0].kind() {
                        ValueKind::PyClass(c) => Some(Rc::clone(c)),
                        _ => None,
                    };
                    let target = match maybe_class {
                        Some(c) => c,
                        None => {
                            let type_name = pyrust_core::builtin_type_name(&pos[0]).to_string();
                            return Err(pyrust_core::type_err!(
                                "descriptor 'mro' for 'type' objects doesn't apply to a '{type_name}' object",
                            ));
                        }
                    };
                    // After resolving self, no extra positional args or kwargs allowed.
                    reject_kwargs!(kw, "type.mro");
                    if pos.len() > 1 {
                        let extra = pos.len() - 1;
                        return Err(pyrust_core::type_err!(
                            "type.mro() takes no arguments ({extra} given)",
                        ));
                    }
                    target
                } else if pos.is_empty() && kw.is_empty() {
                    // Bound call: B.mro()
                    class
                } else if !kw.is_empty() {
                    // Keyword arguments are never accepted.
                    let class_name = class.borrow().name.clone();
                    return Err(pyrust_core::type_err!(
                        "{class_name}.mro() takes no keyword arguments"
                    ));
                } else {
                    // Too many positional arguments.
                    let n = pos.len();
                    let class_name = class.borrow().name.clone();
                    return Err(pyrust_core::type_err!(
                        "{class_name}.mro() takes no arguments ({n} given)",
                    ));
                };
                Ok(Value::list(class_mro_items(&target_class)?))
            }
            "__subclasses__" => {
                // CPython: type.__subclasses__(self) → list of direct subclasses.
                // Takes no arguments. Prunes stale weak refs lazily.
                // CPython distinguishes kw vs positional:
                //   A.__subclasses__(1)       → "takes no arguments (1 given)"
                //   A.__subclasses__(x=1)     → "takes no keyword arguments"
                //   A.__subclasses__(1, x=2)  → "takes no keyword arguments"
                let class_name = class.borrow().name.clone();
                reject_kwargs!(kw, "{class_name}.__subclasses__");
                let n_pos = pos.len();
                if n_pos > 0 {
                    return Err(pyrust_core::type_err!(
                        "{class_name}.__subclasses__() takes no arguments ({n_pos} given)",
                    ));
                }
                Ok(Value::list(class_direct_subclasses(&class)))
            }
            // Issue #1563: `dict.fromkeys` classmethod on a dict subclass.
            // `env.rs` binds the subclass as the receiver when `fromkeys` is
            // looked up on a non-primitive dict subclass.  Collect the iterable
            // and optional default, call `cls()` to construct an empty instance,
            // then replace its `__builtin_data__` with the populated dict.
            "fromkeys" => {
                reject_kwargs!(kw, "{}.fromkeys", class.borrow().name);
                if pos.is_empty() {
                    return Err(pyrust_core::type_err!(
                        "fromkeys expected at least 1 argument, got 0"
                    ));
                }
                if pos.len() > 2 {
                    let n = pos.len();
                    return Err(pyrust_core::type_err!(
                        "fromkeys expected at most 2 arguments, got {n}",
                    ));
                }
                let default_val = pos.get(1).cloned().unwrap_or_else(Value::none);
                self.dict_fromkeys_into_class(class, &pos[0], default_val)
            }
            _ => {
                let class_name = class.borrow().name.clone();
                Err(PyError::attribute_error(
                    format!("type object '{class_name}' has no attribute '{method}'"),
                    Some(method.to_string()),
                    Some(Value::py_class(Rc::clone(&class))),
                ))
            }
        }
    }
}

impl Interpreter {
    /// `dict.fromkeys(iterable, value)` for a class other than exact `dict`
    /// (issue #3752, L11), following CPython's `_PyDict_FromKeys`: build
    /// `cls()` first (so `__new__`/`__init__` and metaclass hooks run), then
    /// consume `iterable` lazily and store each key with `PyObject_SetItem`.
    /// A subclass `__setitem__` therefore sees every `(key, value)` pair, while
    /// an un-overridden subclass stays on the backing-dict store inside
    /// `exec_set_item`.
    pub(crate) fn dict_fromkeys_into_class(
        &mut self,
        class: Rc<RefCell<PyClass>>,
        iterable: &Value,
        default_val: Value,
    ) -> Result<Value> {
        let instance = self.call_class_expanded(class, &[])?;
        let iterator = make_iterator(self, iterable)?;
        while let Some(key) = self.try_call_next(&iterator)? {
            let mut scratch = vec![instance.clone(), key, default_val.clone()];
            // SAFETY: `scratch` outlives `regs`, is not otherwise borrowed, and
            // the pointer/length describe exactly its allocation.
            let mut regs = unsafe { RegSlice::from_raw(scratch.as_mut_ptr(), scratch.len()) };
            self.exec_set_item(&mut regs, 0, 0, 1, 2)?;
        }
        Ok(instance)
    }
}
