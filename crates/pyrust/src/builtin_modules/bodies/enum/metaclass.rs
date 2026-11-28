// `EnumType` (`EnumMeta`): the metaclass that turns class-body assignments
// into members (`__prepare__` / `__new__`), looks members up by value or
// creates enums functionally (`__call__` / `_create_` / `_convert_`), and
// implements the class-level container protocol.

/// Registry name of `EnumType.__new__`; identifies the defining class when the
/// method chains to the next `__new__` in the metaclass MRO.
const ENUM_TYPE_NEW_FN: &str = "enum.EnumType.__new__";

/// `super().__new__` as seen from `EnumType.__new__` for metaclass `metacls`.
fn super_meta_new(interp: &mut Interpreter, metacls: &Value) -> Result<Value> {
    let Some(metaclass) = class_rc(metacls) else {
        return Ok(Value::builtin_function("type.__new__"));
    };
    let defining_class = c3_linearize_classes(&metaclass).into_iter().find(|class| {
        matches!(
            class.borrow().attrs.get("__new__").map(Value::kind),
            Some(ValueKind::BuiltinFunction(name)) if name == ENUM_TYPE_NEW_FN
        )
    });
    match defining_class {
        Some(defining_class) => interp.get_attr(
            &Value::super_proxy_class(defining_class, Rc::clone(&metaclass)),
            "__new__",
        ),
        None => Ok(Value::builtin_function("type.__new__")),
    }
}

/// `metacls.<name>(*args)`, resolved on the metaclass like CPython's
/// `metacls._get_mixins_(...)` so a subclass of `EnumType` may override it.
fn meta_call(
    interp: &mut Interpreter,
    metacls: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    call_method(interp, metacls, name, args)
}

/// `EnumType.__prepare__(metacls, cls, bases, **kwds)`.
fn enum_type_prepare(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        var_kw: true,
        ..sig("EnumType.__prepare__", &["metacls", "cls", "bases"], 0)
    };
    let mut bound = bind(interp, &SIG, args)?;
    let metacls = bound.take_or_none(0);
    let cls = bound.take_or_none(1);
    let bases = bound.take_or_none(2);
    // check that previous enum members do not exist
    meta_call(
        interp,
        &metacls,
        "_check_for_existing_members_",
        &[cls.clone(), bases.clone()],
    )?;
    // create the namespace dict
    let enum_dict = new_enum_dict()?;
    setattr(interp, &enum_dict, "_cls_name", cls.clone())?;
    // inherit previous flags and _generate_next_value_ function
    let mixins = meta_call(interp, &metacls, "_get_mixins_", &[cls, bases])?;
    let [_member_type, first_enum] = unpack2(interp, &mixins)?;
    if !first_enum.is_none() {
        let gnv = getattr_or(interp, &first_enum, "_generate_next_value_", Value::none())?;
        enum_dict_setitem(
            interp,
            &enum_dict,
            Value::string("_generate_next_value_"),
            gnv,
        )?;
    }
    Ok(enum_dict)
}

/// Unpack a 2-item iterable.
fn unpack2(interp: &mut Interpreter, value: &Value) -> Result<[Value; 2]> {
    let items = collect(interp, value)?;
    <[Value; 2]>::try_from(items).map_err(|items| {
        PyError::named(
            "ValueError",
            if items.len() < 2 {
                format!(
                    "not enough values to unpack (expected 2, got {})",
                    items.len()
                )
            } else {
                "too many values to unpack (expected 2)".to_string()
            },
        )
    })
}

/// Unpack a 3-item iterable.
fn unpack3(interp: &mut Interpreter, value: &Value) -> Result<[Value; 3]> {
    let items = collect(interp, value)?;
    <[Value; 3]>::try_from(items).map_err(|items| {
        PyError::named(
            "ValueError",
            if items.len() < 3 {
                format!(
                    "not enough values to unpack (expected 3, got {})",
                    items.len()
                )
            } else {
                "too many values to unpack (expected 3)".to_string()
            },
        )
    })
}

/// `EnumType.__new__(metacls, cls, bases, classdict, *, boundary=None,
/// _simple=False, **kwds)`.
fn enum_type_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        kwonly: &["boundary", "_simple"],
        var_kw: true,
        ..sig(
            "EnumType.__new__",
            &["metacls", "cls", "bases", "classdict"],
            0,
        )
    };
    let mut bound = bind(interp, &SIG, args)?;
    let metacls = bound.take_or_none(0);
    let cls = bound.take_or_none(1);
    let bases = bound.take_or_none(2);
    let classdict = bound.take_or_none(3);
    let boundary = bound.take_or_none(4);
    let simple = bound.take_or(5, || Value::bool_(false));
    let kwds = std::mem::take(&mut bound.var_kw);
    let simple = truthy(interp, &simple)?;
    build_enum_class(
        interp, &metacls, cls, bases, classdict, boundary, simple, kwds,
    )
}

