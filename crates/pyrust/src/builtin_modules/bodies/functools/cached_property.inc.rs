// `functools.cached_property` (issue #3816).
//
// CPython 3.12 defines `cached_property` as a plain Python class, so it is a
// real, subclassable class here too: instances are ordinary `PyInstance`s
// whose `func`, `attrname` and `__doc__` live in the instance `__dict__`.
// It is a non-data descriptor (no `__set__`), so once `__get__` cached a value
// in the owner instance's `__dict__`, later reads never reach the descriptor.

/// Bind the arguments of a Python-level method `qualname(self, *params)`,
/// worded like CPython's own argument errors.  `args` includes the receiver;
/// `params` excludes it; the first `required` params have no default.
fn bind_python_method_args(
    args: &[ExpandedCallArg],
    qualname: &str,
    params: &[&str],
    required: usize,
) -> Result<Vec<Option<Value>>> {
    let mut bound: Vec<Option<Value>> = vec![None; params.len()];
    let positional: Vec<&Value> = args
        .iter()
        .filter(|arg| arg.name.is_none())
        .map(|arg| &arg.value)
        .collect();
    // The receiver is always the first positional argument.
    let given = positional.len().saturating_sub(1);
    if given > params.len() {
        let total = params.len() + 1;
        let takes = if required == params.len() {
            format!("{total} positional arguments")
        } else {
            format!("from {} to {total} positional arguments", required + 1)
        };
        return Err(PyError::named(
            "TypeError",
            format!(
                "{qualname}() takes {takes} but {} were given",
                positional.len()
            ),
        ));
    }
    for (slot, value) in bound.iter_mut().zip(positional.iter().skip(1)) {
        *slot = Some((*value).clone());
    }
    for arg in args.iter().filter(|arg| arg.name.is_some()) {
        let name = arg.name.as_deref().unwrap_or_default();
        let Some(index) = params.iter().position(|param| *param == name) else {
            return Err(PyError::named(
                "TypeError",
                format!("{qualname}() got an unexpected keyword argument '{name}'"),
            ));
        };
        if bound[index].is_some() {
            return Err(PyError::named(
                "TypeError",
                format!("{qualname}() got multiple values for argument '{name}'"),
            ));
        }
        bound[index] = Some(arg.value.clone());
    }
    let missing: Vec<String> = params[..required]
        .iter()
        .zip(&bound)
        .filter(|(_, value)| value.is_none())
        .map(|(param, _)| format!("'{param}'"))
        .collect();
    if !missing.is_empty() {
        let names = match missing.as_slice() {
            [only] => only.clone(),
            [head @ .., last] => format!("{} and {last}", head.join(", ")),
            [] => String::new(),
        };
        let plural = if missing.len() == 1 { "" } else { "s" };
        return Err(PyError::named(
            "TypeError",
            format!(
                "{qualname}() missing {} required positional argument{plural}: {names}",
                missing.len()
            ),
        ));
    }
    Ok(bound)
}

/// The receiver of a `cached_property` method.
fn cached_property_receiver(args: &[ExpandedCallArg], qualname: &str) -> Result<Value> {
    args.first()
        .filter(|arg| arg.name.is_none())
        .map(|arg| arg.value.clone())
        .ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!("{qualname}() missing 1 required positional argument: 'self'"),
            )
        })
}

/// `cached_property.__init__(self, func)`.
fn cached_property_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const QUALNAME: &str = "cached_property.__init__";
    let receiver = cached_property_receiver(args, QUALNAME)?;
    let bound = bind_python_method_args(args, QUALNAME, &["func"], 1)?;
    let func = bound[0].clone().unwrap_or_else(Value::none);
    interp.assign_attr(receiver.clone(), "func", func.clone())?;
    interp.assign_attr(receiver.clone(), "attrname", Value::none())?;
    // Every CPython object has a `__doc__`; a pyrust native callable that
    // does not expose one reads as `None`.
    let doc = match interp.get_attr(&func, "__doc__") {
        Ok(doc) => doc,
        Err(error) if error.class_name_is("AttributeError") => Value::none(),
        Err(error) => return Err(error),
    };
    interp.assign_attr(receiver, "__doc__", doc)?;
    Ok(Value::none())
}

/// `cached_property.__set_name__(self, owner, name)`.
fn cached_property_set_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const QUALNAME: &str = "cached_property.__set_name__";
    let receiver = cached_property_receiver(args, QUALNAME)?;
    let bound = bind_python_method_args(args, QUALNAME, &["owner", "name"], 2)?;
    let name = bound[1].clone().unwrap_or_else(Value::none);
    let current = interp.get_attr(&receiver, "attrname")?;
    if current.is_none() {
        interp.assign_attr(receiver, "attrname", name)?;
        return Ok(Value::none());
    }
    let differs = interp.eval_binary(name.clone(), BinaryOp::Ne, current.clone())?;
    if interp.truthy_value(&differs)? {
        let current_repr = crate::interpreter::render_value_repr(interp, &current)?;
        let name_repr = crate::interpreter::render_value_repr(interp, &name)?;
        return Err(PyError::named(
            "TypeError",
            format!(
                "Cannot assign the same cached_property to two different names ({current_repr} and {name_repr})."
            ),
        ));
    }
    Ok(Value::none())
}

