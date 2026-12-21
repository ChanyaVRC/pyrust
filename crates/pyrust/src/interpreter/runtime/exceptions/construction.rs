// Construction rules for built-in and user-defined exception classes.

impl Interpreter {
    /// Construct an instance of a built-in or user-defined exception class.
    /// Handles the user `__new__`/`__init__` dispatch for exception subclasses
    /// plus the special keyword/positional argument shapes CPython uses for
    /// `NameError`, `ImportError`, `SyntaxError`, the `Unicode*Error` family,
    /// and `BaseExceptionGroup`/`ExceptionGroup`.
    pub(super) fn construct_exception_instance(
        &mut self,
        class: Rc<RefCell<PyClass>>,
        args: &[ExpandedCallArg],
        // The caller's classification of `class` (issue #1967): the
        // special-exception flags reused throughout this function (and
        // threaded into `instantiate_exception`) plus
        // `has_user_new`/`has_user_init`.  The latter let the hot
        // `raise ValueError("x")` path skip the dedicated `__new__`/`__init__`
        // MRO lookups entirely — plain built-in exceptions have neither.
        kinds: ExcClassKinds,
    ) -> Result<Value> {
        // Issue #1420: if the class has a user-defined __new__ (UserFunction in
        // the MRO), call it with `cls` as the first argument before falling
        // through to instantiate_exception.  This mirrors the non-exception
        // __new__ dispatch below (issue #1143).
        let user_new = if kinds.has_user_new {
            crate::interpreter::lookup_class_attr_owner(&class, "__new__").and_then(|owner| {
                let borrowed = owner.borrow();
                let v = borrowed.attrs.get("__new__")?.clone();
                if borrowed.builtin_exception_name.is_none()
                    && matches!(
                        v.kind(),
                        ValueKind::UserFunction(_) | ValueKind::BuiltinFunction(_)
                    )
                    && !crate::interpreter::value_is_canonical_slot(
                        &v,
                        crate::interpreter::CanonicalSlot::ObjectNew,
                    )
                {
                    Some(v)
                } else {
                    None
                }
            })
        } else {
            None
        };
        if let Some(new_val) = user_new {
            let new_result = self.call_user_new_expanded(&class, new_val, args)?;
            // After __new__, call __init__ only if the result is an instance
            // of cls (CPython parity).
            if let ValueKind::PyInstance(inst_rc) = new_result.kind() {
                let inst_class = inst_rc.borrow().class.clone();
                if class_is_subclass_of(&inst_class, &class) {
                    let init = lookup_class_attr(&inst_class, "__init__");
                    if let Some(init_val) = init
                        && matches!(
                            init_val.kind(),
                            ValueKind::UserFunction(_) | ValueKind::BuiltinFunction(_)
                        )
                    {
                        let result = invoke_class_method(
                            self,
                            init_val,
                            Value::py_instance(Rc::clone(inst_rc)),
                            args,
                        )?;
                        if !result.is_none() {
                            return Err(pyrust_core::type_err!(&format!(
                                "__init__() should return None, not '{}'",
                                pyrust_core::builtin_type_name(&result),
                            )));
                        }
                    }
                }
            }
            return Ok(new_result);
        }

        // Issue #1112: if the class has a user-defined __init__ (UserFunction in
        // the MRO), create the instance via instantiate_exception first (which sets
        // .args and any special attrs like StopIteration.value from the constructor
        // args), then call the user's __init__ so it can override .args via
        // super().__init__(...) and set its own instance attributes.
        let user_init = if kinds.has_user_init {
            crate::interpreter::lookup_class_attr_owner(&class, "__init__").and_then(|owner| {
                let borrowed = owner.borrow();
                let v = borrowed.attrs.get("__init__")?.clone();
                if borrowed.builtin_exception_name.is_none()
                    && matches!(
                        v.kind(),
                        ValueKind::UserFunction(_) | ValueKind::BuiltinFunction(_)
                    )
                    && !crate::interpreter::value_is_canonical_slot(
                        &v,
                        crate::interpreter::CanonicalSlot::ObjectInit,
                    )
                {
                    Some(v)
                } else {
                    None
                }
            })
        } else {
            None
        };
        if let Some(init_val) = user_init {
            let values: Vec<Value> = args
                .iter()
                .filter(|a| a.name.is_none())
                .map(|a| a.value.clone())
                .collect();
            // CPython `OSError_new` leaves argument parsing to `OSError.__init__`
            // when a subclass overrides `__init__` but not `__new__` (N6): the
            // allocation is empty and only `super().__init__(...)` fills it.
            let instance = if kinds.os_error && oserror_uses_init(&kinds) {
                instantiate_unparsed_os_error(Rc::clone(&class))
            } else {
                instantiate_exception(Rc::clone(&class), values)
            };
            let result = invoke_class_method(self, init_val, instance.clone(), args)?;
            if !result.is_none() {
                return Err(pyrust_core::type_err!(&format!(
                    "__init__() should return None, not '{}'",
                    pyrust_core::builtin_type_name(&result),
                )));
            }
            return Ok(instance);
        }

        // A class with neither a user `__new__`/`__init__` nor a built-in
        // family of its own (`ValueError`, `KeyError`, `TypeError`, a plain
        // subclass of them, ...) needs none of the argument handling below:
        // keywords are rejected and the positional arguments become `args`,
        // packed straight from the call without an intermediate vector
        // (issue #3426).
        if kinds.has_base_layout_only() {
            if args.iter().any(|arg| arg.name.is_some()) {
                let class_name = class.borrow().name.clone();
                reject_keyword_args_expanded(&class_name, args)?;
            }
            return Ok(instantiate_base_layout_exception_expanded(class, args).0);
        }

        // CPython 3.12: NameError.__init__ accepts exactly one keyword argument
        // (`name=`); ImportError.__init__ accepts two (`name=` and `path=`).
        // Extract any recognised keyword arguments before building the positional
        // values list; reject unrecognised keywords with the class-specific
        // error message CPython uses.
        //
        // IMPORTANT: CPython's error messages always use the *base* class name
        // ("NameError()" / "ImportError()"), even when the actual class is a
        // subclass like UnboundLocalError or ModuleNotFoundError.
        // `AttributeError` (3.10+) likewise takes `name=` and `obj=`.
        let keyword_schema = exception_keyword_schema(&kinds);
        let mut keyword_values: Vec<Option<Value>> = Vec::new();
        let mut values = Vec::with_capacity(args.len());
        if let Some((owner, allowed)) = keyword_schema {
            keyword_values = parse_exception_keywords(owner, allowed, args)?;
            values.extend(
                args.iter()
                    .filter(|arg| arg.name.is_none())
                    .map(|arg| arg.value.clone()),
            );
        } else {
            // The class name is needed only for the diagnostic, so the
            // all-positional call does not copy it.
            if args.iter().any(|arg| arg.name.is_some()) {
                let class_name = class.borrow().name.clone();
                reject_keyword_args_expanded(&class_name, args)?;
            }
            for arg in args {
                values.push(arg.value.clone());
            }
        }
        // CPython 3.12 SyntaxError.__init__ validates args[1] if present:
        // it must be an iterable that yields exactly 4 or 6 elements.
        // Non-iterables raise TypeError; the wrong number raises TypeError.
        if kinds.syntax_error && values.len() >= 2 {
            let second = &values[1];
            let items_opt: Option<Vec<Value>> = second
                .as_tuple()
                .map(|s| s.to_vec())
                .or_else(|| second.as_list().map(|s| s.to_vec()));
            match items_opt {
                None => {
                    // args[1] is not a sequence — CPython raises TypeError
                    return Err(pyrust_core::type_err!(&format!(
                        "'{}' object is not iterable",
                        pyrust_core::builtin_type_name(second)
                    )));
                }
                Some(ref items) if items.len() < 4 => {
                    return Err(pyrust_core::type_err!(&format!(
                        "function takes at least 4 arguments ({} given)",
                        items.len()
                    )));
                }
                Some(ref items) if items.len() == 5 => {
                    return Err(pyrust_core::type_err!(
                        "end_offset must be provided when end_lineno is provided"
                    ));
                }
                Some(ref items) if items.len() > 6 => {
                    return Err(pyrust_core::type_err!(&format!(
                        "function takes at most 6 arguments ({} given)",
                        items.len()
                    )));
                }
                _ => {}
            }
        }
        // CPython 3.12: UnicodeDecodeError and UnicodeEncodeError require
        // exactly 5 positional arguments; UnicodeTranslateError requires 4.
        // Also validate argument types (encoding must be str, object must be
        // bytes for Decode / str for Encode, start/end must be int-like,
        // reason must be str).
        if kinds.unicode_decode_error {
            self.validate_unicode_decode_args(&mut values)?;
        } else if kinds.unicode_encode_error {
            self.validate_unicode_encode_args(&mut values)?;
        } else if kinds.unicode_translate_error {
            self.validate_unicode_translate_args(&mut values)?;
        }
        // PEP 654 (Python 3.11+): BaseExceptionGroup and ExceptionGroup validation.
        if kinds.base_exception_group {
            return self.construct_base_exception_group(class, values);
        }
        // Reuse the `kinds` classification computed above instead of running a
        // second MRO walk inside `instantiate_exception` (perf: one classify per
        // raise instead of two).
        // The generic OSError allocator owns errno-specific class remapping.
        // Once it has selected the final exact class, apply BlockingIOError's
        // Interpreter-aware third-argument policy. Keeping this after allocation
        // lets `OSError(EAGAIN, ..., count)` share the same path while excluding
        // user subclasses of BlockingIOError.
        let may_select_exact_blocking_io = values.len() >= 3
            && matches!(
                class.borrow().builtin_exception_name,
                Some("OSError" | "BlockingIOError")
            );
        let constructor_args = may_select_exact_blocking_io.then(|| values.clone());
        let instance = try_instantiate_exception_with_kinds(class, values, &kinds)?;
        if let Some(constructor_args) = constructor_args {
            finalize_blocking_io_constructor(self, &instance, &constructor_args)?;
        }
        // Apply keyword arguments extracted above for NameError, ImportError
        // and AttributeError.  `instantiate_exception` already initialised the
        // fields to `None`; override them with the caller-supplied values when
        // provided.  CPython 3.12: keyword values are NOT included in `.args`.
        if let Some((_, allowed)) = keyword_schema
            && let ValueKind::PyInstance(inst_rc) = instance.kind()
        {
            let mut inst = inst_rc.borrow_mut();
            for (field, value) in allowed.iter().zip(keyword_values) {
                if let Some(value) = value {
                    inst.attrs.insert_slot(field, value);
                }
            }
        }
        Ok(instance)
    }