/// The body of `EnumType.__new__`.
#[allow(clippy::too_many_arguments)]
fn build_enum_class(
    interp: &mut Interpreter,
    metacls: &Value,
    cls: Value,
    bases: Value,
    classdict: Value,
    boundary: Value,
    simple: bool,
    kwds: Vec<(String, Value)>,
) -> Result<Value> {
    let mut super_args: Vec<ExpandedCallArg> = Vec::with_capacity(4 + kwds.len());
    let super_new = super_meta_new(interp, metacls)?;
    // an Enum class is final once enumeration items have been defined; it
    // cannot be mixed with other types (int, float, etc.) if it has an
    // inherited __new__ unless a new __new__ is defined (or the resulting
    // class will fail).
    if simple {
        super_args.extend([pos(metacls.clone()), pos(cls), pos(bases), pos(classdict)]);
        super_args.extend(kwds.into_iter().map(|(name, value)| kw(&name, value)));
        return call_args(interp, super_new, &super_args);
    }
    let cls_name = str_of(interp, &cls)?;
    // remove any keys listed in _ignore_
    let ignore = call_method(
        interp,
        &classdict,
        "setdefault",
        &[Value::string("_ignore_"), Value::list(Vec::new())],
    )?;
    call_method(interp, &ignore, "append", &[Value::string("_ignore_")])?;
    let ignore = getitem(interp, &classdict, &Value::string("_ignore_"))?;
    for key in collect(interp, &ignore)? {
        call_method(interp, &classdict, "pop", &[key, Value::none()])?;
    }
    // grab member names
    let member_names_dict = interp.get_attr(&classdict, "_member_names")?;
    let member_names = collect(interp, &member_names_dict)?;
    // check for illegal enum names (any others?)
    let mut invalid = Vec::new();
    for name in &member_names {
        let text = str_of(interp, name)?;
        if (text == "mro" || text.is_empty()) && !invalid.contains(&text) {
            invalid.push(text);
        }
    }
    if !invalid.is_empty() {
        let mut reprs = Vec::new();
        for name in &invalid {
            reprs.push(repr(interp, &Value::string(name.as_str()))?);
        }
        return Err(value_error(
            interp,
            format!("invalid enum member name(s) {}", reprs.join(",")),
        ));
    }
    // adjust the sunders
    let order = call_method(
        interp,
        &classdict,
        "pop",
        &[Value::string("_order_"), Value::none()],
    )?;
    let mut gnv = call_method(
        interp,
        &classdict,
        "get",
        &[Value::string("_generate_next_value_")],
    )?;
    if !gnv.is_none() && !type_of(&gnv).is_identical_to(&builtin_type("staticmethod")) {
        gnv = staticmethod(interp, gnv)?;
    }
    // convert to normal dict
    let items = call_method(interp, &classdict, "items", &[])?;
    let classdict = call(interp, builtin_type("dict"), &[items])?;
    let ns = classdict.clone();
    let set = |interp: &mut Interpreter, name: &str, value: Value| {
        interp.dict_set_value(&ns, Value::string(name), value)
    };
    if !gnv.is_none() {
        set(interp, "_generate_next_value_", gnv)?;
    }
    // data type of member and the controlling Enum class
    let mixins = meta_call(
        interp,
        metacls,
        "_get_mixins_",
        &[cls.clone(), bases.clone()],
    )?;
    let [member_type, first_enum] = unpack2(interp, &mixins)?;
    let found = meta_call(
        interp,
        metacls,
        "_find_new_",
        &[classdict.clone(), member_type.clone(), first_enum.clone()],
    )?;
    let [new_member, save_new, use_args] = unpack3(interp, &found)?;
    set(interp, "_new_member_", new_member.clone())?;
    set(interp, "_use_args_", use_args)?;
    // convert future enum members into temporary _proto_members
    let proto = proto_member_class()?;
    for name in &member_names {
        let value = getitem(interp, &classdict, name)?;
        let quasi = call(interp, Value::py_class(Rc::clone(&proto)), &[value])?;
        interp.dict_set_value(&classdict, name.clone(), quasi)?;
    }
    // house-keeping structures
    set(interp, "_member_names_", Value::list(Vec::new()))?;
    set(interp, "_member_map_", Value::dict(PyDict::default()))?;
    set(interp, "_value2member_map_", Value::dict(PyDict::default()))?;
    set(interp, "_unhashable_values_", Value::list(Vec::new()))?;
    set(interp, "_member_type_", member_type.clone())?;
    // now set the __repr__ for the value
    let value_repr = meta_call(
        interp,
        metacls,
        "_find_data_repr_",
        &[cls.clone(), bases.clone()],
    )?;
    set(interp, "_value_repr_", value_repr)?;
    // Flag structures (will be removed if final class is not a Flag
    let boundary = if truthy(interp, &boundary)? {
        boundary
    } else {
        getattr_or(interp, &first_enum, "_boundary_", Value::none())?
    };
    set(interp, "_boundary_", boundary)?;
    set(interp, "_flag_mask_", Value::int(0))?;
    set(interp, "_singles_mask_", Value::int(0))?;
    set(interp, "_all_bits_", Value::int(0))?;
    set(interp, "_inverted_", Value::none())?;

    super_args.extend([
        pos(metacls.clone()),
        pos(cls.clone()),
        pos(bases.clone()),
        pos(classdict.clone()),
    ]);
    super_args.extend(kwds.into_iter().map(|(name, value)| kw(&name, value)));
    let enum_class = match call_args(interp, super_new, &super_args) {
        Ok(enum_class) => enum_class,
        // since 3.12 the line "Error calling __set_name__ on '_proto_member'
        // instance ..." is tacked on to the error instead of raising a
        // RuntimeError; recreate the exception to discard it
        Err(error) => return Err(recreate_exception(interp, error)?),
    };
    // update classdict with any changes made by __init_subclass__
    if let Some(class) = class_rc(&enum_class) {
        let entries: Vec<(String, Value)> = class
            .borrow()
            .attrs
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        for (name, value) in entries {
            interp.dict_set_value(&classdict, Value::string(name), value)?;
        }
    }
    let in_classdict = |interp: &mut Interpreter, name: &str| -> Result<bool> {
        Ok(interp
            .dict_lookup_value(&classdict, &Value::string(name))?
            .is_some())
    };
    // double check that repr and friends are not the mixin's or various
    // things break (such as pickle); however, if the method is defined in the
    // Enum itself, don't replace it
    //
    // Also, special handling for ReprEnum
    let object = object_class();
    if let Some(repr_enum) = repr_enum_base()
        && collect(interp, &bases)?
            .iter()
            .any(|base| same(base, &Value::py_class(Rc::clone(&repr_enum))))
    {
        if same(&member_type, &object) {
            return Err(type_error(
                interp,
                "ReprEnum subclasses must be mixed with a data type (i.e. int, str, float, etc.)"
                    .to_string(),
            ));
        }
        if !in_classdict(interp, "__format__")? {
            let method = interp.get_attr(&member_type, "__format__")?;
            setattr(interp, &enum_class, "__format__", method)?;
            let method = interp.get_attr(&enum_class, "__format__")?;
            interp.dict_set_value(&classdict, Value::string("__format__"), method)?;
        }
        if !in_classdict(interp, "__str__")? {
            let mut method = interp.get_attr(&member_type, "__str__")?;
            let object_str = interp.get_attr(&object, "__str__")?;
            if same(&method, &object_str) || py_eq(interp, &method, &object_str)? {
                // if member_type does not define __str__, object.__str__ will
                // use its __repr__ instead, so we'll also use its __repr__
                method = interp.get_attr(&member_type, "__repr__")?;
            }
            setattr(interp, &enum_class, "__str__", method)?;
            let method = interp.get_attr(&enum_class, "__str__")?;
            interp.dict_set_value(&classdict, Value::string("__str__"), method)?;
        }
    }
    for name in ["__repr__", "__str__", "__format__", "__reduce_ex__"] {
        if in_classdict(interp, name)? {
            continue;
        }
        // check for mixin overrides before replacing
        let enum_method = interp.get_attr(&first_enum, name)?;
        let found_method = mro_getattr(interp, &enum_class, name)?;
        let object_method = interp.get_attr(&object, name)?;
        let data_type_method = interp.get_attr(&member_type, name)?;
        if py_eq(interp, &found_method, &data_type_method)?
            || py_eq(interp, &found_method, &object_method)?
        {
            setattr(interp, &enum_class, name, enum_method)?;
        }
    }
    // for Flag, add __or__, __and__, __xor__, and __invert__
    if let Some(flag) = flag_base()
        && is_subclass_of(&enum_class, &flag)
    {
        let flag_value = Value::py_class(flag);
        for name in [
            "__or__",
            "__and__",
            "__xor__",
            "__ror__",
            "__rand__",
            "__rxor__",
            "__invert__",
        ] {
            if !in_classdict(interp, name)? {
                let enum_method = interp.get_attr(&flag_value, name)?;
                setattr(interp, &enum_class, name, enum_method.clone())?;
                interp.dict_set_value(&classdict, Value::string(name), enum_method)?;
            }
        }
    }
    // replace any other __new__ with our own (as long as Enum is not None,
    // anyway) -- again, this is to support pickle
    if let Some(enum_) = enum_base() {
        // if the user defined their own __new__, save it before it gets
        // clobbered in case they subclass later
        if truthy(interp, &save_new)? {
            setattr(interp, &enum_class, "__new_member__", new_member)?;
        }
        let enum_new = interp.get_attr(&Value::py_class(enum_), "__new__")?;
        setattr(interp, &enum_class, "__new__", enum_new)?;
    }
    // py3 support for definition order (helps keep py2/py3 code in sync)
    //
    // _order_ checking is spread out into three/four steps
    // - if enum_class is a Flag:
    //   - remove any non-single-bit flags from _order_
    // - remove any aliases from _order_
    // - check that _order_ and _member_names_ match
    //
    // step 1: ensure we have a list
    let mut order: Option<Vec<Value>> = if order.is_none() {
        None
    } else if is_str(&order) {
        let text = str_of(interp, &order)?;
        Some(split_names(&text).into_iter().map(Value::string).collect())
    } else {
        Some(collect(interp, &order)?)
    };
    // remove Flag structures if final class is not a Flag
    let flag = flag_base();
    let is_flag = flag
        .as_ref()
        .is_some_and(|flag| is_subclass_of(&enum_class, flag));
    if (flag.is_none() && cls_name != "Flag") || (flag.is_some() && !is_flag) {
        for name in [
            "_boundary_",
            "_flag_mask_",
            "_singles_mask_",
            "_all_bits_",
            "_inverted_",
        ] {
            delattr(interp, &enum_class, name)?;
        }
    } else if is_flag {
        // set correct __iter__
        let mut member_list = Vec::new();
        let members = collect(interp, &enum_class)?;
        for member in members {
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
        if let Some(items) = order.take() {
            // _order_ step 2: remove any items from _order_ that are not
            // single-bit
            let member_map = class_value(interp, &enum_class, "_member_map_")?;
            let mut kept = Vec::new();
            for o in items {
                if !contains(interp, &member_map, &o)? {
                    kept.push(o);
                    continue;
                }
                let member = getitem(interp, &enum_class, &o)?;
                let value = interp.get_attr(&member, "_value_")?;
                if is_single_bit(interp, &value)? {
                    kept.push(o);
                }
            }
            order = Some(kept);
        }
    }
    if let Some(items) = order
        && !items.is_empty()
    {
        // _order_ step 3: remove aliases from _order_
        let member_map = class_value(interp, &enum_class, "_member_map_")?;
        let member_names = class_value(interp, &enum_class, "_member_names_")?;
        let mut kept = Vec::new();
        for o in items {
            if !contains(interp, &member_map, &o)? || contains(interp, &member_names, &o)? {
                kept.push(o);
            }
        }
        // _order_ step 4: verify that _order_ and _member_names_ match
        let kept = Value::list(kept);
        if !py_eq(interp, &kept, &member_names)? {
            let message = format!(
                "member order does not match _order_:\n  {}\n  {}",
                repr(interp, &member_names)?,
                repr(interp, &kept)?
            );
            return Err(type_error(interp, message));
        }
    }
    Ok(enum_class)
}

/// `exc = type(e)(str(e)); exc.__cause__ = e.__cause__; exc.__context__ =
/// e.__context__`.
fn recreate_exception(interp: &mut Interpreter, error: PyError) -> Result<PyError> {
    let original = interp.materialize_pyerror(error)?;
    let text = str_of(interp, &original)?;
    let exc = call(interp, type_of(&original), &[Value::string(text)])?;
    let cause = getattr_or(interp, &original, "__cause__", Value::none())?;
    setattr(interp, &exc, "__cause__", cause)?;
    let context = getattr_or(interp, &original, "__context__", Value::none())?;
    setattr(interp, &exc, "__context__", context)?;
    Ok(PyError::raised(exc))
}

/// `EnumType.__bool__(cls)`: classes/types should always be True.
fn enum_type_bool(_interp: &mut Interpreter, _args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(Value::bool_(true))
}

/// `EnumType.__call__(cls, value, names=_not_given, *values, module=None,
/// qualname=None, type=None, start=1, boundary=None)`.
fn enum_type_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    // Fast path: `Color(value)` on an enum with members.
    if let [cls_arg, value_arg] = args
        && cls_arg.name.is_none()
        && value_arg.name.is_none()
    {
        let cls = &cls_arg.value;
        let member_map = class_value(interp, cls, "_member_map_")?;
        if truthy(interp, &member_map)? {
            return call_enum_new(interp, cls, value_arg.value.clone());
        }
    }
    const SIG: Sig = Sig {
        var_pos: true,
        kwonly: &["module", "qualname", "type", "start", "boundary"],
        ..sig("EnumType.__call__", &["cls", "value", "names"], 1)
    };
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let value = bound.take_or_none(1);
    let names = bound.take(2);
    let values = std::mem::take(&mut bound.var_pos);
    let module = bound.take_or_none(3);
    let qualname = bound.take_or_none(4);
    let type_ = bound.take_or_none(5);
    let start = bound.take_or(6, || Value::int(1));
    let boundary = bound.take_or_none(7);
    let names = names.filter(|names| !same(names, &not_given()));
    let member_map = class_value(interp, &cls, "_member_map_")?;
    if truthy(interp, &member_map)? {
        // simple value lookup if members exist
        let value = match names {
            Some(names) => {
                let mut items = vec![value, names];
                items.extend(values);
                Value::tuple(items)
            }
            None => value,
        };
        return call_enum_new(interp, &cls, value);
    }
    // otherwise, functional API: we're creating a new Enum type
    if names.is_none() && type_.is_none() {
        // no body? no data-type? possibly wrong usage
        let cls_text = str_of(interp, &cls)?;
        return Err(type_error(
            interp,
            format!(
                "{cls_text} has no members; specify `names=()` if you meant to create a new, empty, enum"
            ),
        ));
    }
    let create = interp.get_attr(&cls, "_create_")?;
    call_args(
        interp,
        create,
        &[
            kw("class_name", value),
            kw("names", names.unwrap_or_else(Value::none)),
            kw("module", module),
            kw("qualname", qualname),
            kw("type", type_),
            kw("start", start),
            kw("boundary", boundary),
        ],
    )
}

