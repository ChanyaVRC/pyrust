// Enum members: `auto` / `member` / `nonmember`, the `enum.property`
// descriptor, `_proto_member` (which turns class-body values into members via
// `__set_name__`), and the `Enum` / `StrEnum` instance protocol.

/// Registry names of the `Enum.name` / `Enum.value` getters, which
/// `property.__get__` short-circuits to a plain `_name_` / `_value_` read.
const ENUM_NAME_FGET: &str = "enum.Enum.name";
const ENUM_VALUE_FGET: &str = "enum.Enum.value";

/// Registry name of `Enum.__new__` (installed on every enum class).
const ENUM_NEW_FN: &str = "enum.Enum.__new__";

/// Registry name of the no-op `Enum.__init__`.
const ENUM_INIT_FN: &str = "enum.Enum.__init__";

/// Registry name of `EnumType.__call__`.
const ENUM_TYPE_CALL_FN: &str = "enum.EnumType.__call__";

/// `value_holder.__init__(self, value)` shared by `member`, `nonmember` and
/// `_proto_member`.
fn init_value_holder(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
) -> Result<Value> {
    let sig = Sig {
        qualname,
        params: &["self", "value"],
        posonly: 0,
        defaults: 0,
        var_pos: false,
        kwonly: &[],
        var_kw: false,
    };
    let mut bound = bind(interp, &sig, args)?;
    let this = bound.take_or_none(0);
    let value = bound.take_or_none(1);
    setattr(interp, &this, "value", value)?;
    Ok(Value::none())
}

/// `auto.__init__(self, value=_auto_null)`.
fn auto_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("auto.__init__", &["self", "value"], 1);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let value = bound.take_or(1, auto_null);
    setattr(interp, &this, "value", value)?;
    Ok(Value::none())
}

/// `auto.__repr__(self)`: `"auto(%r)" % self.value`.
fn auto_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("auto.__repr__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let value = interp.get_attr(&this, "value")?;
    Ok(Value::string(format!("auto({})", repr(interp, &value)?)))
}

// ── enum.property ────────────────────────────────────────────────────────────

/// A `property` instance attribute, falling back to the class default.
fn property_attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = this.kind()
        && let Some(value) = instance.borrow().attrs.get_cloned(name)
    {
        return Ok(value);
    }
    interp.get_attr(this, name)
}

/// The text of `getattr(member, name)` for the `name` / `value` fast path.
fn member_slot(interp: &mut Interpreter, member: &Value, name: &str) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = member.kind()
        && let Some(value) = instance.borrow().attrs.get_cloned(name)
    {
        return Ok(value);
    }
    interp.get_attr(member, name)
}

/// `self.__class__` of an enum member (its type, unless an instance
/// attribute or a class-level `__class__` override says otherwise).
fn member_class(interp: &mut Interpreter, member: &Value) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = member.kind() {
        let instance = instance.borrow();
        if !instance.attrs.contains_key("__class__")
            && lookup_class_attr(&instance.class, "__class__").is_none()
        {
            return Ok(Value::py_class(Rc::clone(&instance.class)));
        }
    }
    interp.get_attr(member, "__class__")
}

/// `cls(value)` for an enum class, running `EnumType.__call__`'s value
/// lookup natively when that is what calling `cls` resolves to.
fn call_enum_class(interp: &mut Interpreter, cls: &Value, value: Value) -> Result<Value> {
    if let Some(class) = class_rc(cls)
        && let Some(meta_call) = crate::interpreter::metaclass_dunder(&class, "__call__")
        && matches!(meta_call.kind(), ValueKind::BuiltinFunction(name) if name == ENUM_TYPE_CALL_FN)
    {
        let member_map = class_value(interp, cls, "_member_map_")?;
        if truthy(interp, &member_map)? {
            return call_enum_new(interp, cls, value);
        }
    }
    call(interp, cls.clone(), &[value])
}

/// `'%r has no attribute %r' % (ownerclass, self.name)`.
fn property_missing(interp: &mut Interpreter, this: &Value, ownerclass: &Value) -> Result<PyError> {
    let name = property_attr(interp, this, "name")?;
    let message = format!(
        "{} has no attribute {}",
        repr(interp, ownerclass)?,
        repr(interp, &name)?
    );
    Ok(attribute_error(interp, message))
}

