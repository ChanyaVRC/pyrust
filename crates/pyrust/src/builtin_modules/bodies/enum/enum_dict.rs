// `_EnumDict` — the class-body namespace `EnumType.__prepare__` returns — and
// the name / value predicates its `__setitem__` applies (`_is_dunder`,
// `_is_sunder`, `_is_private`, `_is_internal_class`, `_is_descriptor`).

/// Sunder names `_EnumDict.__setitem__` accepts in a class body.
const ALLOWED_SUNDERS: [&str; 8] = [
    "_order_",
    "_generate_next_value_",
    "_numeric_repr_",
    "_missing_",
    "_ignore_",
    "_iter_member_",
    "_iter_member_by_value_",
    "_iter_member_by_def_",
];

/// `_is_dunder(name)`: a `__dunder__` name.
fn is_dunder(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    let n = chars.len();
    n > 4
        && chars[..2] == ['_', '_']
        && chars[n - 2..] == ['_', '_']
        && chars[2] != '_'
        && chars[n - 3] != '_'
}

/// `_is_sunder(name)`: a `_sunder_` name.
fn is_sunder(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    let n = chars.len();
    n > 2 && chars[0] == '_' && chars[n - 1] == '_' && chars[1] != '_' && chars[n - 2] != '_'
}

/// `_is_private(cls_name, name)`: a mangled `_Cls__private` name.
fn is_private(cls_name: &str, name: &str) -> bool {
    let pattern = format!("_{cls_name}__");
    let pat_len = pattern.chars().count();
    let chars: Vec<char> = name.chars().collect();
    // `name[pat_len:pat_len+1] != ['_']` compares a str with a list, so it
    // is always true; only the length, prefix and dunder-suffix tests count.
    chars.len() > pat_len
        && name.starts_with(&pattern)
        && (chars[chars.len() - 1] != '_' || chars[chars.len() - 2] != '_')
}

/// `_is_internal_class(cls_name, obj)`: a class defined inside the enum body.
fn is_internal_class(interp: &mut Interpreter, cls_name: &str, obj: &Value) -> Result<bool> {
    if !matches!(obj.kind(), ValueKind::PyClass(_)) {
        return Ok(false);
    }
    let qualname = getattr_or(interp, obj, "__qualname__", Value::string(""))?;
    let qualname = str_of(interp, &qualname)?;
    let name = getattr_or(interp, obj, "__name__", Value::string(""))?;
    let s_pattern = format!("{cls_name}.{}", str_of(interp, &name)?);
    let e_pattern = format!(".{s_pattern}");
    Ok(qualname == s_pattern || qualname.ends_with(&e_pattern))
}

/// `_is_descriptor(obj)`: `obj` has `__get__`, `__set__` or `__delete__`.
///
/// Python functions and bound methods are descriptors in CPython
/// (`function.__get__`); pyrust does not expose `__get__` on them, so they are
/// recognised by kind.
fn is_descriptor(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    match obj.kind() {
        ValueKind::UserFunction(_)
        | ValueKind::BoundMethod { .. }
        | ValueKind::ClassBoundMethod { .. } => return Ok(true),
        ValueKind::Int(_)
        | ValueKind::BigInt(_)
        | ValueKind::Bool(_)
        | ValueKind::Float(_)
        | ValueKind::Str(_)
        | ValueKind::None => return Ok(false),
        // A native `module.Class.method` registration is a method descriptor
        // (it binds `self`), like CPython's `method_descriptor`.
        ValueKind::BuiltinFunction(name) if name.matches('.').count() >= 2 => return Ok(true),
        _ => {}
    }
    Ok(hasattr(interp, obj, "__get__")?
        || hasattr(interp, obj, "__set__")?
        || hasattr(interp, obj, "__delete__")?)
}

