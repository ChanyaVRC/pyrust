use pyrust_derive::pyrust_module;

// Issue #3816: the native methods of the `property`, `staticmethod`,
// `classmethod` and `super` classes.
//
// Exact instances keep their native representations (a `property`
// `BuiltinObject`, a tagged `UserFunction`, a `super` proxy).  A Python
// subclass instance is a `PyInstance` whose builtin backing holds such an
// exact value once `__init__` ran; every method here therefore resolves its
// receiver to that backing before delegating to the existing native
// behaviour.

/// CPython words receiver errors differently for slot wrappers (`__get__`,
/// `__init__`, ...) and `method_descriptor`s (`getter`, `__set_name__`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MethodStyle {
    Slot,
    Method,
}

/// Whether `value` is an instance of `kind`: an exact native value or a
/// Python subclass instance (initialised or not).
fn is_descriptor_type_instance(value: &Value, kind: BuiltinTypeClass) -> bool {
    if exact_descriptor_type(value) == Some(kind) {
        return true;
    }
    match value.kind() {
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            class_is_subclass_of(&class, &kind.singleton())
        }
        _ => false,
    }
}

/// Split and validate the receiver of an unbound descriptor-type method.
fn method_receiver<'a>(
    args: &'a [ExpandedCallArg],
    kind: BuiltinTypeClass,
    method: &str,
    style: MethodStyle,
) -> Result<(Value, &'a [ExpandedCallArg])> {
    let owner = kind.class_name();
    let Some((receiver, rest)) = args
        .split_first()
        .filter(|(receiver, _)| receiver.name.is_none())
    else {
        return Err(match style {
            MethodStyle::Slot => {
                pyrust_core::type_err!(
                    "descriptor '{method}' of '{owner}' object needs an argument"
                )
            }
            MethodStyle::Method => {
                pyrust_core::type_err!("unbound method {owner}.{method}() needs an argument")
            }
        });
    };
    if !is_descriptor_type_instance(&receiver.value, kind) {
        let actual = value_type_name_str(&receiver.value);
        return Err(match style {
            MethodStyle::Slot => pyrust_core::type_err!(
                "descriptor '{method}' requires a '{owner}' object but received a '{actual}'"
            ),
            MethodStyle::Method => pyrust_core::type_err!(
                "descriptor '{method}' for '{owner}' objects doesn't apply to a '{actual}' object"
            ),
        });
    }
    Ok((receiver.value.clone(), rest))
}

/// Positional arguments of a slot wrapper, which accepts no keywords.
fn slot_positionals(args: &[ExpandedCallArg], method: &str) -> Result<Vec<Value>> {
    if args.iter().any(|arg| arg.name.is_some()) {
        return Err(pyrust_core::type_err!(
            "wrapper {method}() takes no keyword arguments"
        ));
    }
    Ok(args.iter().map(|arg| arg.value.clone()).collect())
}

/// `__get__(instance, owner=None, /)` arity, worded like CPython's
/// `PyArg_UnpackTuple(args, "", 1, 2, ...)`.
fn descr_get_args(args: &[ExpandedCallArg]) -> Result<(Value, Value)> {
    let positional = slot_positionals(args, "__get__")?;
    match positional.len() {
        0 => Err(pyrust_core::type_err!(
            " expected at least 1 argument, got 0"
        )),
        1 | 2 => {
            let mut values = positional.into_iter();
            let instance = values.next().unwrap_or_else(Value::none);
            let owner = values.next().unwrap_or_else(Value::none);
            Ok((instance, owner))
        }
        n => Err(pyrust_core::type_err!(
            " expected at most 2 arguments, got {n}"
        )),
    }
}

/// The exact backing of `receiver`, or CPython's uninitialised-object error.
fn initialised_backing(receiver: &Value, kind: BuiltinTypeClass) -> Result<Value> {
    descriptor_type_backing(receiver, kind)
        .ok_or_else(|| PyError::runtime(format!("uninitialized {} object", kind.class_name())))
}

