// Class decorators and module-level utilities: `unique`, `verify`,
// `global_enum` (+ `global_enum_repr` / `global_flag_repr` / `global_str`),
// `_simple_enum`, `_test_simple_enum`, `_old_convert_`, `_dedent` and the
// exposed name predicates.

/// `(alias, canonical name)` for every alias in `enumeration.__members__`.
fn alias_pairs(interp: &mut Interpreter, enumeration: &Value) -> Result<Vec<(String, String)>> {
    let members = interp.get_attr(enumeration, "__members__")?;
    let items = call_method(interp, &members, "items", &[])?;
    let mut duplicates = Vec::new();
    for item in collect(interp, &items)? {
        let [name, member] = unpack2(interp, &item)?;
        let member_name = interp.get_attr(&member, "name")?;
        if !py_eq(interp, &name, &member_name)? {
            duplicates.push((str_of(interp, &name)?, str_of(interp, &member_name)?));
        }
    }
    Ok(duplicates)
}

fn alias_details(duplicates: &[(String, String)]) -> String {
    duplicates
        .iter()
        .map(|(alias, name)| format!("{alias} -> {name}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `unique(enumeration)`: class decorator ensuring unique member values.
fn unique(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("unique", &["enumeration"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let enumeration = bound.take_or_none(0);
    let duplicates = alias_pairs(interp, &enumeration)?;
    if !duplicates.is_empty() {
        let message = format!(
            "duplicate values found in {}: {}",
            repr(interp, &enumeration)?,
            alias_details(&duplicates)
        );
        return Err(value_error(interp, message));
    }
    Ok(enumeration)
}

// ── verify ───────────────────────────────────────────────────────────────────

/// `verify.__init__(self, *checks)`.
fn verify_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        var_pos: true,
        ..sig("verify.__init__", &["self"], 0)
    };
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let checks = std::mem::take(&mut bound.var_pos);
    setattr(interp, &this, "checks", Value::tuple(checks))?;
    Ok(Value::none())
}

/// `verify.__call__(self, enumeration)`: check `enumeration` for the
/// `EnumCheck` constraints given to the decorator.
fn verify_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("verify.__call__", &["self", "enumeration"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let enumeration = bound.take_or_none(1);
    let checks = interp.get_attr(&this, "checks")?;
    let cls_name = interp.get_attr(&enumeration, "__name__")?;
    let enum_type = if is_flag_class(&enumeration) {
        "flag"
    } else if enum_base().is_some_and(|enum_| is_subclass_of(&enumeration, &enum_)) {
        "enum"
    } else {
        return Err(type_error(
            interp,
            "the 'verify' decorator only works with Enum and Flag".to_string(),
        ));
    };
    let unique_check = boundary_value(|s| s.unique.clone());
    let continuous = boundary_value(|s| s.continuous.clone());
    let named_flags = boundary_value(|s| s.named_flags.clone());
    for check in collect(interp, &checks)? {
        if same(&check, &unique_check) {
            // check for duplicate names
            let duplicates = alias_pairs(interp, &enumeration)?;
            if !duplicates.is_empty() {
                let message = format!(
                    "aliases found in {}: {}",
                    repr(interp, &enumeration)?,
                    alias_details(&duplicates)
                );
                return Err(value_error(interp, message));
            }
        } else if same(&check, &continuous) {
            verify_continuous(interp, &enumeration, &cls_name, enum_type)?;
        } else if same(&check, &named_flags) {
            verify_named_flags(interp, &enumeration, &cls_name)?;
        }
    }
    Ok(enumeration)
}

/// The `CONTINUOUS` check of `verify`.
fn verify_continuous(
    interp: &mut Interpreter,
    enumeration: &Value,
    cls_name: &Value,
    enum_type: &str,
) -> Result<()> {
    let mut values = Vec::new();
    for member in collect(interp, enumeration)? {
        values.push(interp.get_attr(&member, "value")?);
    }
    let values = call(interp, builtin_type("set"), &[Value::list(values)])?;
    if len_of(interp, &values)? < 2 {
        return Ok(());
    }
    let low = call(
        interp,
        Value::builtin_function("min"),
        std::slice::from_ref(&values),
    )?;
    let high = call(
        interp,
        Value::builtin_function("max"),
        std::slice::from_ref(&values),
    )?;
    let mut missing = Vec::new();
    let (start, stop, powers) = if enum_type == "flag" {
        // check for powers of two
        let start = high_bit(interp, &low)?;
        let start = interp.eval_binary(start, BinaryOp::Add, Value::int(1))?;
        (start, high_bit(interp, &high)?, true)
    } else {
        // check for powers of one
        let start = interp.eval_binary(low, BinaryOp::Add, Value::int(1))?;
        (start, high, false)
    };
    let range = call(interp, Value::builtin_function("range"), &[start, stop])?;
    let iterator = make_iterator(interp, &range)?;
    while let Some(i) = next_item(interp, &iterator)? {
        let candidate = if powers {
            interp.eval_binary(Value::int(2), BinaryOp::Pow, i)?
        } else {
            i
        };
        if !contains(interp, &values, &candidate)? {
            missing.push(str_of(interp, &candidate)?);
        }
    }
    if !missing.is_empty() {
        let message = format!(
            "invalid {enum_type} {}: missing values {}",
            repr(interp, cls_name)?,
            missing.join(", ")
        );
        // limit max length to protect against DOS attacks
        let message: String = message.chars().take(256).collect();
        return Err(value_error(interp, message));
    }
    Ok(())
}

/// The `NAMED_FLAGS` check of `verify`.
fn verify_named_flags(
    interp: &mut Interpreter,
    enumeration: &Value,
    cls_name: &Value,
) -> Result<()> {
    // examine each alias and check for unnamed flags
    let member_names = interp.get_attr(enumeration, "_member_names_")?;
    let mut member_values = Vec::new();
    for member in collect(interp, enumeration)? {
        member_values.push(interp.get_attr(&member, "value")?);
    }
    let member_values = Value::list(member_values);
    let mut missing_names: Vec<String> = Vec::new();
    let mut missing_value = PyBigInt::from(0);
    let member_map = interp.get_attr(enumeration, "_member_map_")?;
    for (name, alias) in dict_items(interp, &member_map)? {
        if contains(interp, &member_names, &name)? {
            // not an alias
            continue;
        }
        let alias_value = interp.get_attr(&alias, "value")?;
        let negative = interp.eval_binary(alias_value.clone(), BinaryOp::Lt, Value::int(0))?;
        if truthy(interp, &negative)? {
            // negative numbers are not checked
            continue;
        }
        let mut missed = Vec::new();
        for bit in iter_bits_lsb(interp, &alias_value)? {
            if !contains(interp, &member_values, &int_value(bit.clone()))? {
                missed.push(bit);
            }
        }
        if !missed.is_empty() {
            missing_names.push(str_of(interp, &name)?);
            for bit in missed {
                missing_value |= bit;
            }
        }
    }
    if missing_names.is_empty() {
        return Ok(());
    }
    let alias = if missing_names.len() == 1 {
        format!("alias {} is missing", missing_names[0])
    } else {
        format!(
            "aliases {} and {} are missing",
            missing_names[..missing_names.len() - 1].join(", "),
            missing_names[missing_names.len() - 1]
        )
    };
    let value = if bigint_is_single_bit(&missing_value) {
        format!("value 0x{}", missing_value.to_str_radix(16))
    } else {
        format!("combined values of 0x{}", missing_value.to_str_radix(16))
    };
    let message = format!(
        "invalid Flag {}: {alias} {value} [use enum.show_flag_values(value) for details]",
        repr(interp, cls_name)?
    );
    Err(value_error(interp, message))
}

// ── global_enum ──────────────────────────────────────────────────────────────

/// `self.__class__.__module__.split('.')[-1]`.
fn module_tail(interp: &mut Interpreter, this: &Value) -> Result<String> {
    let cls = interp.get_attr(this, "__class__")?;
    let module = interp.get_attr(&cls, "__module__")?;
    let module = str_of(interp, &module)?;
    Ok(module.rsplit('.').next().unwrap_or_default().to_string())
}

/// `global_enum_repr(self)`: `module.enum_name` instead of `class.enum_name`.
fn global_enum_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("global_enum_repr", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let module = module_tail(interp, &this)?;
    let name = interp.get_attr(&this, "_name_")?;
    Ok(Value::string(format!(
        "{module}.{}",
        percent_s(interp, &name)?
    )))
}

/// `global_flag_repr(self)`: `module.flag_name` instead of `class.flag_name`.
fn global_flag_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("global_flag_repr", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let module = module_tail(interp, &this)?;
    let cls = interp.get_attr(&this, "__class__")?;
    let cls_name = class_name(interp, &cls)?;
    let name = interp.get_attr(&this, "_name_")?;
    let value = interp.get_attr(&this, "_value_")?;
    if name.is_none() {
        return Ok(Value::string(format!(
            "{module}.{cls_name}({})",
            repr(interp, &value)?
        )));
    }
    if is_single_bit(interp, &value)? {
        return Ok(Value::string(format!(
            "{module}.{}",
            percent_s(interp, &name)?
        )));
    }
    let boundary = interp.get_attr(&this, "_boundary_")?;
    if !same(&boundary, &boundary_value(|s| s.keep.clone())) {
        let full_name = interp.get_attr(&this, "name")?;
        let text = str_of(interp, &full_name)?;
        let parts: Vec<String> = text.split('|').map(|n| format!("{module}.{n}")).collect();
        return Ok(Value::string(parts.join("|")));
    }
    let text = str_of(interp, &name)?;
    let mut parts = Vec::new();
    for n in text.split('|') {
        let first_is_digit = n
            .chars()
            .next()
            .ok_or_else(|| PyError::named("IndexError", "string index out of range"))?
            .is_numeric();
        if first_is_digit {
            parts.push(n.to_string());
        } else {
            parts.push(format!("{module}.{n}"));
        }
    }
    Ok(Value::string(parts.join("|")))
}

/// `global_str(self)`: `enum_name` instead of `class.enum_name`.
fn global_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("global_str", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let name = interp.get_attr(&this, "_name_")?;
    if name.is_none() {
        let cls = interp.get_attr(&this, "__class__")?;
        let cls_name = class_name(interp, &cls)?;
        let value = interp.get_attr(&this, "_value_")?;
        return Ok(Value::string(format!(
            "{cls_name}({})",
            repr(interp, &value)?
        )));
    }
    Ok(name)
}

/// `global_enum(cls, update_str=False)`.
fn global_enum(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("global_enum", &["cls", "update_str"], 1);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let update_str = bound.take_or(1, || Value::bool_(false));
    let update_str = truthy(interp, &update_str)?;
    global_enum_impl(interp, &cls, update_str)?;
    Ok(cls)
}

/// The body of `global_enum`: make the repr() of an enum member reference
/// its module instead of its class, and export all members to the module.
fn global_enum_impl(interp: &mut Interpreter, cls: &Value, update_str: bool) -> Result<()> {
    if is_flag_class(cls) {
        setattr(
            interp,
            cls,
            "__repr__",
            module_function("global_flag_repr")?,
        )?;
    } else {
        setattr(
            interp,
            cls,
            "__repr__",
            module_function("global_enum_repr")?,
        )?;
    }
    let is_repr_enum = repr_enum_base().is_some_and(|repr_enum| is_subclass_of(cls, &repr_enum));
    if !is_repr_enum || update_str {
        setattr(interp, cls, "__str__", module_function("global_str")?)?;
    }
    let module_name = interp.get_attr(cls, "__module__")?;
    let module = sys_module(interp, &module_name)?;
    let module_dict = interp.get_attr(&module, "__dict__")?;
    let members = interp.get_attr(cls, "__members__")?;
    call_method(interp, &module_dict, "update", &[members])?;
    Ok(())
}

// ── _simple_enum ─────────────────────────────────────────────────────────────

/// `_simple_enum(etype=Enum, *, boundary=None, use_args=None)`: a class
/// decorator that converts a normal class into an `Enum` without the safety
/// checks of `EnumType.__new__`.
fn simple_enum(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        kwonly: &["boundary", "use_args"],
        ..sig("_simple_enum", &["etype"], 1)
    };
    let mut bound = bind(interp, &SIG, args)?;
    let etype = match bound.take(0) {
        Some(etype) => etype,
        None => enum_base().map_or_else(Value::none, Value::py_class),
    };
    let boundary = bound.take_or_none(1);
    let use_args = bound.take_or_none(2);
    let class = required_class(|s| s.simple_enum_decorator.clone(), "_simple_enum")?;
    let decorator = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs: InstanceAttrs::new(),
    })));
    setattr(interp, &decorator, "etype", etype)?;
    setattr(interp, &decorator, "boundary", boundary)?;
    setattr(interp, &decorator, "use_args", use_args)?;
    Ok(decorator)
}