/// `property.__get__(self, instance, ownerclass=None)`.
fn property_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("property.__get__", &["self", "instance", "ownerclass"], 1);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let instance = bound.take_or_none(1);
    let ownerclass = bound.take_or_none(2);
    if instance.is_none() {
        let member = property_attr(interp, &this, "member")?;
        if !member.is_none() {
            return Ok(member);
        }
        return Err(property_missing(interp, &this, &ownerclass)?);
    }
    let fget = property_attr(interp, &this, "fget")?;
    if !fget.is_none() {
        // use previous enum.property
        if let ValueKind::BuiltinFunction(name) = fget.kind() {
            if name == ENUM_NAME_FGET {
                return member_slot(interp, &instance, "_name_");
            }
            if name == ENUM_VALUE_FGET {
                return member_slot(interp, &instance, "_value_");
            }
        }
        return call(interp, fget, &[instance]);
    }
    let attr_type = property_attr(interp, &this, "_attr_type")?;
    let attr_type = text_of(&attr_type);
    let name = property_attr(interp, &this, "name")?;
    let name_text = str_of(interp, &name)?;
    match attr_type.as_deref() {
        Some("attr") => {
            // look up previous attibute
            let cls_type = property_attr(interp, &this, "_cls_type")?;
            interp.get_attr(&cls_type, &name_text)
        }
        Some("desc") => {
            // use previous descriptor
            let value = interp.get_attr(&instance, "_value_")?;
            interp.get_attr(&value, &name_text)
        }
        _ => {
            // look for a member by this name.
            let member_map = interp.get_attr(&ownerclass, "_member_map_")?;
            match try_except(&["KeyError"], || getitem(interp, &member_map, &name))? {
                Ok(member) => Ok(member),
                Err(_) => {
                    let error = property_missing(interp, &this, &ownerclass)?;
                    Err(suppress_context(interp, error)?)
                }
            }
        }
    }
}

/// `raise error from None`.
fn suppress_context(interp: &mut Interpreter, error: PyError) -> Result<PyError> {
    let instance = interp.materialize_pyerror(error)?;
    setattr(interp, &instance, "__cause__", Value::none())?;
    setattr(
        interp,
        &instance,
        "__suppress_context__",
        Value::bool_(true),
    )?;
    Ok(PyError::raised(instance))
}