/// `cls.__new__(cls, value)`, running `Enum.__new__` natively when that is
/// what `cls.__new__` resolves to.
fn call_enum_new(interp: &mut Interpreter, cls: &Value, value: Value) -> Result<Value> {
    if let Some(class) = class_rc(cls)
        && let Some(new) = lookup_class_attr(&class, "__new__")
        && matches!(new.kind(), ValueKind::BuiltinFunction(name) if name == ENUM_NEW_FN)
    {
        return enum_new_impl(interp, cls, value);
    }
    let new = interp.get_attr(cls, "__new__")?;
    call(interp, new, &[cls.clone(), value])
}

/// `EnumType.__contains__(cls, value)`.
fn enum_type_contains(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__contains__", &["cls", "value"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let value = bound.take_or_none(1);
    if isinstance(interp, &value, &cls)? {
        return Ok(Value::bool_(true));
    }
    let value2member = class_value(interp, &cls, "_value2member_map_")?;
    if contains(interp, &value2member, &value)? {
        return Ok(Value::bool_(true));
    }
    let unhashable = class_value(interp, &cls, "_unhashable_values_")?;
    Ok(Value::bool_(contains(interp, &unhashable, &value)?))
}

/// `EnumType.__delattr__(cls, attr)`: nicer error message when someone tries
/// to delete a member (see issue19025).
fn enum_type_delattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__delattr__", &["cls", "attr"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let attr = bound.take_or_none(1);
    let member_map = class_value(interp, &cls, "_member_map_")?;
    if contains(interp, &member_map, &attr)? {
        let cls_name = Value::string(class_name(interp, &cls)?);
        let message = format!(
            "{} cannot delete member {}.",
            repr(interp, &cls_name)?,
            repr(interp, &attr)?
        );
        return Err(attribute_error(interp, message));
    }
    let name = str_of(interp, &attr)?;
    match class_rc(&cls) {
        Some(class) => interp.delete_attr_class_raw(&class, &name)?,
        None => delattr(interp, &cls, &name)?,
    }
    Ok(Value::none())
}