    /// PEP 654 shared `BaseExceptionGroup` / `ExceptionGroup` validation and
    /// allocation, backing `construct_exception_instance`,
    /// `BaseExceptionGroup.__new__`, and `BaseExceptionGroup.derive`.
    pub(super) fn construct_base_exception_group(
        &self,
        class: Rc<RefCell<PyClass>>,
        values: Vec<Value>,
    ) -> Result<Value> {
        // Validate arg count.
        if values.len() != 2 {
            return Err(pyrust_core::type_err!(&format!(
                "BaseExceptionGroup.__new__() takes exactly 2 arguments ({} given)",
                values.len()
            )));
        }
        // Validate message is a str.
        if !matches!(values[0].kind(), ValueKind::Str(_)) {
            return Err(pyrust_core::type_err!(&format!(
                "BaseExceptionGroup.__new__() argument 1 must be str, not {}",
                pyrust_core::builtin_type_name(&values[0])
            )));
        }
        // Validate exceptions is a non-empty sequence.
        let exc_items: Option<Vec<Value>> = values[1]
            .as_tuple()
            .map(|s| s.to_vec())
            .or_else(|| values[1].as_list().map(|s| s.to_vec()));
        let exc_items = if let Some(items) = exc_items {
            items
        } else {
            if let ValueKind::Str(s) = values[1].kind() {
                if s.is_empty() {
                    return Err(pyrust_core::value_err!(
                        "second argument (exceptions) must be a non-empty sequence"
                    ));
                }
                return Err(pyrust_core::value_err!(
                    "Item 0 of second argument (exceptions) is not an exception"
                ));
            }
            return Err(pyrust_core::type_err!(
                "second argument (exceptions) must be a sequence"
            ));
        };
        if exc_items.is_empty() {
            return Err(pyrust_core::value_err!(
                "second argument (exceptions) must be a non-empty sequence"
            ));
        }
        // Validate each exception is a BaseException instance.
        for (i, exc_val) in exc_items.iter().enumerate() {
            let ok = if let ValueKind::PyInstance(inst_rc) = exc_val.kind() {
                pyrust_core::class_chain_contains_builtin_exception(
                    &inst_rc.borrow().class,
                    "BaseException",
                )
            } else {
                false
            };
            if !ok {
                return Err(pyrust_core::value_err!(&format!(
                    "Item {} of second argument (exceptions) is not an exception",
                    i
                )));
            }
        }
        // If ExceptionGroup, all exceptions must be Exception (not just BaseException).
        let is_eg = pyrust_core::class_chain_contains_builtin_exception(&class, "ExceptionGroup");
        if is_eg {
            for exc_val in &exc_items {
                if let ValueKind::PyInstance(inst_rc) = exc_val.kind()
                    && !pyrust_core::class_chain_contains_builtin_exception(
                        &inst_rc.borrow().class,
                        "Exception",
                    )
                {
                    let message = {
                        let borrowed = class.borrow();
                        if borrowed.builtin_exception_name == Some("ExceptionGroup") {
                            "Cannot nest BaseExceptions in an ExceptionGroup".to_string()
                        } else {
                            format!("Cannot nest BaseExceptions in '{}'", borrowed.name)
                        }
                    };
                    return Err(pyrust_core::type_err!("{message}"));
                }
            }
        }
        // CPython: if calling exact BaseExceptionGroup and all exceptions are
        // Exception subclasses, the returned type is promoted to ExceptionGroup.
        let is_beg = class.borrow().builtin_exception_name == Some("BaseExceptionGroup");
        let actual_class = if is_beg {
            let all_exceptions = exc_items.iter().all(|exc_val| {
                if let ValueKind::PyInstance(inst_rc) = exc_val.kind() {
                    pyrust_core::class_chain_contains_builtin_exception(
                        &inst_rc.borrow().class,
                        "Exception",
                    )
                } else {
                    false
                }
            });
            if all_exceptions {
                lookup_exc_class("ExceptionGroup").unwrap_or(class)
            } else {
                class
            }
        } else {
            class
        };
        Ok(instantiate_exception(actual_class, values))
    }

