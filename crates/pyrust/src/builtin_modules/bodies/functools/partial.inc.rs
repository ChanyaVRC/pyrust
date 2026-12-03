// `functools.partial` state, construction, pickling support and attribute access.
//
// The three public members (`func`, `args`, `keywords`) live in native
// instance slots, physically separate from the Python-visible `__dict__`, so
// `p.__dict__` holds only user attributes exactly as `Modules/_functoolsmodule.c`
// does. The slots are exposed through read-only class properties.

const PARTIAL_FUNC_SLOT: &str = "func";
const PARTIAL_ARGS_SLOT: &str = "args";
const PARTIAL_KEYWORDS_SLOT: &str = "keywords";
const PARTIAL_CALL_NAME: &str = "functools.partial.__call__";
const PARTIAL_PROPERTIES: [&str; 3] = [PARTIAL_FUNC_SLOT, PARTIAL_ARGS_SLOT, PARTIAL_KEYWORDS_SLOT];

/// Raw slot values of one `partial` instance: `(func, args tuple, keywords dict)`.
fn partial_slot_values(inst: &Rc<RefCell<PyInstance>>) -> Option<(Value, Value, Value)> {
    let borrow = inst.borrow();
    Some((
        borrow.attrs.get_slot(PARTIAL_FUNC_SLOT)?.clone(),
        borrow.attrs.get_slot(PARTIAL_ARGS_SLOT)?.clone(),
        borrow.attrs.get_slot(PARTIAL_KEYWORDS_SLOT)?.clone(),
    ))
}

/// State decoding for `partial`.
fn read_partial_state(
    inst: &Rc<RefCell<PyInstance>>,
    fn_name: &str,
) -> Result<(Value, Vec<Value>, PyDict)> {
    let (func, args, kwargs) = partial_slot_values(inst).ok_or_else(|| internal(fn_name))?;
    let args = match args.kind() {
        ValueKind::Tuple(items) => items.to_vec(),
        _ => return Err(internal(fn_name)),
    };
    let kwargs = match kwargs.kind() {
        ValueKind::Dict(dict) => dict.clone(),
        _ => return Err(internal(fn_name)),
    };
    Ok((func, args, kwargs))
}

fn partial_type_error(message: impl Into<String>) -> PyError {
    PyError::named("TypeError", message.into())
}

fn partial_readonly_attribute() -> PyError {
    PyError::named("AttributeError", "readonly attribute".to_string())
}

/// `PyCallable_Check`: defers to the dunder-aware `callable()` builtin.
fn value_is_callable(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let result = interp.call_function_expanded(
        Value::builtin_function("callable"),
        &[ExpandedCallArg {
            name: None,
            value: value.clone(),
        }],
    )?;
    interp.truthy_value(&result)
}

/// The `(func, args, keywords)` a nested `partial(p, ...)` flattens into.
///
/// CPython flattens only when `type(func).tp_call` is `partial_call` (the exact
/// type or a subclass that does not override `__call__`) and the inner object
/// carries no instance `__dict__`.
fn partial_flatten_source(value: &Value) -> Option<(Value, Vec<Value>, PyDict)> {
    let ValueKind::PyInstance(inst) = value.kind() else {
        return None;
    };
    {
        let borrow = inst.borrow();
        if borrow.attrs.dict_ref().is_some() || !borrow.attrs.is_empty() {
            return None;
        }
        let call = lookup_class_attr(&borrow.class, "__call__")?;
        if !matches!(call.kind(), ValueKind::BuiltinFunction(name) if name == PARTIAL_CALL_NAME) {
            return None;
        }
    }
    read_partial_state(inst, "partial").ok()
}