/// Validate `cls` for `kind.__new__(cls, ...)` and report whether it is the
/// exact built-in class.
fn new_target_class(
    args: &[ExpandedCallArg],
    kind: BuiltinTypeClass,
) -> Result<(Rc<RefCell<PyClass>>, bool)> {
    let name = kind.class_name();
    let Some(class_arg) = args.first().filter(|arg| arg.name.is_none()) else {
        return Err(pyrust_core::type_err!(
            "{name}.__new__(): not enough arguments"
        ));
    };
    let ValueKind::PyClass(class) = class_arg.value.kind() else {
        return Err(pyrust_core::type_err!(
            "{name}.__new__(X): X is not a type object ({})",
            value_type_name_str(&class_arg.value)
        ));
    };
    let class = Rc::clone(class);
    let base = kind.singleton();
    if !class_is_subclass_of(&class, &base) {
        let class_name = class.borrow().name.clone();
        return Err(pyrust_core::type_err!(
            "{name}.__new__({class_name}): {class_name} is not a subtype of {name}"
        ));
    }
    let exact = Rc::ptr_eq(&class, &base);
    Ok((class, exact))
}

/// A fresh Python subclass instance, optionally carrying `backing`.
fn subclass_instance(class: Rc<RefCell<PyClass>>, backing: Option<Value>) -> Value {
    let mut attrs = InstanceAttrs::new();
    if let Some(backing) = backing {
        attrs.set_builtin_data(backing);
    }
    Value::py_instance(Rc::new(RefCell::new(crate::value::PyInstance {
        class,
        attrs,
    })))
}

/// Replace the backing a Python subclass instance carries.
fn store_backing(receiver: &Value, backing: Value) {
    if let ValueKind::PyInstance(instance) = receiver.kind() {
        instance.borrow_mut().attrs.set_builtin_data(backing);
    }
}

/// The registry constructor behind an exact descriptor class call.
fn construct_exact(
    interp: &mut Interpreter,
    kind: BuiltinTypeClass,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let dispatch = crate::builtin_registry::lookup(kind.class_name()).ok_or_else(|| {
        PyError::runtime(format!(
            "internal: {} constructor is not registered",
            kind.class_name()
        ))
    })?;
    dispatch(interp, args)
}

/// `property.__init__` body shared by exact and subclass receivers
/// (CPython `property_init_impl`).
fn property_init(
    interp: &mut Interpreter,
    receiver: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    // The registry constructor owns argument parsing and its exact errors.
    let parsed = construct_exact(interp, BuiltinTypeClass::Property, args)?;
    let (fget, fset, fdel, doc) = pyrust_builtins::property::with_property(&parsed, |state| {
        (
            (*state.fget).clone(),
            (*state.fset).clone(),
            (*state.fdel).clone(),
            state.doc.clone(),
        )
    })
    .ok_or_else(|| PyError::runtime("internal: property constructor result".to_string()))?;
    if exact_descriptor_type(receiver) == Some(BuiltinTypeClass::Property) {
        pyrust_builtins::property::reinit_property(receiver, fget, fset, fdel, doc);
        return Ok(());
    }
    // A subclass keeps its docstring in the instance `__dict__`: the class's
    // own `__doc__` entry would otherwise shadow the layout member.
    let backing = match descriptor_type_backing(receiver, BuiltinTypeClass::Property) {
        Some(backing) => backing,
        None => {
            let backing =
                pyrust_builtins::property::property(Value::none(), Value::none(), Value::none());
            store_backing(receiver, backing.clone());
            backing
        }
    };
    pyrust_builtins::property::reinit_property(&backing, fget.clone(), fset, fdel, None);
    let mut getter_doc = false;
    let prop_doc = match doc {
        Some(doc) => doc,
        None if !fget.is_none() => {
            let doc = match interp.get_attr(&fget, "__doc__") {
                Ok(doc) => doc,
                Err(error) if error.class_name_is("AttributeError") => Value::none(),
                Err(error) => return Err(error),
            };
            if !doc.is_none() {
                interp.assign_attr(receiver.clone(), "__doc__", doc.clone())?;
                getter_doc = true;
            }
            doc
        }
        None => Value::none(),
    };
    match interp.assign_attr(receiver.clone(), "__doc__", prop_doc) {
        Err(error) if !getter_doc && error.class_name_is("AttributeError") => Ok(()),
        other => other,
    }
}