/// `EnumType.__setattr__(cls, name, value)`: block attempts to reassign Enum
/// members.
fn enum_type_setattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__setattr__", &["cls", "name", "value"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let name = bound.take_or_none(1);
    let value = bound.take_or_none(2);
    // `cls.__dict__.get('_member_map_', {})`: the class's own map only.
    if let Some(member_map) = own_attr(&cls, "_member_map_")
        && contains(interp, &member_map, &name)?
    {
        let message = format!("cannot reassign member {}", repr(interp, &name)?);
        return Err(attribute_error(interp, message));
    }
    let name = str_of(interp, &name)?;
    match class_rc(&cls) {
        Some(class) => interp.assign_attr_class_raw(&class, &name, value)?,
        None => setattr(interp, &cls, &name, value)?,
    }
    Ok(Value::none())
}

/// `EnumType.__dir__(cls)`.
fn enum_type_dir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__dir__", &["cls"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let mut interesting: Vec<String> = [
        "__class__",
        "__contains__",
        "__doc__",
        "__getitem__",
        "__iter__",
        "__len__",
        "__members__",
        "__module__",
        "__name__",
        "__qualname__",
    ]
    .iter()
    .map(|name| (*name).to_string())
    .collect();
    let member_names = class_value(interp, &cls, "_member_names_")?;
    interesting.extend(strings_of(interp, &member_names)?);
    let new_member = interp.get_attr(&cls, "_new_member_")?;
    let object_new = interp.get_attr(&object_class(), "__new__")?;
    if !same(&new_member, &object_new) {
        interesting.push("__new__".to_string());
    }
    // `cls.__init_subclass__ is not object.__init_subclass__` compares two
    // freshly bound methods, which are never the same object.
    interesting.push("__init_subclass__".to_string());
    let member_type = class_value(interp, &cls, "_member_type_")?;
    if !same(&member_type, &object_class()) {
        // return whatever mixed-in data type has
        let names = call(interp, Value::builtin_function("dir"), &[member_type])?;
        interesting.extend(strings_of(interp, &names)?);
    }
    interesting.sort();
    interesting.dedup();
    Ok(str_list(&interesting))
}