/// `partial.__new__(cls, func, /, *args, **keywords)`.
fn partial_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let Some((class_arg, rest)) = args.split_first() else {
        return Err(partial_type_error(
            "partial.__new__(): not enough arguments",
        ));
    };
    let ValueKind::PyClass(class) = class_arg.value.kind() else {
        return Err(partial_type_error(format!(
            "partial.__new__(X): X is not a type object ({})",
            pyrust_core::error_type_name(&class_arg.value)
        )));
    };
    let mut positional = rest.iter().filter(|argument| argument.name.is_none());
    let Some(first) = positional.next() else {
        return Err(partial_type_error(
            "type 'partial' takes at least one argument",
        ));
    };

    let (func, mut bound_args, mut bound_kwargs) = match partial_flatten_source(&first.value) {
        Some(flattened) => flattened,
        None => (first.value.clone(), Vec::new(), PyDict::default()),
    };
    if !value_is_callable(interp, &func)? {
        return Err(partial_type_error("the first argument must be callable"));
    }
    bound_args.extend(positional.map(|argument| argument.value.clone()));
    for argument in rest {
        if let Some(name) = &argument.name {
            bound_kwargs.insert(PyKey::str_from(name.as_str()), argument.value.clone());
        }
    }

    let mut attrs = InstanceAttrs::new();
    attrs.insert_slot(PARTIAL_FUNC_SLOT, func);
    attrs.insert_slot(PARTIAL_ARGS_SLOT, Value::tuple(bound_args));
    attrs.insert_slot(PARTIAL_KEYWORDS_SLOT, Value::dict(bound_kwargs));
    Ok(make_instance_with_class(Rc::clone(class), attrs))
}

/// `partial.__reduce__()`: `(type(self), (func,), (func, args, keywords, __dict__ or None))`.
fn partial_reduce(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if args.len() > 1 {
        return Err(partial_type_error(format!(
            "partial.__reduce__() takes no arguments ({} given)",
            args.len() - 1
        )));
    }
    let (func, bound_args, kwargs) = partial_slot_values(&inst).ok_or_else(|| internal(fn_name))?;
    let borrow = inst.borrow();
    let namespace = match borrow.attrs.dict_ref() {
        Some(dict) => dict.clone(),
        None if borrow.attrs.is_empty() => Value::none(),
        None => {
            let mut dict = PyDict::default();
            for (name, value) in borrow.attrs.iter() {
                dict.insert(PyKey::str_from(name.as_ref()), value.clone());
            }
            Value::dict(dict)
        }
    };
    let class = Value::py_class(Rc::clone(&borrow.class));
    Ok(Value::tuple(vec![
        class,
        Value::tuple(vec![func.clone()]),
        Value::tuple(vec![func, bound_args, kwargs, namespace]),
    ]))
}

/// `partial.__setstate__(state)` with `state = (func, args, keywords, namespace)`.
fn partial_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    if args.len() != 2 || args[1].name.is_some() {
        return Err(partial_type_error(format!(
            "partial.__setstate__() takes exactly one argument ({} given)",
            args.len() - 1
        )));
    }
    let invalid = || partial_type_error("invalid partial state");
    let ValueKind::Tuple(items) = args[1].value.kind() else {
        return Err(invalid());
    };
    if items.len() != 4 {
        return Err(invalid());
    }
    let (func, bound_args, kwargs, namespace) = (&items[0], &items[1], &items[2], &items[3]);
    if !value_is_callable(interp, func)? {
        return Err(invalid());
    }
    let Some(bound_args) = partial_exact_builtin(interp, bound_args, "tuple")? else {
        return Err(invalid());
    };
    let kwargs = if kwargs.is_none() {
        Value::dict(PyDict::default())
    } else {
        match partial_exact_builtin(interp, kwargs, "dict")? {
            Some(kwargs) => kwargs,
            None => return Err(invalid()),
        }
    };
    if !namespace.is_none() && !namespace.is_dict() {
        return Err(invalid());
    }

    let mut attrs = InstanceAttrs::new();
    attrs.insert_slot(PARTIAL_FUNC_SLOT, func.clone());
    attrs.insert_slot(PARTIAL_ARGS_SLOT, bound_args);
    attrs.insert_slot(PARTIAL_KEYWORDS_SLOT, kwargs);
    if namespace.is_dict() {
        attrs.set_dict_ref(namespace.clone());
    }
    inst.borrow_mut().attrs = attrs;
    Ok(Value::none())
}

