use pyrust_derive::pyrust_module;

/// Validate the positional arguments of `type.__setattr__` / `type.__delattr__`
/// (`arity` counts the class receiver) with CPython's slot-wrapper wording.
fn type_attr_dunder_args(
    args: &[ExpandedCallArg],
    slot: &str,
    arity: usize,
) -> Result<(Rc<RefCell<PyClass>>, String)> {
    if args.iter().any(|arg| arg.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            format!("type.{slot}() takes no keyword arguments"),
        ));
    }
    let Some(receiver) = args.first() else {
        return Err(PyError::named(
            "TypeError",
            format!("descriptor '{slot}' of 'type' object needs an argument"),
        ));
    };
    let class = match receiver.value.kind() {
        ValueKind::PyClass(class) => Rc::clone(class),
        _ => {
            let received = pyrust_core::builtin_type_name(&receiver.value).into_owned();
            return Err(PyError::named(
                "TypeError",
                format!("descriptor '{slot}' requires a 'type' object but received a '{received}'"),
            ));
        }
    };
    if args.len() != arity {
        return Err(PyError::named(
            "TypeError",
            // `PyArg_UnpackTuple(args, "", ...)`: the empty function name
            // leaves CPython's message with a leading space.
            format!(
                " expected {} argument{}, got {}",
                arity - 1,
                if arity == 2 { "" } else { "s" },
                args.len() - 1
            ),
        ));
    }
    let Some(name) = args[1].value.as_str().map(str::to_string) else {
        let received = pyrust_core::builtin_type_name(&args[1].value).into_owned();
        return Err(PyError::named(
            "TypeError",
            format!("attribute name must be string, not '{received}'"),
        ));
    };
    Ok((class, name))
}