    /// `BaseExceptionGroup.__new__(cls, message, exceptions)` — CPython 3.12
    /// `BaseExceptionGroup_new`, enabling `super().__new__(cls, msg, excs)` in
    /// custom `BaseExceptionGroup` / `ExceptionGroup` subclasses.
    pub(crate) fn base_exception_group_new_builtin(
        &mut self,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        let class = match args.first().map(|arg| arg.value.kind()) {
            Some(ValueKind::PyClass(class)) => Rc::clone(class),
            Some(_) => {
                return Err(pyrust_core::type_err!(
                    "BaseExceptionGroup.__new__(X): X is not a type object ({})",
                    pyrust_core::builtin_type_name(&args[0].value)
                ));
            }
            None => {
                return Err(pyrust_core::type_err!(
                    "BaseExceptionGroup.__new__(): not enough arguments"
                ));
            }
        };
        let is_beg_subtype = lookup_exc_class("BaseExceptionGroup")
            .is_some_and(|beg| class_is_subclass_of(&class, &beg));
        if !is_beg_subtype {
            let class_name = class.borrow().name.clone();
            return Err(pyrust_core::type_err!(
                "BaseExceptionGroup.__new__({class_name}): {class_name} is not a subtype of BaseExceptionGroup"
            ));
        }
        let values: Vec<Value> = args[1..]
            .iter()
            .filter(|arg| arg.name.is_none())
            .map(|arg| arg.value.clone())
            .collect();
        self.construct_base_exception_group(class, values)
    }