/// The `convert_class(cls)` closure `_simple_enum` returns.
fn simple_enum_decorator_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_simple_enum.<locals>.convert_class", &["self", "cls"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let cls = bound.take_or_none(1);
    let etype = interp.get_attr(&this, "etype")?;
    let boundary = interp.get_attr(&this, "boundary")?;
    let use_args = interp.get_attr(&this, "use_args")?;
    simple_enum_convert(interp, &etype, &boundary, &use_args, &cls)
}

/// Install `redirect = property(); redirect.member = member;
/// redirect.__set_name__(enum_class, name); setattr(enum_class, name, redirect)`.
fn install_redirect(
    interp: &mut Interpreter,
    enum_class: &Value,
    name: &Value,
    member: &Value,
) -> Result<()> {
    let redirect = new_property(interp)?;
    setattr(interp, &redirect, "member", member.clone())?;
    property_set_name_impl(interp, &redirect, enum_class, name.clone())?;
    let name = str_of(interp, name)?;
    setattr(interp, enum_class, &name, redirect)
}

/// `convert_class(cls)` of `_simple_enum(etype, boundary=..., use_args=...)`.
fn simple_enum_convert(
    interp: &mut Interpreter,
    etype: &Value,
    boundary: &Value,
    use_args: &Value,
    cls: &Value,
) -> Result<Value> {
    let cls_name = interp.get_attr(cls, "__name__")?;
    let cls_name_text = str_of(interp, &cls_name)?;
    let use_args = if use_args.is_none() {
        interp.get_attr(etype, "_use_args_")?
    } else {
        use_args.clone()
    };
    let use_args = truthy(interp, &use_args)?;
    let user_new = own_attr(cls, "__new__");
    let member_type = interp.get_attr(etype, "_member_type_")?;
    let new_member = match &user_new {
        Some(new) => interp.get_attr(new, "__func__")?,
        None => interp.get_attr(&member_type, "__new__")?,
    };
    let body = Value::dict(PyDict::default());
    let set = |interp: &mut Interpreter, name: &str, value: Value| {
        interp.dict_set_value(&body, Value::string(name), value)
    };
    if user_new.is_some() {
        set(interp, "__new_member__", new_member.clone())?;
    }
    set(interp, "_new_member_", new_member.clone())?;
    set(interp, "_use_args_", Value::bool_(use_args))?;
    let gnv = interp.get_attr(etype, "_generate_next_value_")?;
    set(interp, "_generate_next_value_", gnv.clone())?;
    let member_names = Value::list(Vec::new());
    set(interp, "_member_names_", member_names.clone())?;
    let member_map = Value::dict(PyDict::default());
    set(interp, "_member_map_", member_map.clone())?;
    let value2member_map = Value::dict(PyDict::default());
    set(interp, "_value2member_map_", value2member_map.clone())?;
    set(interp, "_unhashable_values_", Value::list(Vec::new()))?;
    set(interp, "_member_type_", member_type.clone())?;
    let value_repr = interp.get_attr(etype, "_value_repr_")?;
    set(interp, "_value_repr_", value_repr)?;
    let etype_is_flag = is_flag_class(etype);
    if etype_is_flag {
        let boundary = if truthy(interp, boundary)? {
            boundary.clone()
        } else {
            interp.get_attr(etype, "_boundary_")?
        };
        set(interp, "_boundary_", boundary)?;
        for name in ["_flag_mask_", "_all_bits_", "_singles_mask_", "_inverted_"] {
            set(interp, name, Value::none())?;
        }
        let flag = Value::py_class(flag_base().expect("etype is a Flag"));
        for name in [
            "__or__",
            "__xor__",
            "__and__",
            "__ror__",
            "__rxor__",
            "__rand__",
            "__invert__",
        ] {
            let method = interp.get_attr(&flag, name)?;
            set(interp, name, method)?;
        }
    }
    let mut attrs: Vec<(Value, Value)> = Vec::new();
    let entries: Vec<(String, Value)> = match class_rc(cls) {
        Some(class) => class
            .borrow()
            .attrs
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
        None => Vec::new(),
    };
    for (name, obj) in entries {
        if name == "__dict__" || name == "__weakref__" {
            continue;
        }
        if is_dunder(&name)
            || is_private(&cls_name_text, &name)
            || is_sunder(&name)
            || is_descriptor(interp, &obj)?
        {
            set(interp, &name, obj)?;
        } else {
            attrs.push((Value::string(name), obj));
        }
    }
    if own_attr(cls, "__doc__").is_none_or(|doc| doc.is_none()) {
        set(interp, "__doc__", Value::string("An enumeration."))?;
    }
    // double check that repr and friends are not the mixin's or various
    // things break (such as pickle); however, if the method is defined in the
    // Enum itself, don't replace it
    let metacls = type_of(etype);
    let enum_class = build_enum_class(
        interp,
        &metacls,
        cls_name.clone(),
        Value::tuple(vec![etype.clone()]),
        body.clone(),
        boundary.clone(),
        true,
        Vec::new(),
    )?;
    let object = object_class();
    for name in ["__repr__", "__str__", "__format__", "__reduce_ex__"] {
        if interp
            .dict_lookup_value(&body, &Value::string(name))?
            .is_some()
        {
            continue;
        }
        // check for mixin overrides before replacing
        let enum_method = interp.get_attr(etype, name)?;
        let found_method = mro_getattr(interp, &enum_class, name)?;
        let object_method = interp.get_attr(&object, name)?;
        let data_type_method = interp.get_attr(&member_type, name)?;
        if py_eq(interp, &found_method, &data_type_method)?
            || py_eq(interp, &found_method, &object_method)?
        {
            setattr(interp, &enum_class, name, enum_method)?;
        }
    }
    let mut gnv_last_values: Vec<Value> = Vec::new();
    let auto_class = state(|s| s.auto.clone());
    let is_auto = |value: &Value| {
        auto_class
            .as_ref()
            .is_some_and(|a| is_instance_of(value, a))
    };
    let create_member = |interp: &mut Interpreter, value: Value| -> Result<(Value, Value)> {
        if use_args {
            let items = tuple_items(&value).unwrap_or_else(|| vec![value.clone()]);
            let mut call_args = vec![enum_class.clone()];
            call_args.extend(items.iter().cloned());
            let member = call(interp, new_member.clone(), &call_args)?;
            Ok((member, items[0].clone()))
        } else {
            let member = call(
                interp,
                new_member.clone(),
                std::slice::from_ref(&enum_class),
            )?;
            Ok((member, value))
        }
    };
    if is_flag_class(&enum_class) {
        // Flag / IntFlag
        let mut single_bits = Value::int(0);
        let mut multi_bits = Value::int(0);
        for (name, value) in attrs {
            if is_auto(&value) {
                // `auto.value` reads the class attribute, which `auto` lacks
                return Err(attribute_error(
                    interp,
                    "type object 'auto' has no attribute 'value'".to_string(),
                ));
            }
            if contains(interp, &value2member_map, &value)? {
                // an alias to an existing member
                let member = getitem(interp, &value2member_map, &value)?;
                install_redirect(interp, &enum_class, &name, &member)?;
                dict_set(interp, &member_map, name, member)?;
            } else {
                // create the member
                let (member, value) = create_member(interp, value)?;
                if user_new.is_none() {
                    setattr(interp, &member, "_value_", value.clone())?;
                }
                setattr(interp, &member, "_name_", name.clone())?;
                setattr(interp, &member, "__objclass__", enum_class.clone())?;
                call_member_init(interp, &member, std::slice::from_ref(&value))?;
                install_redirect(interp, &enum_class, &name, &member)?;
                dict_set(interp, &member_map, name.clone(), member.clone())?;
                let sort_order = len_of(interp, &member_names)?;
                setattr(interp, &member, "_sort_order_", Value::int(sort_order))?;
                dict_set(interp, &value2member_map, value.clone(), member)?;
                if is_single_bit(interp, &value)? {
                    // not a multi-bit alias, record in _member_names_ and
                    // _flag_mask_
                    call_method(interp, &member_names, "append", &[name])?;
                    single_bits =
                        interp.eval_binary(single_bits, BinaryOp::BitOr, value.clone())?;
                } else {
                    multi_bits = interp.eval_binary(multi_bits, BinaryOp::BitOr, value.clone())?;
                }
                gnv_last_values.push(value);
            }
        }
        let flag_mask = interp.eval_binary(single_bits.clone(), BinaryOp::BitOr, multi_bits)?;
        setattr(interp, &enum_class, "_flag_mask_", flag_mask.clone())?;
        setattr(interp, &enum_class, "_singles_mask_", single_bits)?;
        let bit_length = call_method(interp, &flag_mask, "bit_length", &[])?;
        let all_bits = interp.eval_binary(Value::int(2), BinaryOp::Pow, bit_length)?;
        let all_bits = interp.eval_binary(all_bits, BinaryOp::Sub, Value::int(1))?;
        setattr(interp, &enum_class, "_all_bits_", all_bits)?;
        // set correct __iter__
        let mut member_list = Vec::new();
        for member in collect(interp, &enum_class)? {
            member_list.push(interp.get_attr(&member, "_value_")?);
        }
        let member_list = Value::list(member_list);
        let sorted = call(
            interp,
            Value::builtin_function("sorted"),
            std::slice::from_ref(&member_list),
        )?;
        if !py_eq(interp, &member_list, &sorted)? {
            let by_def = interp.get_attr(&enum_class, "_iter_member_by_def_")?;
            setattr(interp, &enum_class, "_iter_member_", by_def)?;
        }
    } else {
        // Enum / IntEnum / StrEnum
        for (name, mut value) in attrs {
            if is_auto(&value) {
                let current = interp.get_attr(&value, "value")?;
                if same(&current, &auto_null()) {
                    let count = len_of(interp, &member_names)?;
                    let generated = call(
                        interp,
                        gnv.clone(),
                        &[
                            name.clone(),
                            Value::int(1),
                            Value::int(count),
                            Value::list(gnv_last_values.clone()),
                        ],
                    )?;
                    setattr(interp, &value, "value", generated)?;
                }
                value = interp.get_attr(&value, "value")?;
            }
            if contains(interp, &value2member_map, &value)? {
                // an alias to an existing member
                let member = getitem(interp, &value2member_map, &value)?;
                install_redirect(interp, &enum_class, &name, &member)?;
                dict_set(interp, &member_map, name, member)?;
            } else {
                // create the member
                let (member, value) = create_member(interp, value)?;
                if user_new.is_none() {
                    setattr(interp, &member, "_value_", value.clone())?;
                }
                setattr(interp, &member, "_name_", name.clone())?;
                setattr(interp, &member, "__objclass__", enum_class.clone())?;
                call_member_init(interp, &member, std::slice::from_ref(&value))?;
                let sort_order = len_of(interp, &member_names)?;
                setattr(interp, &member, "_sort_order_", Value::int(sort_order))?;
                install_redirect(interp, &enum_class, &name, &member)?;
                dict_set(interp, &member_map, name.clone(), member.clone())?;
                dict_set(interp, &value2member_map, value.clone(), member)?;
                call_method(interp, &member_names, "append", &[name])?;
                gnv_last_values.push(value);
            }
        }
    }
    if interp
        .dict_lookup_value(&body, &Value::string("__new__"))?
        .is_some()
    {
        let new = interp.get_attr(&enum_class, "__new__")?;
        setattr(interp, &enum_class, "__new_member__", new)?;
    }
    let enum_ = Value::py_class(
        enum_base().ok_or_else(|| PyError::runtime("enum: Enum is not initialized".into()))?,
    );
    let enum_new = interp.get_attr(&enum_, "__new__")?;
    setattr(interp, &enum_class, "__new__", enum_new)?;
    Ok(enum_class)
}