/// `property.__set__(self, instance, value)`.
fn property_set(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("property.__set__", &["self", "instance", "value"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let instance = bound.take_or_none(1);
    let value = bound.take_or_none(2);
    let fset = property_attr(interp, &this, "fset")?;
    if !fset.is_none() {
        return call(interp, fset, &[instance, value]);
    }
    let clsname = property_attr(interp, &this, "clsname")?;
    let name = property_attr(interp, &this, "name")?;
    let message = format!(
        "<enum {}> cannot set attribute {}",
        repr(interp, &clsname)?,
        repr(interp, &name)?
    );
    Err(attribute_error(interp, message))
}

/// `property.__delete__(self, instance)`.
fn property_delete(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("property.__delete__", &["self", "instance"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let instance = bound.take_or_none(1);
    let fdel = property_attr(interp, &this, "fdel")?;
    if !fdel.is_none() {
        return call(interp, fdel, &[instance]);
    }
    let clsname = property_attr(interp, &this, "clsname")?;
    let name = property_attr(interp, &this, "name")?;
    let message = format!(
        "<enum {}> cannot delete attribute {}",
        repr(interp, &clsname)?,
        repr(interp, &name)?
    );
    Err(attribute_error(interp, message))
}

/// `property.__set_name__(self, ownerclass, name)`.
fn property_set_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("property.__set_name__", &["self", "ownerclass", "name"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let ownerclass = bound.take_or_none(1);
    let name = bound.take_or_none(2);
    property_set_name_impl(interp, &this, &ownerclass, name)?;
    Ok(Value::none())
}

fn property_set_name_impl(
    interp: &mut Interpreter,
    this: &Value,
    ownerclass: &Value,
    name: Value,
) -> Result<()> {
    setattr(interp, this, "name", name)?;
    let clsname = interp.get_attr(ownerclass, "__name__")?;
    setattr(interp, this, "clsname", clsname)
}

/// `property()` — a fresh `enum.property` with every accessor unset.
fn new_property(interp: &mut Interpreter) -> Result<Value> {
    let class = property_class()?;
    call(interp, Value::py_class(class), &[])
}

/// `enum.property(fget)` for the `Enum.name` / `Enum.value` getters, with the
/// getter's docstring.  Native callables carry no `__doc__` for
/// `DynamicClassAttribute.__init__` to copy, so the state that constructor
/// derives from it (`__doc__`, `overwrite_doc`, `__isabstractmethod__`) is
/// set directly.
fn new_property_for(interp: &mut Interpreter, fget: Value, doc: &str) -> Result<Value> {
    let prop = new_property(interp)?;
    setattr(interp, &prop, "fget", fget)?;
    setattr(interp, &prop, "__doc__", Value::string(doc))?;
    setattr(interp, &prop, "overwrite_doc", Value::bool_(true))?;
    setattr(interp, &prop, "__isabstractmethod__", Value::bool_(false))?;
    Ok(prop)
}

// ── _proto_member ────────────────────────────────────────────────────────────

/// `enum_class.<name>` read straight from the class MRO (the housekeeping
/// attributes are plain values that no descriptor shadows).
fn class_value(interp: &mut Interpreter, cls: &Value, name: &str) -> Result<Value> {
    if let Some(class) = class_rc(cls)
        && let Some(value) = lookup_class_attr(&class, name)
    {
        return Ok(value);
    }
    interp.get_attr(cls, name)
}

/// `type.__setattr__(cls, name, value)` (housekeeping writes that CPython
/// routes through `EnumType.__setattr__`, which never refuses them).
fn class_set_raw(interp: &mut Interpreter, cls: &Value, name: &str, value: Value) -> Result<()> {
    match class_rc(cls) {
        Some(class) => interp.assign_attr_class_raw(&class, name, value),
        None => setattr(interp, cls, name, value),
    }
}

/// `_is_single_bit(num)`.
fn is_single_bit(interp: &mut Interpreter, num: &Value) -> Result<bool> {
    if let Some(n) = int_of(num) {
        return Ok(bigint_is_single_bit(&n));
    }
    if py_eq(interp, num, &Value::int(0))? {
        return Ok(false);
    }
    let minus = interp.eval_binary(num.clone(), BinaryOp::Sub, Value::int(1))?;
    let masked = interp.eval_binary(num.clone(), BinaryOp::BitAnd, minus)?;
    py_eq(interp, &masked, &Value::int(0))
}

/// `n != 0 and n & (n - 1) == 0` (two's-complement, so never for negatives).
fn bigint_is_single_bit(n: &PyBigInt) -> bool {
    if n.is_zero() {
        return false;
    }
    let minus = n - PyBigInt::from(1);
    (n & &minus).is_zero()
}

/// `_proto_member.__set_name__(self, enum_class, member_name)`: convert the
/// quasi-member into an instance of the new enum class.
fn proto_member_set_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig(
        "_proto_member.__set_name__",
        &["self", "enum_class", "member_name"],
        0,
    );
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let enum_class = bound.take_or_none(1);
    let member_name_value = bound.take_or_none(2);
    let member_name = str_of(interp, &member_name_value)?;

    // first step: remove ourself from enum_class
    delattr(interp, &enum_class, &member_name)?;
    // second step: create member based on enum_class
    let value = interp.get_attr(&this, "value")?;
    let mut call_args = tuple_items(&value).unwrap_or_else(|| vec![value.clone()]);
    let member_type = class_value(interp, &enum_class, "_member_type_")?;
    let tuple_class = builtin_type("tuple");
    if same(&member_type, &tuple_class) {
        // special case for tuple enums
        call_args = vec![Value::tuple(call_args)];
    }
    let new_member = interp.get_attr(&enum_class, "_new_member_")?;
    let use_args = class_value(interp, &enum_class, "_use_args_")?;
    let mut new_args = vec![enum_class.clone()];
    if truthy(interp, &use_args)? {
        new_args.extend(call_args.iter().cloned());
    }
    let mut enum_member = call(interp, new_member, &new_args)?;
    if !hasattr(interp, &enum_member, "_value_")? {
        if same(&member_type, &object_class()) {
            setattr(interp, &enum_member, "_value_", value.clone())?;
        } else {
            match try_except(&["Exception"], || {
                call(interp, member_type.clone(), &call_args)
            })? {
                Ok(created) => setattr(interp, &enum_member, "_value_", created)?,
                Err(error) => {
                    let cause = interp.materialize_pyerror(error)?;
                    let new_exc = new_exc(
                        interp,
                        "TypeError",
                        "_value_ not set in __new__, unable to create it".to_string(),
                    )?;
                    setattr(interp, &new_exc, "__cause__", cause)?;
                    return Err(PyError::raised(new_exc));
                }
            }
        }
    }
    let value = interp.get_attr(&enum_member, "_value_")?;
    setattr(interp, &enum_member, "_name_", member_name_value.clone())?;
    setattr(interp, &enum_member, "__objclass__", enum_class.clone())?;
    call_member_init(interp, &enum_member, &call_args)?;
    let member_names = class_value(interp, &enum_class, "_member_names_")?;
    let sort_order = len_of(interp, &member_names)?;
    setattr(interp, &enum_member, "_sort_order_", Value::int(sort_order))?;

    let is_flag = is_flag_class(&enum_class);
    if is_flag {
        if is_int(&value) {
            let flag_mask = class_value(interp, &enum_class, "_flag_mask_")?;
            let flag_mask = interp.eval_binary(flag_mask, BinaryOp::BitOr, value.clone())?;
            class_set_raw(interp, &enum_class, "_flag_mask_", flag_mask)?;
            if is_single_bit(interp, &value)? {
                let singles = class_value(interp, &enum_class, "_singles_mask_")?;
                let singles = interp.eval_binary(singles, BinaryOp::BitOr, value.clone())?;
                class_set_raw(interp, &enum_class, "_singles_mask_", singles)?;
            }
        }
        let flag_mask = class_value(interp, &enum_class, "_flag_mask_")?;
        let bit_length = call_method(interp, &flag_mask, "bit_length", &[])?;
        let all_bits = interp.eval_binary(Value::int(2), BinaryOp::Pow, bit_length)?;
        let all_bits = interp.eval_binary(all_bits, BinaryOp::Sub, Value::int(1))?;
        class_set_raw(interp, &enum_class, "_all_bits_", all_bits)?;
    }

    // If another member with the same value was already defined, the new
    // member becomes an alias to the existing one.
    let value2member = class_value(interp, &enum_class, "_value2member_map_")?;
    let member_map = class_value(interp, &enum_class, "_member_map_")?;
    let existing = match dict_get(interp, &value2member, &value)? {
        Ok(found) => found,
        Err(_) => {
            // not hashable: linear search of the canonical members
            let mut found = None;
            for (_, canonical) in dict_items(interp, &member_map)? {
                let canonical_value = interp.get_attr(&canonical, "_value_")?;
                if py_eq(interp, &canonical_value, &value)? {
                    found = Some(canonical);
                    break;
                }
            }
            found
        }
    };
    match existing {
        Some(canonical) => enum_member = canonical,
        None => {
            // this could still be an alias if the value is multi-bit and
            // the class is a flag class
            if !is_flag || (is_int(&value) && is_single_bit(interp, &value)?) {
                // no other instances found, record this member in
                // _member_names_
                call_method(
                    interp,
                    &member_names,
                    "append",
                    std::slice::from_ref(&member_name_value),
                )?;
            }
        }
    }

    // if necessary, get redirect in place and then add it to _member_map_
    let mut found_descriptor: Option<Value> = None;
    let mut descriptor_type: Option<&'static str> = None;
    let mut class_type: Option<Value> = None;
    let mro = mro_of(interp, &enum_class)?;
    let dca = state(|s| s.dynamic_class_attribute.clone());
    let prop = state(|s| s.property.clone());
    for base in mro.iter().skip(1) {
        let Some(attr) = own_attr(base, &member_name) else {
            continue;
        };
        if attr.is_none() {
            continue;
        }
        let is_enum_descriptor = prop.as_ref().is_some_and(|p| is_instance_of(&attr, p))
            || dca.as_ref().is_some_and(|d| is_instance_of(&attr, d));
        if is_enum_descriptor {
            found_descriptor = Some(attr);
            class_type = Some(base.clone());
            descriptor_type = Some("enum");
            break;
        } else if is_descriptor(interp, &attr)? {
            found_descriptor = Some(attr);
            descriptor_type = descriptor_type.or(Some("desc"));
            class_type = class_type.or_else(|| Some(base.clone()));
            continue;
        } else {
            descriptor_type = Some("attr");
            class_type = Some(base.clone());
        }
    }
    match found_descriptor {
        Some(descriptor) => {
            let redirect = new_property(interp)?;
            setattr(interp, &redirect, "member", enum_member.clone())?;
            property_set_name_impl(interp, &redirect, &enum_class, member_name_value.clone())?;
            if matches!(descriptor_type, Some("enum" | "desc")) {
                // earlier descriptor found; copy fget, fset, fdel to this one.
                for (target, source) in [
                    ("fget", "fget"),
                    ("_get", "__get__"),
                    ("fset", "fset"),
                    ("_set", "__set__"),
                    ("fdel", "fdel"),
                    ("_del", "__delete__"),
                ] {
                    let copied = getattr_or(interp, &descriptor, source, Value::none())?;
                    setattr(interp, &redirect, target, copied)?;
                }
            }
            let attr_type = descriptor_type.map_or_else(Value::none, Value::string);
            setattr(interp, &redirect, "_attr_type", attr_type)?;
            setattr(
                interp,
                &redirect,
                "_cls_type",
                class_type.unwrap_or_else(Value::none),
            )?;
            setattr(interp, &enum_class, &member_name, redirect)?;
        }
        None => setattr(interp, &enum_class, &member_name, enum_member.clone())?,
    }
    // now add to _member_map_ (even aliases)
    dict_set(interp, &member_map, member_name_value, enum_member.clone())?;
    // This may fail if value is not hashable. We can't add the value to the
    // map, and by-value lookups for this value will be linear.
    let stored = try_except(&["TypeError"], || {
        call_method(
            interp,
            &value2member,
            "setdefault",
            &[value.clone(), enum_member],
        )
    })?;
    if stored.is_err() {
        // keep track of the value in a list so containment checks are quick
        let unhashable = class_value(interp, &enum_class, "_unhashable_values_")?;
        call_method(interp, &unhashable, "append", &[value])?;
    }
    Ok(Value::none())
}

/// The immutable built-in types, which define no `__init__` of their own in
/// CPython (they inherit `object.__init__`).
const IMMUTABLE_BUILTINS: [&str; 8] = [
    "int",
    "bool",
    "float",
    "complex",
    "str",
    "bytes",
    "tuple",
    "frozenset",
];

/// `type(member).__init__` resolved along the MRO the way CPython does.
///
/// pyrust lists an `__init__` in the namespace of the immutable built-in
/// types, which CPython does not have; for a mixin such as `class P(tuple,
/// Enum)` that entry would shadow `Enum.__init__`, so it is skipped.
fn resolve_member_init(class: &ClassRc) -> Option<Value> {
    for base in c3_linearize_classes(class) {
        let found = base.borrow().attrs.get("__init__").cloned();
        let Some(init) = found else {
            continue;
        };
        let is_immutable_builtin = crate::interpreter::is_primitive_class(&base)
            && IMMUTABLE_BUILTINS.contains(&base.borrow().name.as_str());
        if !is_immutable_builtin {
            return Some(init);
        }
    }
    None
}

/// `enum_member.__init__(*args)`, skipping the no-op `Enum.__init__`.
fn call_member_init(interp: &mut Interpreter, member: &Value, args: &[Value]) -> Result<()> {
    if let ValueKind::PyInstance(instance) = member.kind() {
        let class = Rc::clone(&instance.borrow().class);
        let Some(init) = resolve_member_init(&class) else {
            return Ok(());
        };
        if matches!(init.kind(), ValueKind::BuiltinFunction(name) if name == ENUM_INIT_FN) {
            return Ok(());
        }
        let call_args: Vec<ExpandedCallArg> = args.iter().cloned().map(pos).collect();
        invoke_class_method(interp, init, member.clone(), &call_args)?;
        return Ok(());
    }
    call_method(interp, member, "__init__", args)?;
    Ok(())
}

// ── Enum ─────────────────────────────────────────────────────────────────────

/// `Enum.__new__(cls, value)`: by-value lookup of an existing member.
fn enum_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.__new__", &["cls", "value"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let value = bound.take_or_none(1);
    enum_new_impl(interp, &cls, value)
}

fn enum_new_impl(interp: &mut Interpreter, cls: &Value, value: Value) -> Result<Value> {
    // all enum instances are actually created during class construction
    // without calling this method; this method is called by the metaclass'
    // __call__ (i.e. Color(3) ), and by pickle
    if type_of(&value).is_identical_to(cls) {
        // For lookups like Color(Color.RED)
        return Ok(value);
    }
    // by-value search for a matching enum member
    let value2member = class_value(interp, cls, "_value2member_map_")?;
    match dict_get(interp, &value2member, &value)? {
        Ok(Some(member)) => return Ok(member),
        // Not found, no need to do long O(n) search
        Ok(None) => {}
        Err(_) => {
            // not there, now do long search -- O(n) behavior
            let member_map = class_value(interp, cls, "_member_map_")?;
            for (_, member) in dict_items(interp, &member_map)? {
                let member_value = interp.get_attr(&member, "_value_")?;
                if py_eq(interp, &member_value, &value)? {
                    return Ok(member);
                }
            }
        }
    }
    // still not found -- verify that members exist, in-case somebody got here
    // mistakenly (such as via super when trying to override __new__)
    let member_map = class_value(interp, cls, "_member_map_")?;
    if !truthy(interp, &member_map)? {
        let cls_repr = repr(interp, cls)?;
        return Err(type_error(
            interp,
            format!("{cls_repr} has no members defined"),
        ));
    }
    // still not found -- try _missing_ hook
    let missing = interp.get_attr(cls, "_missing_")?;
    let (result, mut exc) = match try_except(&["Exception"], || {
        call(interp, missing, std::slice::from_ref(&value))
    })? {
        Ok(result) => (result, None),
        Err(error) => (Value::none(), Some(interp.materialize_pyerror(error)?)),
    };
    if isinstance(interp, &result, cls)? {
        return Ok(result);
    }
    if is_flag_class(cls) && is_int(&result) {
        let boundary = class_value(interp, cls, "_boundary_")?;
        if same(&boundary, &boundary_value(|s| s.eject.clone())) {
            return Ok(result);
        }
    }
    let ve_message = format!(
        "{} is not a valid {}",
        repr(interp, &value)?,
        class_qualname(interp, cls)?
    );
    let ve_exc = new_exc(interp, "ValueError", ve_message)?;
    if result.is_none() && exc.is_none() {
        return Err(PyError::raised(ve_exc));
    }
    if exc.is_none() {
        let message = format!(
            "error in {}._missing_: returned {} instead of None or a valid member",
            class_name(interp, cls)?,
            repr(interp, &result)?
        );
        exc = Some(new_exc(interp, "TypeError", message)?);
    }
    let exc = exc.expect("exception set above");
    let value_error_class = exc_class("ValueError");
    if !isinstance(interp, &exc, &value_error_class)? {
        setattr(interp, &exc, "__context__", ve_exc)?;
    }
    Err(PyError::raised(exc))
}

/// `Enum.__init__(self, *args, **kwds)`: no-op.
fn enum_init(_interp: &mut Interpreter, _args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(Value::none())
}

/// `Enum._generate_next_value_(name, start, count, last_values)`.
fn enum_generate_next_value(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig(
        "Enum._generate_next_value_",
        &["name", "start", "count", "last_values"],
        0,
    );
    let mut bound = bind(interp, &SIG, args)?;
    let _name = bound.take_or_none(0);
    let start = bound.take_or_none(1);
    let _count = bound.take_or_none(2);
    let last_values = bound.take_or_none(3);
    if !truthy(interp, &last_values)? {
        return Ok(start);
    }
    let attempt = try_except(&["TypeError"], || {
        let last = getitem(interp, &last_values, &Value::int(-1))?;
        call_method(interp, &last_values, "sort", &[])?;
        let largest = getitem(interp, &last_values, &Value::int(-1))?;
        if py_eq(interp, &last, &largest)? {
            // no difference between old and new methods
            return interp.eval_binary(last, BinaryOp::Add, Value::int(1));
        }
        // trigger old method (with warning)
        Err(PyError::named("TypeError", String::new()))
    })?;
    if let Ok(next) = attempt {
        return Ok(next);
    }
    warn_deprecation(
        interp,
        "In 3.13 the default `auto()`/`_generate_next_value_` will require all values to be \
         sortable and support adding +1\nand the value returned will be the largest value in the \
         enum incremented by 1",
    )?;
    let values = collect(interp, &last_values)?;
    for v in values.into_iter().rev() {
        if let Ok(next) = try_except(&["TypeError"], || {
            interp.eval_binary(v, BinaryOp::Add, Value::int(1))
        })? {
            return Ok(next);
        }
    }
    Ok(start)
}

/// `Enum._missing_(cls, value)`: `None`.
fn enum_missing(_interp: &mut Interpreter, _args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(Value::none())
}

/// `self.__class__._value_repr_ or repr` applied to `value`.
fn value_repr(interp: &mut Interpreter, cls: &Value, value: &Value) -> Result<String> {
    let v_repr = class_value(interp, cls, "_value_repr_")?;
    if !truthy(interp, &v_repr)? {
        return repr(interp, value);
    }
    let rendered = call(interp, v_repr, std::slice::from_ref(value))?;
    str_of(interp, &rendered)
}

/// `"%s" % (obj,)` — `str(obj)`.
#[inline]
fn percent_s(interp: &mut Interpreter, obj: &Value) -> Result<String> {
    str_of(interp, obj)
}

/// `Enum.__repr__(self)`.
fn enum_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.__repr__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let cls = type_of(&this);
    let name = interp.get_attr(&this, "_name_")?;
    let value = interp.get_attr(&this, "_value_")?;
    Ok(Value::string(format!(
        "<{}.{}: {}>",
        class_name(interp, &cls)?,
        percent_s(interp, &name)?,
        value_repr(interp, &cls, &value)?
    )))
}

/// `Enum.__str__(self)`.
fn enum_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.__str__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let cls = type_of(&this);
    let name = interp.get_attr(&this, "_name_")?;
    Ok(Value::string(format!(
        "{}.{}",
        class_name(interp, &cls)?,
        percent_s(interp, &name)?
    )))
}

/// `Enum.__dir__(self)`: public methods and other interesting attributes.
fn enum_dir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.__dir__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let cls = type_of(&this);
    let mut interesting: indexmap::IndexSet<String> = indexmap::IndexSet::new();
    let member_type = class_value(interp, &cls, "_member_type_")?;
    if !same(&member_type, &object_class()) {
        let object_dir = crate::interpreter::lookup_class_attr(
            &crate::interpreter::object_class_singleton(),
            "__dir__",
        )
        .ok_or_else(|| PyError::runtime("enum: object.__dir__ is missing".into()))?;
        let names = call(interp, object_dir, std::slice::from_ref(&this))?;
        interesting.extend(strings_of(interp, &names)?);
    }
    let member_map = interp.get_attr(&this, "_member_map_")?;
    if let Some(instance_dict) = getattr_opt(interp, &this, "__dict__")? {
        for name in strings_of(interp, &instance_dict)? {
            let key = Value::string(name.as_str());
            if !name.starts_with('_') && !contains(interp, &member_map, &key)? {
                interesting.insert(name);
            }
        }
    }
    let prop = property_class()?;
    for klass in mro_of(interp, &cls)? {
        let entries: Vec<(String, Value)> = match class_rc(&klass) {
            Some(class) => class
                .borrow()
                .attrs
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            None => Vec::new(),
        };
        for (name, obj) in entries {
            if name.starts_with('_') {
                continue;
            }
            let key = Value::string(name.as_str());
            let in_members = contains(interp, &member_map, &key)?;
            if is_instance_of(&obj, &prop) {
                // that's an enum.property
                let fget = interp.get_attr(&obj, "fget")?;
                if !fget.is_none() || !in_members {
                    interesting.insert(name);
                } else {
                    // in case it was added by `dir(self)`
                    interesting.shift_remove(&name);
                }
            } else if !in_members {
                interesting.insert(name);
            }
        }
    }
    for name in ["__class__", "__doc__", "__eq__", "__hash__", "__module__"] {
        interesting.insert(name.to_string());
    }
    let mut names: Vec<String> = interesting.into_iter().collect();
    names.sort();
    Ok(str_list(&names))
}

