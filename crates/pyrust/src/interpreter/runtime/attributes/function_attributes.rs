// Function-object attribute semantics.
impl Interpreter {
    pub(super) fn get_function_attribute(
        &mut self,
        target: &Value,
        func: &Rc<UserFunction>,
        name: &str,
    ) -> Result<Value> {
        if is_method_wrapper_function(func) && is_method_wrapper_dict_name(name) {
            // These live in the wrapper's own `__dict__` once it exists.
            let attrs_rc = func_attrs_rc(func);
            let stored = attrs_rc
                .borrow()
                .as_dict()
                .and_then(|d| d.get(&StrKey(name)).cloned());
            return stored.ok_or_else(|| {
                let type_name = if func.kind == UserFunctionKind::StaticMethod {
                    pyrust_builtins::classmethod::STATIC_TYPE_NAME
                } else {
                    pyrust_builtins::classmethod::CLASS_TYPE_NAME
                };
                PyError::attribute_error(
                    format!("'{type_name}' object has no attribute '{name}'"),
                    Some(name.to_string()),
                    Some(target.clone()),
                )
            });
        }
        match name {
            "__name__" => {
                return Ok(Value::string(func.effective_name()));
            }
            "__qualname__" => {
                let q = func.effective_qualname();
                return Ok(Value::string(q));
            }
            "__module__" => return Ok(func.module_value()),
            "__doc__" => return Ok(func.doc.borrow().clone()),
            "__dict__" => {
                // Return the live dict object — CPython returns the same
                // object every time, so `d = f.__dict__; d['x'] = 1`
                // makes `f.x` visible.  Initialise lazily on first access.
                let attrs_rc = func_attrs_rc(func);
                return Ok(attrs_rc.borrow().clone());
            }
            "__annotations__" => {
                // Lazily materialised (#2256) and stored, so repeated reads
                // yield the same object identity, matching CPython:
                // `f.__annotations__ is f.__annotations__` is True.
                return Ok(func.annotations_value());
            }
            "__defaults__" => {
                // #2395: tuple of positional defaults, or the per-object
                // override set via `f.__defaults__ = …`.  `None` when no
                // positional default exists (CPython semantics).
                return Ok(func.defaults_value());
            }
            "__kwdefaults__" => {
                // #2395: dict of keyword-only defaults, or the per-object
                // override set via `f.__kwdefaults__ = …`.  `None` when
                // none exist (CPython returns `None`, not an empty dict).
                return Ok(func.kwdefaults_value());
            }
            "__globals__" => {
                // The globals provider captured by this function's defining
                // root, which may be an explicit exec/eval dictionary rather
                // than the interpreter currently invoking it.
                return Ok(self.globals_for_environment(&func.env));
            }
            "__builtins__" if func.kind == UserFunctionKind::Regular => {
                return self.resolve_function_builtins(func);
            }
            // PEP 695: `()` unless a generic `def` (or user code) stored a
            // tuple.  `staticmethod` / `classmethod` objects do not expose it.
            "__type_params__" if func.kind == UserFunctionKind::Regular => {
                return Ok(func.type_params_value());
            }
            // `function.__get__` (CPython's `func_descr_get` slot wrapper):
            // binds the function to an instance as a `method`.
            "__get__" if func.kind == UserFunctionKind::Regular => {
                return Ok(pyrust_builtins::type_call_wrapper::descr_get_wrapper(
                    target.clone(),
                ));
            }
            "__closure__" => {
                // A tuple of `cell` objects (one per free variable, in
                // `co_freevars` order), or `None` when the function has
                // no free variables (issue #2106).  pyrust resolves free
                // variables through the captured `env` chain rather than
                // CPython-style cells; `build_closure` recovers the cell
                // set from that chain.
                return Ok(self.build_closure(func));
            }
            "__code__" => {
                self.emit_audit_event_with("object.__getattr__", |_| {
                    Ok([target.clone(), Value::string("__code__")])
                })?;
                // A lightweight code object carrying the introspection
                // attributes most consumers read: co_name / co_argcount /
                // co_varnames (CPython parameter order), plus the
                // best-effort co_flags / co_filename / co_firstlineno /
                // co_consts / co_names (issues #1959, #2171).  co_name is
                // the original declared name baked into the (immutable)
                // code object; reassigning `f.__name__` does not change
                // `f.__code__.co_name`, so `build_code_object` uses
                // `func.name` rather than the mutable `user_name`.
                return Ok(self.build_code_object(func));
            }
            "__func__"
                if matches!(
                    func.kind,
                    UserFunctionKind::StaticMethod | UserFunctionKind::ClassMethod
                ) =>
            {
                // `staticmethod.__func__` and `classmethod.__func__` return the
                // exact object that was passed to staticmethod()/classmethod(),
                // preserving identity (`sm.__func__ is f`).
                // `wrapped_func` holds the original Rc from the wrapping call.
                // Fall back to stripping the kind tag when there is no stored
                // `wrapped_func` (compile-time tagging of a Builtin, or any
                // path that predates this field).
                return if let Some(inner) = func.wrapped_func.as_ref() {
                    Ok(Value::user_function(Rc::clone(inner)))
                } else {
                    Ok(Value::with_function_kind(
                        Rc::clone(func),
                        UserFunctionKind::Regular,
                    ))
                };
            }
            // Issue #3816: `__wrapped__` is the same member as `__func__`, and
            // `__isabstractmethod__` forwards to the wrapped callable.
            "__wrapped__"
                if matches!(
                    func.kind,
                    UserFunctionKind::StaticMethod | UserFunctionKind::ClassMethod
                ) =>
            {
                return Ok(descriptor_wrapped_callable(target).unwrap_or_else(Value::none));
            }
            "__isabstractmethod__"
                if matches!(
                    func.kind,
                    UserFunctionKind::StaticMethod | UserFunctionKind::ClassMethod
                ) =>
            {
                let callable = descriptor_wrapped_callable(target).unwrap_or_else(Value::none);
                return callable_is_abstract(self, &callable).map(Value::bool_);
            }
            // The wrapper types' own slot wrappers, bound to this object
            // (`<method-wrapper '__get__' of staticmethod object at ...>`).
            "__get__" | "__init__" | "__repr__"
                if matches!(
                    func.kind,
                    UserFunctionKind::StaticMethod | UserFunctionKind::ClassMethod
                ) =>
            {
                let kind = if func.kind == UserFunctionKind::StaticMethod {
                    crate::interpreter::BuiltinTypeClass::StaticMethod
                } else {
                    crate::interpreter::BuiltinTypeClass::ClassMethod
                };
                return Ok(bind_descriptor_type_slot(target, kind, name));
            }
            "__call__" if func.kind == UserFunctionKind::StaticMethod => {
                return Ok(bind_descriptor_type_slot(
                    target,
                    crate::interpreter::BuiltinTypeClass::StaticMethod,
                    name,
                ));
            }
            "__call__" if !matches!(func.kind, UserFunctionKind::ClassMethod) => {
                // Issue #2550: a plain function, lambda, or staticmethod is
                // callable, so CPython exposes `f.__call__ ==
                // <method-wrapper '__call__' of function object at 0x...>`
                // (and `hasattr(f, '__call__') is True`).  Surface a wrapper
                // bound to the function; calling it re-dispatches onto `f`
                // (handled by `as_type_call_wrapper` in
                // `call_function_expanded`).  `classmethod` is excluded —
                // CPython's classmethod object is not itself callable.
                return Ok(pyrust_builtins::type_call_wrapper::call_wrapper(
                    target.clone(),
                    "function",
                ));
            }
            _ => {}
        }
        // Fall through to arbitrary dynamic attrs.
        // Short-circuit without initialising if no attrs have been stored yet.
        if let Some(rc) = func.attrs.borrow().as_ref().map(Rc::clone)
            && let Some(v) = rc
                .borrow()
                .as_dict()
                .and_then(|d| d.get(&StrKey(name)).cloned())
        {
            return Ok(v);
        }
        let type_name = match func.kind {
            UserFunctionKind::StaticMethod => pyrust_builtins::classmethod::STATIC_TYPE_NAME,
            UserFunctionKind::ClassMethod => pyrust_builtins::classmethod::CLASS_TYPE_NAME,
            _ => "function",
        };
        Err(PyError::attribute_error(
            format!("'{type_name}' object has no attribute '{name}'"),
            Some(name.to_string()),
            Some(target.clone()),
        ))
    }