/// `EnumType.__getitem__(cls, name)`: the member matching `name`.
fn enum_type_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__getitem__", &["cls", "name"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let name = bound.take_or_none(1);
    let member_map = class_value(interp, &cls, "_member_map_")?;
    getitem(interp, &member_map, &name)
}

/// `(cls._member_map_[name] for name in names)` — the lazy step of
/// `EnumType.__iter__` / `__reversed__`.
struct MemberGen {
    cls: Value,
    names: Value,
}

impl GenBody for MemberGen {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        let Some(name) = next_item(interp, &self.names)? else {
            return Ok(None);
        };
        let member_map = class_value(interp, &self.cls, "_member_map_")?;
        getitem(interp, &member_map, &name).map(Some)
    }
}

/// `next(it)`, mapping exhaustion to `None`.
fn next_item(interp: &mut Interpreter, iterator: &Value) -> Result<Option<Value>> {
    match interp.call_next(iterator, None) {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_stop_iteration_error(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// `EnumType.__iter__(cls)`: members in definition order.
fn enum_type_iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__iter__", &["cls"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let member_names = class_value(interp, &cls, "_member_names_")?;
    let names = make_iterator(interp, &member_names)?;
    Ok(generator(MemberGen { cls, names }))
}

/// `EnumType.__reversed__(cls)`: members in reverse definition order.
fn enum_type_reversed(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__reversed__", &["cls"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let member_names = class_value(interp, &cls, "_member_names_")?;
    let names = call(interp, Value::builtin_function("reversed"), &[member_names])?;
    Ok(generator(MemberGen { cls, names }))
}

/// `EnumType.__len__(cls)`: the number of members (no aliases).
fn enum_type_len(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__len__", &["cls"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let member_names = class_value(interp, &cls, "_member_names_")?;
    Ok(Value::int(len_of(interp, &member_names)?))
}

/// `EnumType.__members__` (a property): a read-only view of `_member_map_`.
fn enum_type_members(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__members__", &["cls"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let member_map = class_value(interp, &cls, "_member_map_")?;
    mapping_proxy(interp, member_map)
}

/// `EnumType.__repr__(cls)`.
fn enum_type_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType.__repr__", &["cls"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let kind = if is_flag_class(&cls) { "flag" } else { "enum" };
    let name = interp.get_attr(&cls, "__name__")?;
    Ok(Value::string(format!("<{kind} {}>", repr(interp, &name)?)))
}

/// `EnumType._create_(cls, class_name, names, *, module=None, qualname=None,
/// type=None, start=1, boundary=None)`: convenience method to create a new
/// Enum class.
fn enum_type_create(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        kwonly: &["module", "qualname", "type", "start", "boundary"],
        ..sig("EnumType._create_", &["cls", "class_name", "names"], 0)
    };
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let class_name = bound.take_or_none(1);
    let mut names = bound.take_or_none(2);
    let mut module = bound.take_or_none(3);
    let qualname = bound.take_or_none(4);
    let type_ = bound.take_or_none(5);
    let start = bound.take_or(6, || Value::int(1));
    let boundary = bound.take_or_none(7);

    let metacls = interp.get_attr(&cls, "__class__")?;
    let bases = if type_.is_none() {
        Value::tuple(vec![cls.clone()])
    } else {
        Value::tuple(vec![type_, cls.clone()])
    };
    // `cls._get_mixins_(...)`: the classmethod binds to `type(cls)`, so look
    // it up on the metaclass directly.
    let mixins = meta_call(
        interp,
        &metacls,
        "_get_mixins_",
        &[class_name.clone(), bases.clone()],
    )?;
    let [_, first_enum] = unpack2(interp, &mixins)?;
    let classdict = meta_call(
        interp,
        &metacls,
        "__prepare__",
        &[class_name.clone(), bases.clone()],
    )?;

    // special processing needed for names?
    if is_str(&names) {
        let text = str_of(interp, &names)?;
        names = str_list(&split_names(&text));
    }
    let is_sequence = names.as_tuple().is_some()
        || names.as_list().is_some()
        || tuple_items(&names).is_some()
        || isinstance(interp, &names, &builtin_type("list"))?;
    if is_sequence && truthy(interp, &names)? {
        let first = getitem(interp, &names, &Value::int(0))?;
        if is_str(&first) {
            let original_names = collect(interp, &names)?;
            let mut pairs = Vec::with_capacity(original_names.len());
            let mut last_values: Vec<Value> = Vec::new();
            let gnv = interp.get_attr(&first_enum, "_generate_next_value_")?;
            for (count, name) in original_names.into_iter().enumerate() {
                let value = call(
                    interp,
                    gnv.clone(),
                    &[
                        name.clone(),
                        start.clone(),
                        Value::int(count as i64),
                        Value::list(last_values.clone()),
                    ],
                )?;
                last_values.push(value.clone());
                pairs.push(Value::tuple(vec![name, value]));
            }
            names = Value::list(pairs);
        }
    }
    if names.is_none() {
        names = Value::tuple(Vec::new());
    }

    // Here, names is either an iterable of (name, value) or a mapping.
    for item in collect(interp, &names)? {
        let (member_name, member_value) = if is_str(&item) {
            let value = getitem(interp, &names, &item)?;
            (item, value)
        } else {
            let [name, value] = unpack2(interp, &item)?;
            (name, value)
        };
        setitem(interp, &classdict, &member_name, &member_value)?;
    }

    if module.is_none() {
        module = interp
            .defining_module_name()
            .map(|name| Value::string(name.as_str()))
            .unwrap_or_else(|_| Value::none());
    }
    if module.is_none() {
        make_class_unpicklable(interp, &classdict)?;
    } else {
        setitem(interp, &classdict, &Value::string("__module__"), &module)?;
    }
    if !qualname.is_none() {
        setitem(
            interp,
            &classdict,
            &Value::string("__qualname__"),
            &qualname,
        )?;
    }

    let new = interp.get_attr(&metacls, "__new__")?;
    call_args(
        interp,
        new,
        &[
            pos(metacls.clone()),
            pos(class_name),
            pos(bases),
            pos(classdict),
            kw("boundary", boundary),
        ],
    )
}