/// `repr(partial)`: the type's `tp_name` (`functools.partial` for the base type,
/// the bare class name for a subclass), then func, args and keywords.
fn partial_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let (func, bound_pos, bound_kw) = read_partial_state(&inst, fn_name)?;
    let type_name = {
        let borrow = inst.borrow();
        let class = borrow.class.borrow();
        match class.error_name {
            Some(name) => name.to_string(),
            None => class.name.clone(),
        }
    };
    let mut parts: Vec<String> = Vec::with_capacity(1 + bound_pos.len() + bound_kw.len());
    parts.push(crate::interpreter::render_value_repr(interp, &func)?);
    for value in &bound_pos {
        parts.push(crate::interpreter::render_value_repr(interp, value)?);
    }
    for (key, value) in &bound_kw {
        let PyKey::Str(name) = key else { continue };
        let value_repr = crate::interpreter::render_value_repr(interp, value)?;
        parts.push(format!("{}={value_repr}", name.as_str().unwrap_or("")));
    }
    Ok(Value::string(format!("{type_name}({})", parts.join(", "))))
}

/// Property getter shared by `func`, `args` and `keywords`.
fn partial_get_member(args: &[ExpandedCallArg], slot: &str, fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let borrow = inst.borrow();
    borrow
        .attrs
        .get_slot(slot)
        .cloned()
        .ok_or_else(|| PyError::named("AttributeError", slot.to_string()))
}

/// Give the read-only `partial` members a deleter that raises like the setter,
/// matching CPython's `readonly attribute` for both assignment and deletion.
fn install_partial_member_deleters(class: &mut PyClass) {
    for name in PARTIAL_PROPERTIES {
        let Some(existing) = class.attrs.get(name) else {
            continue;
        };
        let Some((getter, setter, _, _)) = pyrust_builtins::property::as_property(existing) else {
            continue;
        };
        let property = pyrust_builtins::property::property(
            (*getter).clone(),
            (*setter).clone(),
            (*setter).clone(),
        );
        class.attrs.insert(name.to_string(), property);
    }
}

/// `PyTuple_Check` / `PyDict_Check` for state restoration: an exact builtin is
/// kept by identity, a subclass instance is copied into the exact builtin type,
/// anything else is rejected.
fn partial_exact_builtin(
    interp: &mut Interpreter,
    value: &Value,
    type_name: &'static str,
) -> Result<Option<Value>> {
    let exact = match type_name {
        "tuple" => matches!(value.kind(), ValueKind::Tuple(_)),
        _ => matches!(value.kind(), ValueKind::Dict(_)),
    };
    if exact {
        return Ok(Some(value.clone()));
    }
    let class = match type_name {
        "tuple" => value_class(&Value::tuple(Vec::new())),
        _ => value_class(&Value::dict(PyDict::default())),
    };
    let is_instance = sd_call_builtin(interp, "isinstance", &[value.clone(), class])?;
    if !interp.truthy_value(&is_instance)? {
        return Ok(None);
    }
    sd_call_builtin(interp, type_name, std::slice::from_ref(value)).map(Some)
}

/// `partial[...]` builds a `types.GenericAlias` (PEP 585).
fn partial_class_getitem(cls: &Value, rest: &[Value]) -> Result<Value> {
    let [item] = rest else {
        return Err(partial_type_error(format!(
            "partial.__class_getitem__() takes exactly one argument ({} given)",
            rest.len()
        )));
    };
    let args = match item.kind() {
        ValueKind::Tuple(_) => item.clone(),
        _ => Value::tuple(vec![item.clone()]),
    };
    Ok(pyrust_builtins::generic_alias::generic_alias(
        cls.clone(),
        args,
    ))
}