    /// `method_getattro` for a method bound to an arbitrary receiver: the
    /// `method` type's own members, then the bound callable's attributes.
    pub(super) fn get_bound_method_any_attribute(
        &mut self,
        target: &Value,
        func: Value,
        receiver: Value,
        name: &str,
    ) -> Result<Value> {
        match name {
            "__func__" => return Ok(func),
            "__self__" => return Ok(receiver),
            "__call__" => {
                return Ok(pyrust_builtins::type_call_wrapper::call_wrapper(
                    target.clone(),
                    "method",
                ));
            }
            // `method.__doc__` is a getset reading `__func__.__doc__`.
            "__doc__" => return self.get_attr(&func, "__doc__"),
            _ => {
                if let Some(bound) =
                    super::builtin_methods::bind_method_object_protocol(target, name)
                {
                    return Ok(bound);
                }
            }
        }
        let forwarded_dunder = matches!(
            name,
            "__get__"
                | "__name__"
                | "__qualname__"
                | "__module__"
                | "__defaults__"
                | "__kwdefaults__"
                | "__code__"
                | "__globals__"
                | "__builtins__"
                | "__closure__"
                | "__annotations__"
                | "__type_params__"
                | "__dict__"
                | "__wrapped__"
                | "__text_signature__"
        );
        if name.starts_with("__") && name.ends_with("__") && !forwarded_dunder {
            return self.get_builtin_object_attribute(target, name);
        }
        self.get_attr(&func, name)
    }