/// `EnumType._convert_(cls, name, module, filter, source=None, *,
/// boundary=None, as_global=False)`: create a new Enum subclass that replaces
/// a collection of global constants.
fn enum_type_convert(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        kwonly: &["boundary", "as_global"],
        ..sig(
            "EnumType._convert_",
            &["cls", "name", "module", "filter", "source"],
            1,
        )
    };
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let name = bound.take_or_none(1);
    let module = bound.take_or_none(2);
    let filter = bound.take_or_none(3);
    let source = bound.take_or_none(4);
    let boundary = bound.take_or_none(5);
    let as_global = bound.take_or(6, || Value::bool_(false));

    let module_obj = sys_module(interp, &module)?;
    let module_globals = interp.get_attr(&module_obj, "__dict__")?;
    let source = if truthy(interp, &source)? {
        interp.get_attr(&source, "__dict__")?
    } else {
        module_globals.clone()
    };
    // _value2member_map_ is populated in the same order every time for a
    // consistent reverse mapping of number to name when there are multiple
    // names for the same number.
    let mut members: Vec<(Value, Value)> = Vec::new();
    for (key, value) in dict_items(interp, &source)? {
        let keep = call(interp, filter.clone(), std::slice::from_ref(&key))?;
        if truthy(interp, &keep)? {
            members.push((key, value));
        }
    }
    let members = sort_members(interp, members)?;
    let body = Value::dict(PyDict::default());
    for (key, value) in members {
        interp.dict_set_value(&body, key, value)?;
    }
    interp.dict_set_value(&body, Value::string("__module__"), module.clone())?;
    let tmp_cls = call(
        interp,
        builtin_type("type"),
        &[name.clone(), Value::tuple(vec![object_class()]), body],
    )?;
    let boundary = if truthy(interp, &boundary)? {
        boundary
    } else {
        boundary_value(|s| s.keep.clone())
    };
    let cls = simple_enum_convert(interp, &cls, &boundary, &Value::none(), &tmp_cls)?;
    if truthy(interp, &as_global)? {
        global_enum_impl(interp, &cls, false)?;
    } else {
        let cls_module = interp.get_attr(&cls, "__module__")?;
        let target = sys_module(interp, &cls_module)?;
        let target_dict = interp.get_attr(&target, "__dict__")?;
        let members = interp.get_attr(&cls, "__members__")?;
        call_method(interp, &target_dict, "update", &[members])?;
    }
    setitem(interp, &module_globals, &name, &cls)?;
    Ok(cls)
}