// ── _test_simple_enum / _old_convert_ ────────────────────────────────────────

/// `callable(value) or isinstance(value, bltns.property)`.
fn is_callable_or_property(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let callable = call(
        interp,
        Value::builtin_function("callable"),
        std::slice::from_ref(value),
    )?;
    if truthy(interp, &callable)? {
        return Ok(true);
    }
    // `staticmethod` objects are callable since Python 3.10.
    if staticmethod_func(interp, value)?.is_some() {
        return Ok(true);
    }
    isinstance(interp, value, &builtin_type("property"))
}

/// The keys of `cls.__dict__`, in order.
fn class_dict_keys(interp: &mut Interpreter, cls: &Value) -> Result<Vec<Value>> {
    let dict = interp.get_attr(cls, "__dict__")?;
    let keys = call_method(interp, &dict, "keys", &[])?;
    collect(interp, &keys)
}

/// `_test_simple_enum(checked_enum, simple_enum)`: raise `TypeError` when an
/// enum built by `_simple_enum` differs from one built by subclassing.
fn test_simple_enum(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_test_simple_enum", &["checked_enum", "simple_enum"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let checked_enum = bound.take_or_none(0);
    let simple_enum = bound.take_or_none(1);
    let mut failed: Vec<String> = Vec::new();
    let checked_dict = interp.get_attr(&checked_enum, "__dict__")?;
    let simple_dict = interp.get_attr(&simple_enum, "__dict__")?;
    if !py_eq(interp, &checked_dict, &simple_dict)? {
        let checked_keys = class_dict_keys(interp, &checked_enum)?;
        let simple_keys = class_dict_keys(interp, &simple_enum)?;
        let checked_keys_list = Value::list(checked_keys.clone());
        let simple_keys_list = Value::list(simple_keys.clone());
        let checked_map = interp.get_attr(&checked_enum, "_member_map_")?;
        let simple_map = interp.get_attr(&simple_enum, "_member_map_")?;
        let mut member_names = Vec::new();
        for map in [&checked_map, &simple_map] {
            let keys = call_method(interp, map, "keys", &[])?;
            member_names.extend(collect(interp, &keys)?);
        }
        let member_names = call(interp, builtin_type("set"), &[Value::list(member_names)])?;
        let mut all_keys = checked_keys.clone();
        all_keys.extend(simple_keys.iter().cloned());
        let all_keys = call(interp, builtin_type("set"), &[Value::list(all_keys)])?;
        for key in collect(interp, &all_keys)? {
            let key_text = str_of(interp, &key)?;
            if matches!(
                key_text.as_str(),
                "__module__" | "_member_map_" | "_value2member_map_" | "__doc__"
            ) {
                // keys known to be different, or very long
                continue;
            } else if contains(interp, &member_names, &key)? {
                // members are checked below
                continue;
            } else if !contains(interp, &simple_keys_list, &key)? {
                failed.push(format!("missing key: {}", repr(interp, &key)?));
            } else if !contains(interp, &checked_keys_list, &key)? {
                failed.push(format!("extra key:   {}", repr(interp, &key)?));
            } else {
                let checked_value = getitem(interp, &checked_dict, &key)?;
                let simple_value = getitem(interp, &simple_dict, &key)?;
                if is_callable_or_property(interp, &checked_value)? {
                    continue;
                }
                if !py_eq(interp, &checked_value, &simple_value)? {
                    failed.push(format!(
                        "{}:\n         checked -> {}\n         simple  -> {}",
                        repr(interp, &key)?,
                        repr(interp, &checked_value)?,
                        repr(interp, &simple_value)?
                    ));
                }
            }
        }
        failed.sort();
        for name in collect(interp, &member_names)? {
            let mut failed_member: Vec<String> = Vec::new();
            if !contains(interp, &simple_keys_list, &name)? {
                failed.push(format!(
                    "missing member from simple enum: {}",
                    repr(interp, &name)?
                ));
            } else if !contains(interp, &checked_keys_list, &name)? {
                failed.push(format!(
                    "extra member in simple enum: {}",
                    repr(interp, &name)?
                ));
            } else {
                let checked_member = getitem(interp, &checked_enum, &name)?;
                let simple_member = getitem(interp, &simple_enum, &name)?;
                let checked_member_dict = interp.get_attr(&checked_member, "__dict__")?;
                let simple_member_dict = interp.get_attr(&simple_member, "__dict__")?;
                let checked_member_keys = Value::list(collect(interp, &checked_member_dict)?);
                let simple_member_keys = Value::list(collect(interp, &simple_member_dict)?);
                let mut keys = collect(interp, &checked_member_keys)?;
                keys.extend(collect(interp, &simple_member_keys)?);
                let keys = call(interp, builtin_type("set"), &[Value::list(keys)])?;
                for key in collect(interp, &keys)? {
                    let key_text = str_of(interp, &key)?;
                    if matches!(
                        key_text.as_str(),
                        "__module__" | "__objclass__" | "_inverted_"
                    ) {
                        // keys known to be different or absent
                        continue;
                    } else if !contains(interp, &simple_member_keys, &key)? {
                        failed_member.push(format!(
                            "missing key {} not in the simple enum member {}",
                            repr(interp, &key)?,
                            repr(interp, &name)?
                        ));
                    } else if !contains(interp, &checked_member_keys, &key)? {
                        failed_member.push(format!(
                            "extra key {} in simple enum member {}",
                            repr(interp, &key)?,
                            repr(interp, &name)?
                        ));
                    } else {
                        let checked_value = getitem(interp, &checked_member_dict, &key)?;
                        let simple_value = getitem(interp, &simple_member_dict, &key)?;
                        if !py_eq(interp, &checked_value, &simple_value)? {
                            failed_member.push(format!(
                                "{}:\n         checked member -> {}\n         simple member  -> {}",
                                repr(interp, &key)?,
                                repr(interp, &checked_value)?,
                                repr(interp, &simple_value)?
                            ));
                        }
                    }
                }
            }
            if !failed_member.is_empty() {
                failed.push(format!(
                    "{} member mismatch:\n      {}",
                    repr(interp, &name)?,
                    failed_member.join("\n      ")
                ));
            }
        }
        for method in [
            "__str__",
            "__repr__",
            "__reduce_ex__",
            "__format__",
            "__getnewargs_ex__",
            "__getnewargs__",
            "__reduce_ex__",
            "__reduce__",
        ] {
            let key = Value::string(method);
            let in_simple = contains(interp, &simple_keys_list, &key)?;
            let in_checked = contains(interp, &checked_keys_list, &key)?;
            if in_simple && in_checked {
                // cannot compare functions, and it exists in both, so we're
                // good
                continue;
            } else if !in_simple && !in_checked {
                // method is inherited -- check it out
                let mut checked_method = getattr_or(interp, &checked_enum, method, Value::none())?;
                let mut simple_method = getattr_or(interp, &simple_enum, method, Value::none())?;
                if hasattr(interp, &checked_method, "__func__")? {
                    checked_method = interp.get_attr(&checked_method, "__func__")?;
                    simple_method = interp.get_attr(&simple_method, "__func__")?;
                }
                if !py_eq(interp, &checked_method, &simple_method)? {
                    let checked_text = format!("checked -> {}", repr(interp, &checked_method)?);
                    failed.push(format!(
                        "{}:  {checked_text:<30} simple -> {}",
                        repr(interp, &key)?,
                        repr(interp, &simple_method)?
                    ));
                }
            }
        }
    }
    if !failed.is_empty() {
        let message = format!("enum mismatch:\n   {}", failed.join("\n   "));
        return Err(type_error(interp, message));
    }
    Ok(Value::none())
}