/// CPython `property_copy`: the copy made by `getter` / `setter` /
/// `deleter`.  `slot` is 0=fget, 1=fset, 2=fdel.
fn property_copy(
    interp: &mut Interpreter,
    receiver: &Value,
    slot: u8,
    replacement: Value,
) -> Result<Value> {
    let backing = initialised_backing(receiver, BuiltinTypeClass::Property)?;
    let (fget, fset, fdel, doc, name) =
        pyrust_builtins::property::with_property(&backing, |state| {
            (
                (*state.fget).clone(),
                (*state.fset).clone(),
                (*state.fdel).clone(),
                state.doc.clone(),
                state.name.clone(),
            )
        })
        .ok_or_else(|| PyError::runtime("internal: property backing".to_string()))?;
    let pick = |new: &Value, old: Value| if new.is_none() { old } else { new.clone() };
    let (fget, fset, fdel) = match slot {
        0 => (pick(&replacement, fget), fset, fdel),
        1 => (fget, pick(&replacement, fset), fdel),
        _ => (fget, fset, pick(&replacement, fdel)),
    };
    // An explicit doc is carried over; a getter-derived one is recomputed
    // from the (possibly new) getter by the constructor.
    let doc = doc.unwrap_or_else(Value::none);
    if exact_descriptor_type(receiver) == Some(BuiltinTypeClass::Property) {
        let explicit = (!doc.is_none()).then_some(doc);
        let copy = pyrust_builtins::property::property_with_doc(fget, fset, fdel, explicit);
        pyrust_builtins::property::set_property_name_value(&copy, name);
        return Ok(copy);
    }
    let class = value_class(receiver);
    let copy = interp.call_function_expanded(
        class,
        &[
            ExpandedCallArg {
                name: None,
                value: fget,
            },
            ExpandedCallArg {
                name: None,
                value: fset,
            },
            ExpandedCallArg {
                name: None,
                value: fdel,
            },
            ExpandedCallArg {
                name: None,
                value: doc,
            },
        ],
    )?;
    if let Some(copy_backing) = descriptor_type_backing(&copy, BuiltinTypeClass::Property) {
        pyrust_builtins::property::set_property_name_value(&copy_backing, name);
    }
    Ok(copy)
}

/// `property.getter` / `setter` / `deleter` entry: one positional function.
fn property_accessor(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    method: &'static str,
    slot: u8,
) -> Result<Value> {
    let (receiver, rest) = method_receiver(
        args,
        BuiltinTypeClass::Property,
        method,
        MethodStyle::Method,
    )?;
    if rest.iter().any(|arg| arg.name.is_some()) {
        return Err(pyrust_core::type_err!(
            "property.{method}() takes no keyword arguments"
        ));
    }
    if rest.len() != 1 {
        return Err(pyrust_core::type_err!(
            "property.{method}() takes exactly one argument ({} given)",
            rest.len()
        ));
    }
    property_copy(interp, &receiver, slot, rest[0].value.clone())
}