    /// Filter a candidate `__builtins__` value at function-creation time.
    /// Returns `None` when it is the canonical per-thread `builtins` module so
    /// ordinary functions pay zero `FnNameOverrides` allocation and never
    /// materialize `builtins.__dict__` eagerly (#3561, #3959).
    #[inline]
    pub(crate) fn capture_custom_builtins_val(val: Value) -> Option<Value> {
        if let ValueKind::PyModule(module) = val.kind()
            && crate::interpreter::is_cached_builtins_module(module)
        {
            return None;
        }
        Some(val)
    }

    /// Snapshot `globals["__builtins__"]` from `env`'s defining root at
    /// function-creation time, matching CPython's `_PyEval_BuiltinsFromGlobals`.
    /// Returns `None` when the root uses the canonical `builtins` module.
    ///
    /// Fast path (#4014): probes the root namespace's memoized capture state
    /// directly through `env.root_namespace` (skipping the parent walk,
    /// `live_mirrors()` allocation, `"__builtins__"` lookup, and TLS check)
    /// whenever `"__builtins__"` has not changed since the last capture.
    #[inline]
    pub(crate) fn capture_function_builtins_for_env(
        &self,
        env: &pyrust_core::EnvRef,
    ) -> Option<Value> {
        let cached = env.borrow().cached_builtins_capture();
        match cached {
            pyrust_core::BuiltinsCaptureCache::Canonical => None,
            pyrust_core::BuiltinsCaptureCache::Custom(val) => Some(val),
            pyrust_core::BuiltinsCaptureCache::Miss => {
                self.capture_function_builtins_for_env_slow(env)
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn capture_function_builtins_for_env_slow(&self, env: &pyrust_core::EnvRef) -> Option<Value> {
        let root = crate::interpreter::module_env(env);
        let root_ref = root.borrow();
        let candidate = if root_ref.namespace_mapping_authoritative() {
            let globals = root_ref.namespace_globals();
            globals
                .as_dict()
                .and_then(|d| d.get(&StrKey("__builtins__")).cloned())
        } else {
            root_ref
                .namespace_fastlocal_value("__builtins__")
                .or_else(|| root_ref.namespace_values().get("__builtins__").cloned())
        };
        let captured = candidate.and_then(Self::capture_custom_builtins_val);
        root_ref.cache_builtins_capture(captured.clone());
        captured
    }

    /// Snapshot `globals["__name__"]` from `env`'s defining root, matching
    /// CPython 3.12.3's `PyFunction_New` (`f.__module__`) and
    /// `type_new_set_module` (#4039). Only the globals mapping is consulted:
    /// a class-body or `exec` locals binding never applies. Returns
    /// `Value::unset()` when the key is absent; the value is otherwise
    /// returned verbatim (CPython accepts any object, including `None`).
    ///
    /// Fast path: probes the root namespace's memoized capture, which shares
    /// the `__builtins__` capture's invalidation surface (#4014), so creating
    /// a function costs no globals lookup while `__name__` is unchanged.
    #[inline]
    pub(crate) fn capture_globals_module_name_for_env(&self, env: &pyrust_core::EnvRef) -> Value {
        match env.borrow().cached_module_name_capture() {
            Some(captured) => captured,
            None => self.capture_globals_module_name_for_env_slow(env),
        }
    }

    #[cold]
    #[inline(never)]
    fn capture_globals_module_name_for_env_slow(&self, env: &pyrust_core::EnvRef) -> Value {
        let root = crate::interpreter::module_env(env);
        let root_ref = root.borrow();
        let candidate = if root_ref.namespace_mapping_authoritative() {
            root_ref
                .namespace_globals()
                .dict_with(|d| d.get(&StrKey("__name__")).cloned())
                .flatten()
        } else {
            root_ref
                .namespace_fastlocal_value("__name__")
                .or_else(|| root_ref.namespace_values().get("__name__").cloned())
        };
        let captured = candidate.unwrap_or_else(Value::unset);
        root_ref.cache_module_name_capture(captured.clone());
        captured
    }

    /// Resolve `f.__builtins__` with CPython 3.12.3 semantics (#3959):
    /// returns the captured builtins object; if it is a `types.ModuleType`
    /// (including subclasses), unwraps its `__dict__`; otherwise returns the
    /// captured value verbatim (including custom dicts and arbitrary objects).
    pub(super) fn resolve_function_builtins(&mut self, func: &UserFunction) -> Result<Value> {
        if let Some(builtins_val) = func.builtins_override() {
            let is_module = matches!(builtins_val.kind(), ValueKind::PyModule(_))
                || matches!(
                    builtins_val.kind(),
                    ValueKind::PyInstance(inst)
                        if class_is_subclass_of(
                            &inst.borrow().class,
                            &crate::interpreter::module_type_singleton(),
                        )
                );
            if is_module {
                return self.get_attr(&builtins_val, "__dict__");
            }
            return Ok(builtins_val);
        }
        let builtins_mod = self.load_module("builtins")?;
        self.get_attr(&builtins_mod, "__dict__")
    }

    pub(super) fn try_get_bound_method_attribute(
        &mut self,
        target: &Value,
        name: &str,
    ) -> Option<Result<Value>> {
        // `method.__getattribute__` forwards these to `__func__`.
        if matches!(name, "__code__" | "__globals__" | "__closure__") {
            let func = self.try_get_bound_method_attribute(target, "__func__")?;
            return Some(func.and_then(|func| self.get_attr(&func, name)));
        }
        match target.kind() {
            ValueKind::BoundMethod { function, receiver } => {
                if name == "__func__" {
                    return Some(Ok(Value::user_function(Rc::clone(function))));
                }
                if name == "__self__" {
                    return Some(Ok(Value::py_instance(Rc::clone(receiver))));
                }
                if name == "__builtins__" && function.kind == UserFunctionKind::Regular {
                    let function = Rc::clone(function);
                    return Some(self.resolve_function_builtins(&function));
                }
                // `method.__getattribute__` forwards `__get__` to `__func__`.
                if name == "__get__" && function.kind == UserFunctionKind::Regular {
                    return Some(Ok(pyrust_builtins::type_call_wrapper::descr_get_wrapper(
                        Value::user_function(Rc::clone(function)),
                    )));
                }
                if name == "__call__" {
                    return Some(Ok(pyrust_builtins::type_call_wrapper::call_wrapper(
                        target.clone(),
                        "method",
                    )));
                }
                if let Some(bound) =
                    super::builtin_methods::bind_method_object_protocol(target, name)
                {
                    return Some(Ok(bound));
                }
                bound_method_common_attr(function, name)
            }
            ValueKind::ClassBoundMethod { function, class } => {
                if name == "__func__" {
                    let value = if function.kind == UserFunctionKind::ClassMethod {
                        if let Some(inner) = function.wrapped_func.as_ref() {
                            Value::user_function(Rc::clone(inner))
                        } else {
                            Value::with_function_kind(
                                Rc::clone(function),
                                UserFunctionKind::Regular,
                            )
                        }
                    } else {
                        Value::user_function(Rc::clone(function))
                    };
                    return Some(Ok(value));
                }
                if name == "__self__" {
                    return Some(Ok(Value::py_class(Rc::clone(class))));
                }
                if matches!(name, "__get__" | "__type_params__" | "__builtins__") {
                    let inner = if function.kind == UserFunctionKind::ClassMethod {
                        function.wrapped_func.as_ref().map(Rc::clone)
                    } else {
                        Some(Rc::clone(function))
                    };
                    if let Some(inner) = inner
                        && inner.kind == UserFunctionKind::Regular
                    {
                        if name == "__builtins__" {
                            return Some(self.resolve_function_builtins(&inner));
                        }
                        return Some(Ok(if name == "__get__" {
                            pyrust_builtins::type_call_wrapper::descr_get_wrapper(
                                Value::user_function(inner),
                            )
                        } else {
                            inner.type_params_value()
                        }));
                    }
                }
                if name == "__call__" {
                    return Some(Ok(pyrust_builtins::type_call_wrapper::call_wrapper(
                        target.clone(),
                        "method",
                    )));
                }
                if let Some(bound) =
                    super::builtin_methods::bind_method_object_protocol(target, name)
                {
                    return Some(Ok(bound));
                }
                bound_method_common_attr(function, name)
            }
            _ => None,
        }
    }
}