/// `_old_convert_(etype, name, module, filter, source=None, *, boundary=None)`.
fn old_convert(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        kwonly: &["boundary"],
        ..sig(
            "_old_convert_",
            &["etype", "name", "module", "filter", "source"],
            1,
        )
    };
    let mut bound = bind(interp, &SIG, args)?;
    let etype = bound.take_or_none(0);
    let name = bound.take_or_none(1);
    let module = bound.take_or_none(2);
    let filter = bound.take_or_none(3);
    let source = bound.take_or_none(4);
    let boundary = bound.take_or_none(5);
    let module_obj = sys_module(interp, &module)?;
    let module_globals = interp.get_attr(&module_obj, "__dict__")?;
    let source = if truthy(interp, &source)? {
        interp.get_attr(&source, "__dict__")?
    } else {
        module_globals
    };
    let mut members = Vec::new();
    for (key, value) in dict_items(interp, &source)? {
        let keep = call(interp, filter.clone(), std::slice::from_ref(&key))?;
        if truthy(interp, &keep)? {
            members.push((key, value));
        }
    }
    let members = sort_members(interp, members)?;
    let members = Value::list(
        members
            .into_iter()
            .map(|(key, value)| Value::tuple(vec![key, value]))
            .collect(),
    );
    let boundary = if truthy(interp, &boundary)? {
        boundary
    } else {
        boundary_value(|s| s.keep.clone())
    };
    call_args(
        interp,
        etype,
        &[
            pos(name),
            pos(members),
            kw("module", module),
            kw("boundary", boundary),
        ],
    )
}