/// The receiver of a native method (`args[0]`).
fn receiver<'a>(args: &'a [ExpandedCallArg], fn_name: &str) -> Result<&'a Value> {
    args.first()
        .filter(|arg| arg.name.is_none())
        .map(|arg| &arg.value)
        .ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!("{fn_name}() missing 1 required positional argument: 'self'"),
            )
        })
}

// ── _EnumDict ────────────────────────────────────────────────────────────────

/// The dict backing of an `_EnumDict` (a `dict` subclass) instance.
fn enum_dict_backing(dict: &Value) -> Result<Value> {
    if dict.as_dict().is_some() {
        return Ok(dict.clone());
    }
    if let ValueKind::PyInstance(instance) = dict.kind() {
        let mut instance = instance.borrow_mut();
        if let Some(backing) = instance.attrs.builtin_data()
            && backing.as_dict().is_some()
        {
            return Ok(backing.clone());
        }
        let backing = Value::dict(PyDict::default());
        instance.attrs.set_builtin_data(backing.clone());
        return Ok(backing);
    }
    Err(PyError::runtime(
        "enum: _EnumDict has no dict backing".into(),
    ))
}

/// Install the per-instance state `_EnumDict.__init__` creates.
fn init_enum_dict_state(dict: &Value) -> Result<()> {
    enum_dict_backing(dict)?;
    if let ValueKind::PyInstance(instance) = dict.kind() {
        let mut instance = instance.borrow_mut();
        instance
            .attrs
            .insert("_member_names", Value::dict(PyDict::default()));
        instance
            .attrs
            .insert("_last_values", Value::list(Vec::new()));
        instance.attrs.insert("_ignore", Value::list(Vec::new()));
        instance.attrs.insert("_auto_called", Value::bool_(false));
    }
    Ok(())
}

/// `_EnumDict()`.
fn new_enum_dict() -> Result<Value> {
    let class = enum_dict_class()?;
    let dict = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs: InstanceAttrs::new(),
    })));
    init_enum_dict_state(&dict)?;
    Ok(dict)
}

/// `_EnumDict.__init__(self)`.
fn enum_dict_init(args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "_EnumDict.__init__")?;
    if args.len() > 1 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "_EnumDict.__init__() takes 1 positional argument but {} were given",
                args.len()
            ),
        ));
    }
    init_enum_dict_state(this)?;
    Ok(Value::none())
}

/// `self[key]` on the dict backing (no `__getitem__` override exists).
fn enum_dict_getitem(interp: &mut Interpreter, dict: &Value, key: &Value) -> Result<Value> {
    let backing = enum_dict_backing(dict)?;
    match interp.dict_lookup_value(&backing, key)? {
        Some((_, value)) => Ok(value),
        None => Err(PyError::key_error(key.clone())),
    }
}

/// `key in self`.
fn enum_dict_contains(interp: &mut Interpreter, dict: &Value, key: &Value) -> Result<bool> {
    let backing = enum_dict_backing(dict)?;
    Ok(interp.dict_lookup_value(&backing, key)?.is_some())
}

/// `key in self.<attr>` for one of the `_EnumDict` bookkeeping attributes.
fn state_contains(interp: &mut Interpreter, this: &Value, attr: &str, key: &Value) -> Result<bool> {
    let container = interp.get_attr(this, attr)?;
    contains(interp, &container, key)
}