pyrust_module! {
    /// Issue #1385: `type.__new__(mcs, name, bases, namespace)` — the metaclass
    /// allocator. Creates a new `PyClass` from the given arguments. Called when
    /// `super().__new__(mcs, name, bases, namespace)` is used inside a custom
    /// metaclass `__new__` method.
    ///
    /// CPython signature: `type.__new__(cls, name, bases, dict, /)`
    #[py_name = "type.__new__"]
    fn type_new_dunder(args) -> Result<Value> {
        // type.__new__ has two call signatures:
        //   type.__new__(mcs, name, bases, namespace, **kwds)  — metaclass alloc
        //   type(obj)                                          — returns type(obj)
        // The one-arg form is handled by the "type" registry entry, not here.
        // The 4 positional args are mcs + name + bases + namespace; any extra
        // keyword args are the PEP 487 class kwargs that get forwarded to
        // `__init_subclass__` (CPython's type.__new__ accepts **kwds).
        let Some(first) = args.iter().find(|a| a.name.is_none()) else {
            return Err(PyError::named(
                "TypeError",
                "type.__new__(): not enough arguments".to_string(),
            ));
        };
        let mcs_rc = match first.value.kind() {
            ValueKind::PyClass(c) => Rc::clone(c),
            _ => {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "type.__new__(X): X is not a type object ({})",
                        pyrust_core::builtin_type_name(&first.value),
                    ),
                ));
            }
        };
        if !crate::interpreter::class_is_subclass_of(&mcs_rc, &type_class_singleton()) {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "type.__new__({0}): {0} is not a subtype of type",
                    mcs_rc.borrow().name,
                ),
            ));
        }
        // `type_new`: the remaining positional `name, bases, ns` plus keyword
        // arguments (PEP 487 class kwargs forwarded to `__init_subclass__`, or
        // to a more derived metaclass `__new__`).  Metaclass calculation,
        // delegation and class finalization all live in the runtime.
        let first_index = args.iter().position(|a| a.name.is_none()).unwrap_or(0);
        let rest: Vec<ExpandedCallArg> = args
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != first_index)
            .map(|(_, a)| a.clone())
            .collect();
        _interp.type_new_dispatch(mcs_rc, &rest)
    }

    /// Issue #1385: `type.__init__(cls, name, bases, namespace)` — the
    /// metaclass initialiser.  In CPython `type.__init__` is effectively a
    /// no-op (the real work happens in `type.__new__`).  Registering it here
    /// lets `super().__init__(name, bases, namespace)` in a custom metaclass
    /// `__init__` resolve and terminate cleanly instead of raising
    /// `AttributeError: super(): parent class has no attribute '__init__'`.
    ///
    /// CPython signature: `type.__init__(cls, name, bases, dict, /)`
    #[py_name = "type.__init__"]
    fn type_init_dunder(_args) -> Result<Value> {
        Ok(Value::none())
    }

    /// Issue #2128: `type.__prepare__(mcs, name, bases, /, **kwds)` — the
    /// default metaclass namespace factory.  CPython exposes this as a
    /// classmethod returning a fresh plain `dict`; a `class` statement (and the
    /// `exec_make_class_meta` path) calls `metaclass.__prepare__(...)` before
    /// running the class body.  Registering it makes `hasattr(type, '__prepare__')`
    /// true and lets `super().__prepare__(...)` resolve in a custom metaclass.
    #[py_name = "type.__prepare__"]
    fn type_prepare_dunder(_args) -> Result<Value> {
        Ok(Value::dict(PyDict::default()))
    }

    /// `type.__setattr__(cls, name, value, /)` — the default class attribute
    /// assignment.  A metaclass `__setattr__` override (`enum.EnumType`)
    /// reaches it through `super().__setattr__(name, value)`; it never
    /// re-dispatches to the override.
    #[py_name = "type.__setattr__"]
    fn type_setattr_dunder(args) -> Result<Value> {
        let (class, name) = type_attr_dunder_args(args, "__setattr__", 3)?;
        _interp.assign_attr_class_raw(&class, &name, args[2].value.clone())?;
        Ok(Value::none())
    }

    /// `type.__delattr__(cls, name, /)` — the default class attribute
    /// deletion, reached by a metaclass `__delattr__` override through
    /// `super().__delattr__(name)`.
    #[py_name = "type.__delattr__"]
    fn type_delattr_dunder(args) -> Result<Value> {
        let (class, name) = type_attr_dunder_args(args, "__delattr__", 2)?;
        _interp.delete_attr_class_raw(&class, &name)?;
        Ok(Value::none())
    }

    /// Issue #1956: `type.__call__(cls, *args, **kwargs)` — the default
    /// instance-construction protocol.  Runs `cls.__new__` + `cls.__init__`.
    /// Reached when `super().__call__(*args)` inside a metaclass `__call__`
    /// override chains (via the metaclass MRO) to the default `type.__call__`
    /// bound to the class being constructed.  This is the same default-construct
    /// path as a plain `Cls()` (both go through `Interpreter::default_construct`).
    ///
    /// CPython signature: `type.__call__(self, /, *args, **kwargs)` where
    /// `self` is the class being instantiated.
    #[py_name = "type.__call__"]
    fn type_call_dunder(args) -> Result<Value> {
        if args.is_empty() {
            return Err(PyError::named(
                "TypeError",
                "type.__call__(): not enough arguments".to_string(),
            ));
        }
        let cls_val = args[0].value.clone();
        let class = match cls_val.kind() {
            ValueKind::PyClass(c) => Rc::clone(c),
            _ => {
                return Err(PyError::named(
                    "TypeError",
                    "type.__call__(): first argument must be a type".to_string(),
                ));
            }
        };
        // Exact primitive classes normally take the dedicated constructor
        // fast path before generic class construction.  An explicit
        // `type.__call__(Builtin, ...)` enters here directly, so share that
        // dispatch without adding a lookup to every ordinary user-class call.
        // This also keeps hidden final types such as dictionary views from
        // falling through to a backing-less PyInstance.
        if let Some(dispatch) = primitive_class_dispatch(&class) {
            return dispatch(_interp, &args[1..]);
        }
        _interp.default_construct(class, &args[1..])
    }
}