/// `_dedent(text)`: like `textwrap.dedent`, by the first line's indent.
fn dedent(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_dedent", &["text"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let text = bound.take_or_none(0);
    let text = str_of(interp, &text)?;
    let lines: Vec<&str> = text.split('\n').collect();
    let first: Vec<char> = lines[0].chars().collect();
    if first.is_empty() {
        return Err(PyError::named(
            "UnboundLocalError",
            "cannot access local variable 'i' where it is not associated with a value",
        ));
    }
    let i = first
        .iter()
        .position(|ch| *ch != ' ')
        .unwrap_or(first.len() - 1);
    let dedented: Vec<String> = lines
        .iter()
        .map(|line| line.chars().skip(i).collect())
        .collect();
    Ok(Value::string(dedented.join("\n")))
}

// ── exposed predicates ───────────────────────────────────────────────────────

/// The text of a `str` argument of the name predicates.
fn name_arg(interp: &mut Interpreter, value: &Value) -> Result<String> {
    match text_of(value) {
        Some(text) => Ok(text),
        None => {
            let type_name = value_type_name_str(value).into_owned();
            Err(type_error(
                interp,
                format!("object of type '{type_name}' has no len()"),
            ))
        }
    }
}

fn is_descriptor_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_is_descriptor", &["obj"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let obj = bound.take_or_none(0);
    Ok(Value::bool_(is_descriptor(interp, &obj)?))
}

fn is_dunder_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_is_dunder", &["name"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let name = bound.take_or_none(0);
    let name = name_arg(interp, &name)?;
    Ok(Value::bool_(is_dunder(&name)))
}

fn is_sunder_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_is_sunder", &["name"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let name = bound.take_or_none(0);
    let name = name_arg(interp, &name)?;
    Ok(Value::bool_(is_sunder(&name)))
}

fn is_internal_class_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_is_internal_class", &["cls_name", "obj"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls_name = bound.take_or_none(0);
    let obj = bound.take_or_none(1);
    let cls_name = str_of(interp, &cls_name)?;
    Ok(Value::bool_(is_internal_class(interp, &cls_name, &obj)?))
}

fn is_private_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_is_private", &["cls_name", "name"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls_name = bound.take_or_none(0);
    let name = bound.take_or_none(1);
    let cls_name = str_of(interp, &cls_name)?;
    let name = name_arg(interp, &name)?;
    Ok(Value::bool_(is_private(&cls_name, &name)))
}