/// `_EnumDict.__setitem__(self, key, value)`.
fn enum_dict_setitem(
    interp: &mut Interpreter,
    this: &Value,
    key: Value,
    value: Value,
) -> Result<()> {
    let mut key = key;
    let mut value = value;
    let cls_name_value = interp.get_attr(this, "_cls_name")?;
    let cls_name = str_of(interp, &cls_name_value)?;
    if is_internal_class(interp, &cls_name, &value)? {
        warn_deprecation(
            interp,
            "In 3.13 classes created inside an enum will not become a member.  \
             Use the `member` decorator to keep the current behavior.",
        )?;
    }
    let Some(key_text) = text_of(&key) else {
        let type_name = value_type_name_str(&key).into_owned();
        return Err(type_error(
            interp,
            format!("object of type '{type_name}' has no len()"),
        ));
    };
    if is_private(&cls_name, &key_text) {
        // also do nothing, name will be a normal attribute
    } else if is_sunder(&key_text) {
        if !ALLOWED_SUNDERS.contains(&key_text.as_str()) {
            let key_repr = repr(interp, &key)?;
            return Err(value_error(
                interp,
                format!("_sunder_ names, such as {key_repr}, are reserved for future Enum use"),
            ));
        }
        if key_text == "_generate_next_value_" {
            // check if members already defined as auto()
            let auto_called = interp.get_attr(this, "_auto_called")?;
            if truthy(interp, &auto_called)? {
                return Err(type_error(
                    interp,
                    "_generate_next_value_ must be defined before members".to_string(),
                ));
            }
            let gnv = staticmethod_func(interp, &value)?.unwrap_or_else(|| value.clone());
            setattr(interp, this, "_generate_next_value", gnv)?;
        } else if key_text == "_ignore_" {
            value = if is_str(&value) {
                let text = str_of(interp, &value)?;
                str_list(&split_names(&text))
            } else {
                Value::list(collect(interp, &value)?)
            };
            setattr(interp, this, "_ignore", value.clone())?;
            let member_names = interp.get_attr(this, "_member_names")?;
            let mut already = Vec::new();
            for name in collect(interp, &value)? {
                if contains(interp, &member_names, &name)?
                    && !already.iter().any(|a| same(a, &name))
                {
                    already.push(name);
                }
            }
            if !already.is_empty() {
                let set = call(interp, builtin_type("set"), &[Value::list(already)])?;
                let set_repr = repr(interp, &set)?;
                return Err(value_error(
                    interp,
                    format!("_ignore_ cannot specify already set names: {set_repr}"),
                ));
            }
        }
    } else if is_dunder(&key_text) {
        if key_text == "__order__" {
            key = Value::string("_order_");
        }
    } else if state_contains(interp, this, "_member_names", &key)? {
        // descriptor overwriting an enum?
        let existing = enum_dict_getitem(interp, this, &key)?;
        let key_repr = repr(interp, &key)?;
        let existing_repr = repr(interp, &existing)?;
        return Err(type_error(
            interp,
            format!("{key_repr} already defined as {existing_repr}"),
        ));
    } else if state_contains(interp, this, "_ignore", &key)? {
        // ignored names stay ordinary attributes until `__new__` drops them
    } else if is_instance_of_state(&value, |s| s.nonmember.clone()) {
        // unwrap value here; it won't be processed by the below `else`
        value = interp.get_attr(&value, "value")?;
    } else if is_descriptor(interp, &value)? {
        // descriptors (methods, properties, ...) are never members
    } else {
        if enum_dict_contains(interp, this, &key)? {
            // enum overwriting a descriptor?
            let existing = enum_dict_getitem(interp, this, &key)?;
            let key_repr = repr(interp, &key)?;
            let existing_repr = repr(interp, &existing)?;
            return Err(type_error(
                interp,
                format!("{key_repr} already defined as {existing_repr}"),
            ));
        } else if is_instance_of_state(&value, |s| s.member.clone()) {
            // unwrap value here -- it will become a member
            value = interp.get_attr(&value, "value")?;
        }
        value = resolve_auto_values(interp, this, &key, value)?;
        let member_names = interp.get_attr(this, "_member_names")?;
        dict_set(interp, &member_names, key.clone(), Value::none())?;
    }
    let backing = enum_dict_backing(this)?;
    interp.dict_set_value(&backing, key, value)
}