/// `Enum.__format__(self, format_spec)`: `str.__format__(str(self), format_spec)`.
fn enum_format(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.__format__", &["self", "format_spec"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let spec = bound.take_or_none(1);
    let text = str_of(interp, &this)?;
    let str_format = interp.get_attr(&builtin_type("str"), "__format__")?;
    call(interp, str_format, &[Value::string(text), spec])
}

/// The value of a mixed-in immutable built-in type (`IntEnum`, `StrEnum`,
/// `class M(int, Enum)`), whose own `__hash__` CPython's MRO resolves before
/// `Enum.__hash__`: `EnumType` requires every data type to precede the enum
/// base.  pyrust keeps the built-in types' slots out of their `__dict__`, so
/// a class-attribute lookup lands on `Enum.__hash__` instead.
fn mixin_hash_value(this: &Value) -> Option<Value> {
    let ValueKind::PyInstance(instance) = this.kind() else {
        return None;
    };
    let backing = instance.borrow().attrs.builtin_data().cloned()?;
    let immutable = matches!(
        backing.kind(),
        ValueKind::Int(_)
            | ValueKind::BigInt(_)
            | ValueKind::Bool(_)
            | ValueKind::Float(_)
            | ValueKind::Complex(..)
            | ValueKind::Str(_)
            | ValueKind::Bytes(_)
            | ValueKind::Tuple(_)
    ) || pyrust_builtins::frozenset::as_items(&backing).is_some();
    immutable.then_some(backing)
}