/// `members.sort(key=lambda t: (t[1], t[0]))`, falling back to sorting by
/// name when some values are not comparable.
fn sort_members(
    interp: &mut Interpreter,
    members: Vec<(Value, Value)>,
) -> Result<Vec<(Value, Value)>> {
    let keyed = Value::list(
        members
            .iter()
            .map(|(name, value)| {
                Value::tuple(vec![
                    value.clone(),
                    name.clone(),
                    Value::tuple(vec![name.clone(), value.clone()]),
                ])
            })
            .collect(),
    );
    let by_value = try_except(&["TypeError"], || {
        let sorted = call(
            interp,
            Value::builtin_function("sorted"),
            std::slice::from_ref(&keyed),
        )?;
        let mut out = Vec::new();
        for entry in collect(interp, &sorted)? {
            let items = collect(interp, &entry)?;
            let pair = collect(interp, &items[2])?;
            out.push((pair[0].clone(), pair[1].clone()));
        }
        Ok(out)
    })?;
    if let Ok(sorted) = by_value {
        return Ok(sorted);
    }
    // unless some values aren't comparable, in which case sort by name
    let mut named = Vec::with_capacity(members.len());
    for (name, value) in members {
        named.push((str_of(interp, &name)?, name, value));
    }
    named.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(named
        .into_iter()
        .map(|(_, name, value)| (name, value))
        .collect())
}

/// `EnumType._check_for_existing_members_(mcls, class_name, bases)`.
fn enum_type_check_existing(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig(
        "EnumType._check_for_existing_members_",
        &["mcls", "class_name", "bases"],
        0,
    );
    let mut bound = bind(interp, &SIG, args)?;
    let _mcls = bound.take_or_none(0);
    let class_name = bound.take_or_none(1);
    let bases = bound.take_or_none(2);
    for chain in collect(interp, &bases)? {
        for base in mro_of(interp, &chain)? {
            if !is_enum_class(&base) {
                continue;
            }
            let member_names = class_value(interp, &base, "_member_names_")?;
            if truthy(interp, &member_names)? {
                let message = format!(
                    "<enum {}> cannot extend {}",
                    repr(interp, &class_name)?,
                    repr(interp, &base)?
                );
                return Err(type_error(interp, message));
            }
        }
    }
    Ok(Value::none())
}