/// The `auto()` resolution step of `_EnumDict.__setitem__`, including the
/// `_last_values` bookkeeping for the new member.
fn resolve_auto_values(
    interp: &mut Interpreter,
    this: &Value,
    key: &Value,
    value: Value,
) -> Result<Value> {
    let is_auto = |value: &Value| is_instance_of_state(value, |s| s.auto.clone());
    let mut non_auto_store = true;
    let single = is_auto(&value);
    let (items, tuple_type) = if single {
        (vec![value.clone()], None)
    } else {
        match tuple_items(&value) {
            Some(items) if items.iter().any(is_auto) => (items, Some(type_of(&value))),
            _ => (Vec::new(), None),
        }
    };
    let mut result = value;
    if single || tuple_type.is_some() {
        // insist on an actual tuple, no subclasses, in keeping with only
        // supporting top-level auto() usage
        let mut auto_valued = Vec::with_capacity(items.len());
        for item in items {
            let mut v = item;
            if is_auto(&v) {
                non_auto_store = false;
                let current = interp.get_attr(&v, "value")?;
                if same(&current, &auto_null()) {
                    let generate = interp.get_attr(this, "_generate_next_value")?;
                    let member_names = interp.get_attr(this, "_member_names")?;
                    let count = len_of(interp, &member_names)?;
                    let last_values = interp.get_attr(this, "_last_values")?;
                    let last_copy = Value::list(collect(interp, &last_values)?);
                    let generated = call(
                        interp,
                        generate,
                        &[key.clone(), Value::int(1), Value::int(count), last_copy],
                    )?;
                    setattr(interp, &v, "value", generated)?;
                    setattr(interp, this, "_auto_called", Value::bool_(true))?;
                }
                v = interp.get_attr(&v, "value")?;
                let last_values = interp.get_attr(this, "_last_values")?;
                call_method(interp, &last_values, "append", std::slice::from_ref(&v))?;
            }
            auto_valued.push(v);
        }
        result = match tuple_type {
            None => auto_valued.swap_remove(0),
            Some(t) => {
                // accepts iterable as multiple arguments?
                let list = Value::list(auto_valued.clone());
                match try_except(&["TypeError"], || call(interp, t.clone(), &[list]))? {
                    Ok(built) => built,
                    // then pass them in singlely
                    Err(_) => call(interp, t, &auto_valued)?,
                }
            }
        };
    }
    if non_auto_store {
        let last_values = interp.get_attr(this, "_last_values")?;
        call_method(
            interp,
            &last_values,
            "append",
            std::slice::from_ref(&result),
        )?;
    }
    Ok(result)
}

/// `_EnumDict.update(self, members, **more_members)`.
fn enum_dict_update(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        var_kw: true,
        ..sig("_EnumDict.update", &["self", "members"], 0)
    };
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let members = bound.take_or_none(1);
    let by_keys = try_except(&["AttributeError"], || {
        let keys = call_method(interp, &members, "keys", &[])?;
        for name in collect(interp, &keys)? {
            let value = getitem(interp, &members, &name)?;
            enum_dict_setitem(interp, &this, name, value)?;
        }
        Ok(())
    })?;
    if by_keys.is_err() {
        for item in collect(interp, &members)? {
            let pair = collect(interp, &item)?;
            let [name, value] = <[Value; 2]>::try_from(pair).map_err(|pair| {
                let message = if pair.len() < 2 {
                    format!(
                        "not enough values to unpack (expected 2, got {})",
                        pair.len()
                    )
                } else {
                    "too many values to unpack (expected 2)".to_string()
                };
                PyError::named("ValueError", message)
            })?;
            enum_dict_setitem(interp, &this, name, value)?;
        }
    }
    for (name, value) in std::mem::take(&mut bound.var_kw) {
        enum_dict_setitem(interp, &this, Value::string(name), value)?;
    }
    Ok(Value::none())
}

/// `warnings.warn(message, DeprecationWarning)` from the current frame.
fn warn_deprecation(interp: &mut Interpreter, message: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    call(
        interp,
        warn,
        &[Value::string(message), exc_class("DeprecationWarning")],
    )?;
    Ok(())
}