/// `Enum.__hash__(self)`: `hash(self._name_)`.
fn enum_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = match args {
        [arg] if arg.name.is_none() => arg.value.clone(),
        _ => {
            const SIG: Sig = sig("Enum.__hash__", &["self"], 0);
            bind(interp, &SIG, args)?.take_or_none(0)
        }
    };
    let hashed = match mixin_hash_value(&this) {
        Some(value) => value,
        None => member_slot(interp, &this, "_name_")?,
    };
    Ok(Value::int(crate::interpreter::hash_value_with_interp(
        interp, &hashed,
    )?))
}

/// `Enum.__reduce_ex__(self, proto)`: `(self.__class__, (self._value_, ))`.
fn enum_reduce_ex(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.__reduce_ex__", &["self", "proto"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let cls = interp.get_attr(&this, "__class__")?;
    let value = interp.get_attr(&this, "_value_")?;
    Ok(Value::tuple(vec![cls, Value::tuple(vec![value])]))
}

/// `Enum.__deepcopy__(self, memo)`: `self`.
fn enum_deepcopy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.__deepcopy__", &["self", "memo"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    Ok(bound.take_or_none(0))
}

/// `Enum.__copy__(self)`: `self`.
fn enum_copy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.__copy__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    Ok(bound.take_or_none(0))
}