    /// `OSError.__new__(cls, *args, **kwargs)` — CPython 3.12 `OSError_new`.
    ///
    /// Parses the constructor arguments (and remaps `cls is OSError` to its
    /// errno-specific subclass) unless `cls` overrides `__init__` without
    /// overriding `__new__`; then it allocates an empty instance and leaves
    /// all parsing to `OSError.__init__` (`oserror_use_init`).
    pub(crate) fn os_error_new_builtin(&mut self, args: &[ExpandedCallArg]) -> Result<Value> {
        let class = match args.first().map(|arg| arg.value.kind()) {
            Some(ValueKind::PyClass(class)) => Rc::clone(class),
            Some(_) => {
                return Err(pyrust_core::type_err!(
                    "OSError.__new__(X): X is not a type object ({})",
                    pyrust_core::builtin_type_name(&args[0].value)
                ));
            }
            None => {
                return Err(pyrust_core::type_err!(
                    "OSError.__new__(): not enough arguments"
                ));
            }
        };
        let is_os_error_subtype = lookup_exc_class("OSError")
            .is_some_and(|os_error| class_is_subclass_of(&class, &os_error));
        if !is_os_error_subtype {
            let class_name = class.borrow().name.clone();
            return Err(pyrust_core::type_err!(
                "OSError.__new__({class_name}): {class_name} is not a subtype of OSError"
            ));
        }
        let kinds = classify_exception_class(&class);
        if oserror_uses_init(&kinds) {
            return Ok(instantiate_unparsed_os_error(class));
        }
        let rest = &args[1..];
        if rest.iter().any(|arg| arg.name.is_some()) {
            let class_name = class.borrow().name.clone();
            reject_keyword_args_expanded(&class_name, rest)?;
        }
        let values: Vec<Value> = rest.iter().map(|arg| arg.value.clone()).collect();
        let instance = try_instantiate_exception_with_kinds(class, values.clone(), &kinds)?;
        finalize_blocking_io_constructor(self, &instance, &values)?;
        Ok(instance)
    }