/// The `TypeError` CPython raises when `instance` has no usable `__dict__`.
fn cached_property_no_dict(
    interp: &mut Interpreter,
    instance: &Value,
    attrname: &Value,
) -> Result<PyError> {
    let type_name = crate::interpreter::value_type_name_str(instance).to_string();
    let type_repr = crate::interpreter::render_value_repr(interp, &Value::string(type_name))?;
    let attr_repr = crate::interpreter::render_value_repr(interp, attrname)?;
    Ok(PyError::named(
        "TypeError",
        format!("No '__dict__' attribute on {type_repr} instance to cache {attr_repr} property."),
    ))
}

/// `cached_property.__get__(self, instance, owner=None)`.
fn cached_property_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const QUALNAME: &str = "cached_property.__get__";
    let receiver = cached_property_receiver(args, QUALNAME)?;
    let bound = bind_python_method_args(args, QUALNAME, &["instance", "owner"], 1)?;
    let instance = bound[0].clone().unwrap_or_else(Value::none);
    if instance.is_none() {
        return Ok(receiver);
    }
    let attrname = interp.get_attr(&receiver, "attrname")?;
    if attrname.is_none() {
        return Err(PyError::named(
            "TypeError",
            "Cannot use cached_property instance without calling __set_name__ on it.",
        ));
    }
    // Fast lane: a plain instance whose `__dict__` is its own attribute store.
    if let (ValueKind::PyInstance(holder), Some(key)) = (instance.kind(), attrname.as_str()) {
        let holder = Rc::clone(holder);
        let class = Rc::clone(&holder.borrow().class);
        if crate::interpreter::class_suppresses_instance_dict(&class) {
            return Err(cached_property_no_dict(interp, &instance, &attrname)?);
        }
        if holder.borrow().attrs.dict_ref().is_none() {
            if let Some(cached) = holder.borrow().attrs.get(key).cloned() {
                return Ok(cached);
            }
            let func = interp.get_attr(&receiver, "func")?;
            let value = interp.call_function_expanded(
                func,
                &[ExpandedCallArg {
                    name: None,
                    value: instance.clone(),
                }],
            )?;
            holder.borrow_mut().attrs.insert(key, value.clone());
            return Ok(value);
        }
    }
    // General case: `cache = instance.__dict__`, then `cache.get` /
    // `cache[attrname] = val`, exactly like the Python source.
    let cache = match interp.get_attr(&instance, "__dict__") {
        Ok(cache) => cache,
        Err(error) if error.class_name_is("AttributeError") => {
            return Err(cached_property_no_dict(interp, &instance, &attrname)?);
        }
        Err(error) => return Err(error),
    };
    let not_found = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: object_class_singleton(),
        attrs: InstanceAttrs::new(),
    })));
    let getter = interp.get_attr(&cache, "get")?;
    let cached = interp.call_function_expanded(
        getter,
        &[
            ExpandedCallArg {
                name: None,
                value: attrname.clone(),
            },
            ExpandedCallArg {
                name: None,
                value: not_found.clone(),
            },
        ],
    )?;
    if !crate::interpreter::values_are_identical(&cached, &not_found) {
        return Ok(cached);
    }
    let func = interp.get_attr(&receiver, "func")?;
    let value = interp.call_function_expanded(
        func,
        &[ExpandedCallArg {
            name: None,
            value: instance.clone(),
        }],
    )?;
    let setter = interp.get_attr(&cache, "__setitem__")?;
    match interp.call_function_expanded(
        setter,
        &[
            ExpandedCallArg {
                name: None,
                value: attrname.clone(),
            },
            ExpandedCallArg {
                name: None,
                value: value.clone(),
            },
        ],
    ) {
        Ok(_) => Ok(value),
        Err(error) if error.class_name_is("TypeError") => {
            let type_name = crate::interpreter::value_type_name_str(&instance).to_string();
            let type_repr =
                crate::interpreter::render_value_repr(interp, &Value::string(type_name))?;
            let attr_repr = crate::interpreter::render_value_repr(interp, &attrname)?;
            Err(PyError::named(
                "TypeError",
                format!(
                    "The '__dict__' attribute on {type_repr} instance does not support item assignment for caching {attr_repr} property."
                ),
            ))
        }
        Err(error) => Err(error),
    }
}