/// `Enum.name` getter: `self._name_`.
fn enum_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.name", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    interp.get_attr(&this, "_name_")
}

/// `Enum.value` getter: `self._value_`.
fn enum_value(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.value", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    interp.get_attr(&this, "_value_")
}

/// `Enum.__signature__(cls)` (a classmethod).
fn enum_signature(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Enum.__signature__", &["cls"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let member_names = interp.get_attr(&cls, "_member_names_")?;
    if truthy(interp, &member_names)? {
        Ok(Value::string("(*values)"))
    } else {
        Ok(Value::string(
            "(new_class_name, /, names, *, module=None, qualname=None, type=None, start=1, boundary=None)",
        ))
    }
}

// ── StrEnum ──────────────────────────────────────────────────────────────────

/// `StrEnum.__new__(cls, *values)`: values must already be of type `str`.
fn str_enum_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        var_pos: true,
        ..sig("StrEnum.__new__", &["cls"], 0)
    };
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let values = std::mem::take(&mut bound.var_pos);
    if values.len() > 3 {
        let values_repr = repr(interp, &Value::tuple(values))?;
        return Err(type_error(
            interp,
            format!("too many arguments for str(): {values_repr}"),
        ));
    }
    if values.len() == 1 && !is_str(&values[0]) {
        // it must be a string
        let value_repr = repr(interp, &values[0])?;
        return Err(type_error(interp, format!("{value_repr} is not a string")));
    }
    if values.len() >= 2 && !is_str(&values[1]) {
        // check that encoding argument is a string
        let value_repr = repr(interp, &values[1])?;
        return Err(type_error(
            interp,
            format!("encoding must be a string, not {value_repr}"),
        ));
    }
    if values.len() == 3 && !is_str(&values[2]) {
        // check that errors argument is a string
        let value_repr = repr(interp, &values[2])?;
        return Err(type_error(
            interp,
            format!("errors must be a string, not {value_repr}"),
        ));
    }
    let value = call(interp, builtin_type("str"), &values)?;
    let str_new = interp.get_attr(&builtin_type("str"), "__new__")?;
    let member = call(interp, str_new, &[cls, value.clone()])?;
    setattr(interp, &member, "_value_", value)?;
    Ok(member)
}