/// `staticmethod` / `classmethod` `__init__`: build the backing and copy the
/// callable's `functools.wraps` attributes into the instance `__dict__`.
fn method_wrapper_init(
    interp: &mut Interpreter,
    receiver: &Value,
    kind: BuiltinTypeClass,
    args: &[ExpandedCallArg],
) -> Result<()> {
    let backing = construct_exact(interp, kind, args)?;
    if exact_descriptor_type(receiver) == Some(kind) {
        // Exact wrappers are immutable native values; re-initialising one in
        // place is not modelled.
        return Ok(());
    }
    let callable = interp.get_attr(&backing, "__func__")?;
    store_backing(receiver, backing);
    for name in [
        "__module__",
        "__name__",
        "__qualname__",
        "__doc__",
        "__annotations__",
    ] {
        match interp.get_attr(&callable, name) {
            Ok(value) => interp.assign_attr(receiver.clone(), name, value)?,
            Err(error) if error.class_name_is("AttributeError") => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// `<staticmethod(...)>` / `<classmethod(...)>`; CPython prints the type
/// name literally even for subclasses.
fn method_wrapper_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: BuiltinTypeClass,
) -> Result<Value> {
    let (receiver, rest) = method_receiver(args, kind, "__repr__", MethodStyle::Slot)?;
    if !rest.is_empty() {
        return Err(pyrust_core::type_err!(
            "expected 0 arguments, got {}",
            rest.len()
        ));
    }
    let inner = match descriptor_type_backing(&receiver, kind) {
        Some(backing) => {
            let callable = interp.get_attr(&backing, "__func__")?;
            render_value_repr(interp, &callable)?
        }
        None => String::from("<NULL>"),
    };
    Ok(Value::string(format!("<{}({inner})>", kind.class_name())))
}

/// CPython `super_repr`.
fn super_repr_text(backing: Option<&Value>) -> String {
    let class_name = |class: &Rc<RefCell<PyClass>>| class.borrow().name.clone();
    match backing.map(Value::kind) {
        Some(ValueKind::SuperProxy { class, instance }) => {
            let obj_class = Rc::clone(&instance.borrow().class);
            format!(
                "<super: <class '{}'>, <{} object>>",
                class_name(class),
                class_name(&obj_class)
            )
        }
        Some(ValueKind::SuperProxyClass { class, obj_class }) => format!(
            "<super: <class '{}'>, <{} object>>",
            class_name(class),
            class_name(obj_class)
        ),
        Some(ValueKind::SuperProxyUnbound { class }) => {
            format!("<super: <class '{}'>, NULL>", class_name(class))
        }
        _ => String::from("<super: <class 'NULL'>, NULL>"),
    }
}

pyrust_module! {
    #[py_name = "property.__new__"]
    fn property_new(args) -> Result<Value> {
        let _ = _interp;
        let (class, exact) = new_target_class(args, BuiltinTypeClass::Property)?;
        let backing =
            pyrust_builtins::property::property(Value::none(), Value::none(), Value::none());
        Ok(if exact { backing } else { subclass_instance(class, Some(backing)) })
    }

    #[py_name = "property.__init__"]
    fn property_init_slot(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::Property, "__init__", MethodStyle::Slot)?;
        property_init(_interp, &receiver, rest)?;
        Ok(Value::none())
    }

    #[py_name = "property.__getattribute__"]
    fn property_getattribute(args) -> Result<Value> {
        let (receiver, rest) = method_receiver(
            args,
            BuiltinTypeClass::Property,
            "__getattribute__",
            MethodStyle::Slot,
        )?;
        let positional = slot_positionals(rest, "__getattribute__")?;
        let [name] = positional.as_slice() else {
            return Err(pyrust_core::type_err!(
                "expected 1 argument, got {}",
                positional.len()
            ));
        };
        let name = name.as_str().ok_or_else(|| {
            pyrust_core::type_err!(
                "attribute name must be string, not '{}'",
                value_type_name_str(name)
            )
        })?;
        match receiver.kind() {
            ValueKind::PyInstance(instance) => {
                _interp.get_attr_instance_raw(Rc::clone(instance), name)
            }
            _ => _interp.get_attr(&receiver, name),
        }
    }

    #[py_name = "property.__get__"]
    fn property_get(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::Property, "__get__", MethodStyle::Slot)?;
        let (instance, owner) = descr_get_args(rest)?;
        if instance.is_none() {
            if owner.is_none() {
                return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
            }
            return Ok(receiver);
        }
        let backing = initialised_backing(&receiver, BuiltinTypeClass::Property)?;
        dispatch_property_method(
            _interp,
            &backing,
            pyrust_builtins::property::PropertyMethodKind::Get,
            &[instance],
        )
    }

    #[py_name = "property.__set__"]
    fn property_set(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::Property, "__set__", MethodStyle::Slot)?;
        let positional = slot_positionals(rest, "__set__")?;
        if positional.len() != 2 {
            return Err(pyrust_core::type_err!(
                " expected 2 arguments, got {}",
                positional.len()
            ));
        }
        let backing = initialised_backing(&receiver, BuiltinTypeClass::Property)?;
        dispatch_property_method(
            _interp,
            &backing,
            pyrust_builtins::property::PropertyMethodKind::Set,
            &positional,
        )?;
        Ok(Value::none())
    }

    #[py_name = "property.__delete__"]
    fn property_delete(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::Property, "__delete__", MethodStyle::Slot)?;
        let positional = slot_positionals(rest, "__delete__")?;
        if positional.len() != 1 {
            return Err(pyrust_core::type_err!(
                "expected 1 argument, got {}",
                positional.len()
            ));
        }
        let backing = initialised_backing(&receiver, BuiltinTypeClass::Property)?;
        dispatch_property_method(
            _interp,
            &backing,
            pyrust_builtins::property::PropertyMethodKind::Delete,
            &positional,
        )?;
        Ok(Value::none())
    }

    #[py_name = "property.getter"]
    fn property_getter(args) -> Result<Value> {
        property_accessor(_interp, args, "getter", 0)
    }

    #[py_name = "property.setter"]
    fn property_setter(args) -> Result<Value> {
        property_accessor(_interp, args, "setter", 1)
    }

    #[py_name = "property.deleter"]
    fn property_deleter(args) -> Result<Value> {
        property_accessor(_interp, args, "deleter", 2)
    }

    #[py_name = "property.__set_name__"]
    fn property_set_name(args) -> Result<Value> {
        let _ = _interp;
        let (receiver, rest) = method_receiver(
            args,
            BuiltinTypeClass::Property,
            "__set_name__",
            MethodStyle::Method,
        )?;
        if rest.iter().any(|arg| arg.name.is_some()) {
            return Err(pyrust_core::type_err!(
                "property.__set_name__() takes no keyword arguments"
            ));
        }
        if rest.len() != 2 {
            return Err(pyrust_core::type_err!(
                "__set_name__() takes 2 positional arguments but {} were given",
                rest.len()
            ));
        }
        let backing = initialised_backing(&receiver, BuiltinTypeClass::Property)?;
        pyrust_builtins::property::set_property_name_value(&backing, Some(rest[1].value.clone()));
        Ok(Value::none())
    }

    #[py_name = "staticmethod.__new__"]
    fn staticmethod_new(args) -> Result<Value> {
        // CPython's generic `tp_new`: an uninitialised object (even for the
        // exact type) that `__init__` fills in; the exact type's own call
        // path never comes through here.
        let _ = _interp;
        let (class, _exact) = new_target_class(args, BuiltinTypeClass::StaticMethod)?;
        Ok(subclass_instance(class, None))
    }

    #[py_name = "staticmethod.__init__"]
    fn staticmethod_init(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::StaticMethod, "__init__", MethodStyle::Slot)?;
        method_wrapper_init(_interp, &receiver, BuiltinTypeClass::StaticMethod, rest)?;
        Ok(Value::none())
    }

    #[py_name = "staticmethod.__repr__"]
    fn staticmethod_repr(args) -> Result<Value> {
        method_wrapper_repr(_interp, args, BuiltinTypeClass::StaticMethod)
    }

    #[py_name = "staticmethod.__call__"]
    fn staticmethod_call(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::StaticMethod, "__call__", MethodStyle::Slot)?;
        let backing = initialised_backing(&receiver, BuiltinTypeClass::StaticMethod)?;
        let callable = _interp.get_attr(&backing, "__func__")?;
        _interp.call_function_expanded(callable, rest)
    }

    #[py_name = "staticmethod.__get__"]
    fn staticmethod_get(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::StaticMethod, "__get__", MethodStyle::Slot)?;
        let (instance, owner) = descr_get_args(rest)?;
        if instance.is_none() && owner.is_none() {
            return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
        }
        let backing = initialised_backing(&receiver, BuiltinTypeClass::StaticMethod)?;
        _interp.get_attr(&backing, "__func__")
    }

    #[py_name = "classmethod.__new__"]
    fn classmethod_new(args) -> Result<Value> {
        // CPython's generic `tp_new`: an uninitialised object (even for the
        // exact type) that `__init__` fills in; the exact type's own call
        // path never comes through here.
        let _ = _interp;
        let (class, _exact) = new_target_class(args, BuiltinTypeClass::ClassMethod)?;
        Ok(subclass_instance(class, None))
    }

    #[py_name = "classmethod.__init__"]
    fn classmethod_init(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::ClassMethod, "__init__", MethodStyle::Slot)?;
        method_wrapper_init(_interp, &receiver, BuiltinTypeClass::ClassMethod, rest)?;
        Ok(Value::none())
    }

    #[py_name = "classmethod.__repr__"]
    fn classmethod_repr(args) -> Result<Value> {
        method_wrapper_repr(_interp, args, BuiltinTypeClass::ClassMethod)
    }

    #[py_name = "classmethod.__get__"]
    fn classmethod_get(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::ClassMethod, "__get__", MethodStyle::Slot)?;
        let (instance, owner) = descr_get_args(rest)?;
        if instance.is_none() && owner.is_none() {
            return Err(pyrust_core::type_err!("__get__(None, None) is invalid"));
        }
        let owner = if owner.is_none() { value_class(&instance) } else { owner };
        let backing = initialised_backing(&receiver, BuiltinTypeClass::ClassMethod)?;
        let class = match owner.kind() {
            ValueKind::PyClass(class) => Some(Rc::clone(class)),
            _ => None,
        };
        if let Some(class) = class {
            if let ValueKind::UserFunction(function) = backing.kind() {
                return Ok(Value::class_bound_method(Rc::clone(function), class));
            }
            if let Some(spec) = pyrust_builtins::classmethod::as_class_method_any(&backing) {
                return pyrust_builtins::classmethod::bind_wrapped_class_method(spec, class);
            }
        }
        // A non-class owner binds the callable to that object, like
        // `MethodType(callable, owner)`.
        let callable = _interp.get_attr(&backing, "__func__")?;
        Ok(pyrust_builtins::classmethod::bound_method_any(callable, owner))
    }

    #[py_name = "super.__new__"]
    fn super_new(args) -> Result<Value> {
        // CPython's generic `tp_new`: an uninitialised object (even for the
        // exact type) that `__init__` fills in; the exact type's own call
        // path never comes through here.
        let _ = _interp;
        let (class, _exact) = new_target_class(args, BuiltinTypeClass::Super)?;
        Ok(subclass_instance(class, None))
    }

    #[py_name = "super.__init__"]
    fn super_init(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::Super, "__init__", MethodStyle::Slot)?;
        let backing = construct_exact(_interp, BuiltinTypeClass::Super, rest)?;
        if exact_descriptor_type(&receiver) != Some(BuiltinTypeClass::Super) {
            store_backing(&receiver, backing);
        }
        Ok(Value::none())
    }

    #[py_name = "super.__repr__"]
    fn super_repr(args) -> Result<Value> {
        let _ = _interp;
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::Super, "__repr__", MethodStyle::Slot)?;
        if !rest.is_empty() {
            return Err(pyrust_core::type_err!(
                "expected 0 arguments, got {}",
                rest.len()
            ));
        }
        let backing = descriptor_type_backing(&receiver, BuiltinTypeClass::Super);
        Ok(Value::string(super_repr_text(backing.as_ref())))
    }

    #[py_name = "super.__getattribute__"]
    fn super_getattribute(args) -> Result<Value> {
        let (receiver, rest) = method_receiver(
            args,
            BuiltinTypeClass::Super,
            "__getattribute__",
            MethodStyle::Slot,
        )?;
        let positional = slot_positionals(rest, "__getattribute__")?;
        let [name] = positional.as_slice() else {
            return Err(pyrust_core::type_err!(
                "expected 1 argument, got {}",
                positional.len()
            ));
        };
        let name = name.as_str().ok_or_else(|| {
            pyrust_core::type_err!(
                "attribute name must be string, not '{}'",
                value_type_name_str(name)
            )
        })?;
        let ValueKind::PyInstance(instance) = receiver.kind() else {
            return _interp.get_attr(&receiver, name);
        };
        let instance = Rc::clone(instance);
        // CPython `super_getattro`: `__class__` and an unbound or
        // uninitialised super use generic lookup; otherwise the proxied MRO
        // wins and generic lookup is the fallback.
        if name != "__class__"
            && let Some(backing) = descriptor_type_backing(&receiver, BuiltinTypeClass::Super)
            && !matches!(backing.kind(), ValueKind::SuperProxyUnbound { .. })
        {
            match _interp.get_attr(&backing, name) {
                Err(error) if error.class_name_is("AttributeError") => {}
                // The exact proxy's own-type fallback (`super.__get__`, ...)
                // must not shadow this subclass's overrides.
                Ok(value)
                    if pyrust_builtins::bound_method::target_descriptor(&value)
                        .is_some_and(|target| target.starts_with("super.")) => {}
                other => return other,
            }
        }
        _interp.get_attr_instance_raw(instance, name)
    }

    #[py_name = "super.__get__"]
    fn super_get(args) -> Result<Value> {
        let (receiver, rest) =
            method_receiver(args, BuiltinTypeClass::Super, "__get__", MethodStyle::Slot)?;
        let (instance, _owner) = descr_get_args(rest)?;
        let Some(backing) = descriptor_type_backing(&receiver, BuiltinTypeClass::Super) else {
            return Ok(receiver);
        };
        let ValueKind::SuperProxyUnbound { class } = backing.kind() else {
            // Already bound.
            return Ok(receiver);
        };
        if instance.is_none() {
            return Ok(receiver);
        }
        let class = Rc::clone(class);
        if exact_descriptor_type(&receiver) == Some(BuiltinTypeClass::Super) {
            return _interp.bind_unbound_super(class, instance);
        }
        // A subclass rebinds by calling its own type: `type(su)(su.__thisclass__, obj)`.
        let subclass = value_class(&receiver);
        _interp.call_function_expanded(
            subclass,
            &[
                ExpandedCallArg { name: None, value: Value::py_class(class) },
                ExpandedCallArg { name: None, value: instance },
            ],
        )
    }
}