/// `EnumType._get_mixins_(mcls, class_name, bases)`: the type for creating
/// enum members, and the first inherited enum class.
fn enum_type_get_mixins(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("EnumType._get_mixins_", &["mcls", "class_name", "bases"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let mcls = bound.take_or_none(0);
    let class_name = bound.take_or_none(1);
    let bases = bound.take_or_none(2);
    let base_list = collect(interp, &bases)?;
    let Some(first_enum) = base_list.last().cloned() else {
        let enum_ = enum_base().map_or_else(Value::none, Value::py_class);
        return Ok(Value::tuple(vec![object_class(), enum_]));
    };
    // ensure final parent class is an Enum derivative, find any concrete data
    // type, and check that Enum has no members
    if !is_enum_class(&first_enum) {
        return Err(type_error(
            interp,
            "new enumerations should be created as `EnumName([mixin_type, ...] [data_type,] enum_type)`"
                .to_string(),
        ));
    }
    let member_type = meta_call(interp, &mcls, "_find_data_type_", &[class_name, bases])?;
    let member_type = if truthy(interp, &member_type)? {
        member_type
    } else {
        object_class()
    };
    Ok(Value::tuple(vec![member_type, first_enum]))
}

/// `base.__dict__[name]` for the data-type probes, treating the built-in
/// types (whose methods pyrust does not list in `__dict__`) like CPython,
/// where every one of them defines `__new__` and `__repr__` in its own dict.
fn data_type_own_attr(interp: &mut Interpreter, base: &Value, name: &str) -> Result<Option<Value>> {
    if let Some(value) = own_attr(base, name) {
        return Ok(Some(value));
    }
    if let Some(class) = class_rc(base)
        && crate::interpreter::is_primitive_class(&class)
        && !Rc::ptr_eq(&class, &crate::interpreter::object_class_singleton())
    {
        let value = interp.get_attr(base, name)?;
        let object_value = interp.get_attr(&object_class(), name)?;
        if !py_eq(interp, &value, &object_value)? {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

/// `getattr(cls, name)` resolved along the MRO the way CPython does: a
/// built-in base that defines `name` itself shadows the later bases even
/// though pyrust keeps that slot out of the built-in's `__dict__` (so
/// `getattr(IntEnum, '__repr__')` is `int.__repr__`, as `EnumType.__new__`'s
/// mixin check expects).
fn mro_getattr(interp: &mut Interpreter, cls: &Value, name: &str) -> Result<Value> {
    if let Some(class) = class_rc(cls) {
        for base in c3_linearize_classes(&class) {
            if base.borrow().attrs.contains_key(name) {
                break;
            }
            let base_value = Value::py_class(base);
            if let Some(value) = data_type_own_attr(interp, &base_value, name)? {
                return Ok(value);
            }
        }
    }
    interp.get_attr(cls, name)
}

/// `EnumType._find_data_repr_(mcls, class_name, bases)`.
fn enum_type_find_data_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig(
        "EnumType._find_data_repr_",
        &["mcls", "class_name", "bases"],
        0,
    );
    let mut bound = bind(interp, &SIG, args)?;
    let _mcls = bound.take_or_none(0);
    let _class_name = bound.take_or_none(1);
    let bases = bound.take_or_none(2);
    let object = object_class();
    for chain in collect(interp, &bases)? {
        for base in mro_of(interp, &chain)? {
            if same(&base, &object) {
                continue;
            } else if is_enum_class(&base) {
                // if we hit an Enum, use it's _value_repr_
                return class_value(interp, &base, "_value_repr_");
            } else if let Some(base_repr) = data_type_own_attr(interp, &base, "__repr__")? {
                // this is our data repr; double-check if a dataclass with a
                // default __repr__
                if own_has(&base, "__dataclass_fields__")
                    && let Some(params) = own_attr(&base, "__dataclass_params__")
                {
                    let wants_repr = interp.get_attr(&params, "repr")?;
                    if truthy(interp, &wants_repr)? {
                        return module_function("_dataclass_repr");
                    }
                }
                return Ok(base_repr);
            }
        }
    }
    Ok(Value::none())
}

/// `EnumType._find_data_type_(mcls, class_name, bases)`: a data type has a
/// `__new__` method, or a `__dataclass_fields__` attribute.
fn enum_type_find_data_type(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig(
        "EnumType._find_data_type_",
        &["mcls", "class_name", "bases"],
        0,
    );
    let mut bound = bind(interp, &SIG, args)?;
    let _mcls = bound.take_or_none(0);
    let class_name = bound.take_or_none(1);
    let bases = bound.take_or_none(2);
    let object = object_class();
    let mut data_types: Vec<Value> = Vec::new();
    for chain in collect(interp, &bases)? {
        let mut candidate: Option<Value> = None;
        for base in mro_of(interp, &chain)? {
            if same(&base, &object) {
                continue;
            } else if is_enum_class(&base) {
                let member_type = class_value(interp, &base, "_member_type_")?;
                if !same(&member_type, &object) {
                    if !data_types.iter().any(|t| same(t, &member_type)) {
                        data_types.push(member_type);
                    }
                    break;
                }
            } else if data_type_own_attr(interp, &base, "__new__")?.is_some()
                || own_has(&base, "__dataclass_fields__")
            {
                let found = candidate.clone().unwrap_or_else(|| base.clone());
                if !data_types.iter().any(|t| same(t, &found)) {
                    data_types.push(found);
                }
                break;
            } else {
                candidate = candidate.or_else(|| Some(base.clone()));
            }
        }
    }
    match data_types.len() {
        0 => Ok(Value::none()),
        1 => Ok(data_types.pop().expect("one data type")),
        _ => {
            let set = call(interp, builtin_type("set"), &[Value::list(data_types)])?;
            let message = format!(
                "too many data types for {}: {}",
                repr(interp, &class_name)?,
                repr(interp, &set)?
            );
            Err(type_error(interp, message))
        }
    }
}

/// `EnumType._find_new_(mcls, classdict, member_type, first_enum)`: the
/// `__new__` to be used for creating the enum members.
fn enum_type_find_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig(
        "EnumType._find_new_",
        &["mcls", "classdict", "member_type", "first_enum"],
        0,
    );
    let mut bound = bind(interp, &SIG, args)?;
    let _mcls = bound.take_or_none(0);
    let classdict = bound.take_or_none(1);
    let member_type = bound.take_or_none(2);
    let first_enum = bound.take_or_none(3);
    // now find the correct __new__, checking to see of one was defined by the
    // user; also check earlier enum classes in case a __new__ was saved as
    // __new_member__
    let mut new = call_method(
        interp,
        &classdict,
        "get",
        &[Value::string("__new__"), Value::none()],
    )?;
    // should __new__ be saved as __new_member__ later?
    let save_new = !first_enum.is_none() && !new.is_none();
    let object_new = interp.get_attr(&object_class(), "__new__")?;
    let none_new = getattr_or(interp, &Value::none(), "__new__", Value::none())?;
    let enum_new = match enum_base() {
        Some(enum_) => Some(interp.get_attr(&Value::py_class(enum_), "__new__")?),
        None => None,
    };
    if new.is_none() {
        // check all possibles for __new_member__ before falling back to
        // __new__
        'search: for method in ["__new_member__", "__new__"] {
            for possible in [&member_type, &first_enum] {
                let target = getattr_or(interp, possible, method, Value::none())?;
                let excluded = target.is_none()
                    || same(&target, &none_new)
                    || same(&target, &object_new)
                    || enum_new.as_ref().is_some_and(|e| same(&target, e));
                if !excluded {
                    new = target;
                    break 'search;
                }
            }
        }
        if new.is_none() {
            new = object_new.clone();
        }
    }
    // if a non-object.__new__ is used then whatever value/tuple was assigned
    // to the enum member name will be passed to __new__ and to the new enum
    // member's __init__
    let use_args = !(first_enum.is_none()
        || same(&new, &object_new)
        || enum_new.as_ref().is_some_and(|e| same(&new, e)));
    Ok(Value::tuple(vec![
        new,
        Value::bool_(save_new),
        Value::bool_(use_args),
    ]))
}

/// `_make_class_unpicklable(obj)`: make the given dict or enum unpicklable.
fn make_class_unpicklable(interp: &mut Interpreter, obj: &Value) -> Result<()> {
    let breaker = module_function("_break_on_call_reduce")?;
    let is_dict = obj.as_dict().is_some() || isinstance(interp, obj, &builtin_type("dict"))?;
    if is_dict {
        setitem(interp, obj, &Value::string("__reduce_ex__"), &breaker)?;
        setitem(
            interp,
            obj,
            &Value::string("__module__"),
            &Value::string("<unknown>"),
        )?;
    } else {
        setattr(interp, obj, "__reduce_ex__", breaker)?;
        setattr(interp, obj, "__module__", Value::string("<unknown>"))?;
    }
    Ok(())
}

/// `_break_on_call_reduce(self, proto)`: `raise TypeError('%r cannot be
/// pickled' % self)`.
fn break_on_call_reduce(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig(
        "_make_class_unpicklable.<locals>._break_on_call_reduce",
        &["self", "proto"],
        0,
    );
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let message = format!("{} cannot be pickled", repr(interp, &this)?);
    Err(type_error(interp, message))
}

/// `_make_class_unpicklable(obj)` exposed on the module.
fn make_class_unpicklable_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_make_class_unpicklable", &["obj"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let obj = bound.take_or_none(0);
    make_class_unpicklable(interp, &obj)?;
    Ok(Value::none())
}