/// `StrEnum._generate_next_value_(name, start, count, last_values)`:
/// the lower-cased member name.
fn str_enum_generate_next_value(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = sig(
        "StrEnum._generate_next_value_",
        &["name", "start", "count", "last_values"],
        0,
    );
    let mut bound = bind(interp, &SIG, args)?;
    let name = bound.take_or_none(0);
    call_method(interp, &name, "lower", &[])
}

// ── pickle helpers / _dataclass_repr ─────────────────────────────────────────

/// `pickle_by_global_name(self, proto)`: `self.name`.
fn pickle_by_global_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("pickle_by_global_name", &["self", "proto"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    interp.get_attr(&this, "name")
}

/// `pickle_by_enum_name(self, proto)`: `getattr, (self.__class__, self._name_)`.
fn pickle_by_enum_name(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("pickle_by_enum_name", &["self", "proto"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let cls = interp.get_attr(&this, "__class__")?;
    let name = interp.get_attr(&this, "_name_")?;
    Ok(Value::tuple(vec![
        Value::builtin_function("getattr"),
        Value::tuple(vec![cls, name]),
    ]))
}

/// `_dataclass_repr(self)`: the fields of a dataclass mixin as `k=v, ...`.
fn dataclass_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_dataclass_repr", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let dcf = interp.get_attr(&this, "__dataclass_fields__")?;
    let keys = call_method(interp, &dcf, "keys", &[])?;
    let mut parts = Vec::new();
    for key in collect(interp, &keys)? {
        let field = getitem(interp, &dcf, &key)?;
        let wants_repr = interp.get_attr(&field, "repr")?;
        if !truthy(interp, &wants_repr)? {
            continue;
        }
        let name = str_of(interp, &key)?;
        let value = interp.get_attr(&this, &name)?;
        parts.push(format!("{name}={}", repr(interp, &value)?));
    }
    Ok(Value::string(parts.join(", ")))
}