    /// `OSError.__init__(self, *args, **kwargs)` — CPython 3.12 `OSError_init`.
    ///
    /// A no-op unless `type(self)` parses in `__init__` (see
    /// [`Self::os_error_new_builtin`]); then it fills `errno`, `strerror`,
    /// `filename`, `filename2` and `args` from the positional arguments.
    pub(crate) fn os_error_init_builtin(&mut self, args: &[ExpandedCallArg]) -> Result<Value> {
        let Some(ValueKind::PyInstance(instance)) = args.first().map(|arg| arg.value.kind()) else {
            return Ok(Value::none());
        };
        let class = Rc::clone(&instance.borrow().class);
        if !oserror_uses_init(&classify_exception_class(&class)) {
            return Ok(Value::none());
        }
        let rest = &args[1..];
        if rest.iter().any(|arg| arg.name.is_some()) {
            let class_name = class.borrow().name.clone();
            reject_keyword_args_expanded(&class_name, rest)?;
        }
        let values: Vec<Value> = rest.iter().map(|arg| arg.value.clone()).collect();
        oserror_parse_constructor_args(&values)?.store(&mut instance.borrow_mut().attrs);
        Ok(Value::none())
    }

    /// `__init__` of the built-in families with keyword-only fields
    /// (`AttributeError`, `NameError`, `ImportError`): set `args` like
    /// `BaseException.__init__`, then reset the family's fields from the
    /// keywords, mirroring `PyArg_ParseTupleAndKeywords(empty, kwds, "|$OO:T")`.
    pub(crate) fn keyword_exception_init_builtin(
        &mut self,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        let Some(ValueKind::PyInstance(instance)) = args.first().map(|arg| arg.value.kind()) else {
            return Ok(Value::none());
        };
        let rest = &args[1..];
        let values: Vec<Value> = rest
            .iter()
            .filter(|arg| arg.name.is_none())
            .map(|arg| arg.value.clone())
            .collect();
        let class = Rc::clone(&instance.borrow().class);
        let kinds = classify_exception_class(&class);
        let msg = match values.as_slice() {
            [only] => only.clone(),
            _ => Value::none(),
        };
        instance
            .borrow_mut()
            .attrs
            .insert_slot("args", Value::tuple(values));
        let Some((owner, allowed)) = exception_keyword_schema(&kinds) else {
            return Ok(Value::none());
        };
        let keywords = parse_exception_keywords(owner, allowed, rest)?;
        let mut instance = instance.borrow_mut();
        for (field, value) in allowed.iter().zip(keywords) {
            instance
                .attrs
                .insert_slot(field, value.unwrap_or_else(Value::none));
        }
        if kinds.import_error {
            instance.attrs.insert_slot("msg", msg);
        }
        Ok(Value::none())
    }
}
