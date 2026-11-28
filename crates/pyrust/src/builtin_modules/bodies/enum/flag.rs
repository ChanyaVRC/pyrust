// `Flag` / `IntFlag` support: pseudo-member creation under a `FlagBoundary`
// (`Flag._missing_`), the bitwise operators, containment, iteration over the
// canonical single-bit members, and the `bin()` / `show_flag_values()`
// helpers.

/// `_iter_bits_lsb(num)`: the powers of two set in `num`, lowest first.
fn iter_bits_lsb(interp: &mut Interpreter, num: &Value) -> Result<Vec<PyBigInt>> {
    // num must be a positive integer
    let original = num.clone();
    let mut num = num.clone();
    if enum_base().is_some_and(|enum_| is_instance_of(&num, &enum_)) {
        num = interp.get_attr(&num, "value")?;
    }
    let Some(mut n) = int_of(&num) else {
        // `num < 0` on a non-int raises TypeError like CPython
        interp.eval_binary(num.clone(), BinaryOp::Lt, Value::int(0))?;
        return Err(type_error(
            interp,
            format!(
                "unsupported operand type(s) for &: '{}' and 'int'",
                value_type_name_str(&num)
            ),
        ));
    };
    if n.sign() == num_bigint::Sign::Minus {
        let message = format!("{} is not a positive integer", repr(interp, &original)?);
        return Err(value_error(interp, message));
    }
    let mut bits = Vec::new();
    while !n.is_zero() {
        let b = &n & (-n.clone());
        n ^= &b;
        bits.push(b);
    }
    Ok(bits)
}

/// `show_flag_values(value)`.
fn show_flag_values(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("show_flag_values", &["value"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let value = bound.take_or_none(0);
    let bits = iter_bits_lsb(interp, &value)?;
    Ok(Value::list(bits.into_iter().map(int_value).collect()))
}

/// `_iter_bits_lsb(num)` exposed on the module (a generator in CPython).
fn iter_bits_lsb_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_iter_bits_lsb", &["num"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let num = bound.take_or_none(0);
    let bits = iter_bits_lsb(interp, &num)?;
    Ok(generator(MapGen {
        items: bits
            .into_iter()
            .map(int_value)
            .collect::<Vec<_>>()
            .into_iter(),
        map: identity_map,
        context: Value::none(),
    }))
}

/// `builtins.bin(n)` digits (no `0b` prefix, no sign) of a non-negative int.
fn binary_digits(n: &PyBigInt) -> String {
    if n.is_zero() {
        return "0".to_string();
    }
    n.to_str_radix(2)
}

/// `bin(num, max_bits=None)`: like built-in `bin()`, except negative values
/// are represented in two's complement, and the leading bit always indicates
/// sign (0=positive, 1=negative).
fn bin_text(num: &PyBigInt, max_bits: Option<usize>) -> String {
    let bit_length = num.bits();
    let ceiling = PyBigInt::from(1) << bit_length;
    let s = if num.sign() != num_bigint::Sign::Minus {
        let digits = binary_digits(&(num + &ceiling));
        // `bltns.bin(num + ceiling).replace('1', '0', 1)`
        format!("0b{}", digits.replacen('1', "0", 1))
    } else {
        // `bltns.bin(~num ^ (ceiling - 1) + ceiling)`
        let inverted = -num - PyBigInt::from(1);
        let value = inverted ^ (&ceiling - PyBigInt::from(1) + &ceiling);
        if value.sign() == num_bigint::Sign::Minus {
            format!("-0b{}", binary_digits(&(-value)))
        } else {
            format!("0b{}", binary_digits(&value))
        }
    };
    let split = s.char_indices().nth(3).map_or(s.len(), |(i, _)| i);
    let (sign, digits) = s.split_at(split);
    let mut digits = digits.to_string();
    if let Some(max_bits) = max_bits
        && digits.chars().count() < max_bits
    {
        let fill = sign.chars().last().unwrap_or('0');
        let padded: String = std::iter::repeat_n(fill, max_bits)
            .chain(digits.chars())
            .collect();
        let count = padded.chars().count();
        digits = padded.chars().skip(count - max_bits).collect();
    }
    format!("{sign} {digits}")
}

/// `bin(num, max_bits=None)` exposed on the module.
fn bin_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("bin", &["num", "max_bits"], 1);
    let mut bound = bind(interp, &SIG, args)?;
    let num = bound.take_or_none(0);
    let max_bits = bound.take_or_none(1);
    let Some(n) = int_of(&num) else {
        let type_name = value_type_name_str(&num).into_owned();
        return Err(attribute_error(
            interp,
            format!("'{type_name}' object has no attribute 'bit_length'"),
        ));
    };
    let max_bits = if max_bits.is_none() {
        None
    } else {
        let Some(bits) = int_of(&max_bits) else {
            let type_name = value_type_name_str(&max_bits).into_owned();
            return Err(type_error(
                interp,
                format!("'<' not supported between instances of 'int' and '{type_name}'"),
            ));
        };
        Some(bits.to_usize().unwrap_or(0))
    };
    Ok(Value::string(bin_text(&n, max_bits)))
}

/// `_high_bit(value)`: index of the highest bit, or -1 for zero / negatives.
fn high_bit(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    let bit_length = call_method(interp, value, "bit_length", &[])?;
    interp.eval_binary(bit_length, BinaryOp::Sub, Value::int(1))
}

/// `_high_bit(value)` exposed on the module.
fn high_bit_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_high_bit", &["value"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let value = bound.take_or_none(0);
    high_bit(interp, &value)
}

/// `_is_single_bit(num)` exposed on the module.
fn is_single_bit_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("_is_single_bit", &["num"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let num = bound.take_or_none(0);
    Ok(Value::bool_(is_single_bit(interp, &num)?))
}

// ── Flag ─────────────────────────────────────────────────────────────────────

/// `Flag._generate_next_value_(name, start, count, last_values)`.
fn flag_generate_next_value(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig(
        "Flag._generate_next_value_",
        &["name", "start", "count", "last_values"],
        0,
    );
    let mut bound = bind(interp, &SIG, args)?;
    let _name = bound.take_or_none(0);
    let start = bound.take_or_none(1);
    let count = bound.take_or_none(2);
    let last_values = bound.take_or_none(3);
    if !truthy(interp, &count)? {
        return Ok(if start.is_none() {
            Value::int(1)
        } else {
            start
        });
    }
    let last_value = call(interp, Value::builtin_function("max"), &[last_values])?;
    let high = match try_except(&["Exception"], || high_bit(interp, &last_value))? {
        Ok(high) => high,
        Err(_) => {
            let message = format!("invalid flag value {}", repr(interp, &last_value)?);
            let error = type_error(interp, message);
            return Err(suppress_context(interp, error)?);
        }
    };
    let exponent = interp.eval_binary(high, BinaryOp::Add, Value::int(1))?;
    interp.eval_binary(Value::int(2), BinaryOp::Pow, exponent)
}

/// The class-level `int` housekeeping values a `Flag` operation reads.
fn flag_int(interp: &mut Interpreter, cls: &Value, name: &str) -> Result<PyBigInt> {
    let value = class_value(interp, cls, name)?;
    match int_of(&value) {
        Some(n) => Ok(n),
        None => Err(type_error(
            interp,
            format!("{name} must be an int, not {}", value_type_name_str(&value)),
        )),
    }
}

/// `cls._value2member_map_.get(val)` for each bit of `value & cls._flag_mask_`
/// (`Flag._iter_member_by_value_`), in definition (increasing value) order.
fn members_by_value(interp: &mut Interpreter, cls: &Value, value: &Value) -> Result<Vec<Value>> {
    let flag_mask = class_value(interp, cls, "_flag_mask_")?;
    let masked = interp.eval_binary(value.clone(), BinaryOp::BitAnd, flag_mask)?;
    let value2member = class_value(interp, cls, "_value2member_map_")?;
    let mut members = Vec::new();
    for bit in iter_bits_lsb(interp, &masked)? {
        let found = call_method(interp, &value2member, "get", &[int_value(bit)])?;
        members.push(found);
    }
    Ok(members)
}

/// `Flag._iter_member_by_value_(cls, value)` (a classmethod generator).
fn flag_iter_member_by_value(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag._iter_member_by_value_", &["cls", "value"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let value = bound.take_or_none(1);
    let members = members_by_value(interp, &cls, &value)?;
    Ok(generator(MapGen {
        items: members.into_iter(),
        map: identity_map,
        context: Value::none(),
    }))
}

/// `Flag._iter_member_by_def_(cls, value)`: members in definition order.
fn flag_iter_member_by_def(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag._iter_member_by_def_", &["cls", "value"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let value = bound.take_or_none(1);
    let by_value = call_method(interp, &cls, "_iter_member_by_value_", &[value])?;
    let members = collect(interp, &by_value)?;
    let mut keyed = Vec::with_capacity(members.len());
    for member in members {
        let order = interp.get_attr(&member, "_sort_order_")?;
        keyed.push((order, member));
    }
    let mut sorted: Vec<(Value, Value)> = Vec::with_capacity(keyed.len());
    // stable insertion sort through Python `<` (sort orders are small ints)
    for (order, member) in keyed {
        let mut index = sorted.len();
        while index > 0 {
            let less =
                interp.eval_binary(order.clone(), BinaryOp::Lt, sorted[index - 1].0.clone())?;
            if !truthy(interp, &less)? {
                break;
            }
            index -= 1;
        }
        sorted.insert(index, (order, member));
    }
    Ok(generator(MapGen {
        items: sorted
            .into_iter()
            .map(|(_, member)| member)
            .collect::<Vec<_>>()
            .into_iter(),
        map: identity_map,
        context: Value::none(),
    }))
}

/// `"%r invalid value %r\n    given %s\n  allowed %s"` for a STRICT boundary.
fn strict_error(
    interp: &mut Interpreter,
    cls: &Value,
    value: &Value,
    n: &PyBigInt,
    flag_mask: &PyBigInt,
) -> Result<PyError> {
    let max_bits = n.bits().max(flag_mask.bits()) as usize;
    let message = format!(
        "{} invalid value {}\n    given {}\n  allowed {}",
        repr(interp, cls)?,
        repr(interp, value)?,
        bin_text(n, Some(max_bits)),
        bin_text(flag_mask, Some(max_bits))
    );
    Ok(value_error(interp, message))
}

/// `Flag._missing_(cls, value)`: create a composite member containing all
/// canonical members present in `value`; out-of-range bits are handled by
/// `cls._boundary_`.
fn flag_missing(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag._missing_", &["cls", "value"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let cls = bound.take_or_none(0);
    let value = bound.take_or_none(1);
    let Some(mut n) = int_of(&value) else {
        let message = format!(
            "{} is not a valid {}",
            repr(interp, &value)?,
            class_qualname(interp, &cls)?
        );
        return Err(value_error(interp, message));
    };
    // check boundaries
    // - value must be in range (e.g. -16 <-> +15, i.e. ~15 <-> 15)
    // - value must not include any skipped flags (e.g. if bit 2 is not
    //   defined, then 0d10 is invalid)
    let flag_mask = flag_int(interp, &cls, "_flag_mask_")?;
    let singles_mask = flag_int(interp, &cls, "_singles_mask_")?;
    let all_bits = flag_int(interp, &cls, "_all_bits_")?;
    let boundary = class_value(interp, &cls, "_boundary_")?;
    let strict = boundary_value(|s| s.strict.clone());
    let conform = boundary_value(|s| s.conform.clone());
    let eject = boundary_value(|s| s.eject.clone());
    let keep = boundary_value(|s| s.keep.clone());
    let mut current = value.clone();
    let mut changed = false;
    let not_all_bits = -&all_bits - PyBigInt::from(1);
    let out_of_range = !(not_all_bits <= n && n <= all_bits);
    if out_of_range || !(&n & (&all_bits ^ &flag_mask)).is_zero() {
        if same(&boundary, &strict) {
            return Err(strict_error(interp, &cls, &value, &n, &flag_mask)?);
        } else if same(&boundary, &conform) {
            n &= &flag_mask;
            changed = true;
        } else if same(&boundary, &eject) {
            return Ok(value);
        } else if same(&boundary, &keep) {
            if n.sign() == num_bigint::Sign::Minus {
                let limit = PyBigInt::from(1) << n.bits();
                let base = std::cmp::max(&all_bits + PyBigInt::from(1), limit);
                n = base + &n;
                changed = true;
            }
        } else {
            let message = format!(
                "{} unknown flag boundary {}",
                repr(interp, &cls)?,
                repr(interp, &boundary)?
            );
            return Err(value_error(interp, message));
        }
    }
    let mut neg_value: Option<Value> = None;
    if n.sign() == num_bigint::Sign::Minus {
        neg_value = Some(if changed {
            int_value(n.clone())
        } else {
            current.clone()
        });
        n = &all_bits + PyBigInt::from(1) + &n;
        changed = true;
    }
    if changed {
        current = int_value(n.clone());
    }
    // get members and unknown
    let unknown = &n & !&flag_mask;
    let aliases = &n & !&singles_mask;
    let member_value = &n & &singles_mask;
    if !unknown.is_zero() && !same(&boundary, &keep) {
        let message = format!(
            "{}({}) -->  unknown values {} [{}]",
            class_name(interp, &cls)?,
            repr(interp, &current)?,
            unknown,
            // `bin` here is the module's own two's-complement `bin()`
            bin_text(&unknown, None)
        );
        return Err(value_error(interp, message));
    }
    // normal Flag?
    let member_type = class_value(interp, &cls, "_member_type_")?;
    let pseudo_member = if same(&member_type, &object_class()) {
        // construct a singleton enum pseudo-member
        let object_new = interp.get_attr(&object_class(), "__new__")?;
        call(interp, object_new, std::slice::from_ref(&cls))?
    } else {
        let type_new = interp.get_attr(&member_type, "__new__")?;
        call(interp, type_new, &[cls.clone(), current.clone()])?
    };
    if !hasattr(interp, &pseudo_member, "_value_")? {
        setattr(interp, &pseudo_member, "_value_", current.clone())?;
    }
    if !member_value.is_zero() || !aliases.is_zero() {
        let mut members: Vec<Value> = Vec::new();
        let mut combined = PyBigInt::from(0);
        let iter_member = interp.get_attr(&cls, "_iter_member_")?;
        let iterated = call(interp, iter_member, &[int_value(member_value.clone())])?;
        for m in collect(interp, &iterated)? {
            let m_value = interp.get_attr(&m, "_value_")?;
            if let Some(v) = int_of(&m_value) {
                combined |= v;
            }
            members.push(m);
        }
        let mut full = n.clone();
        if !aliases.is_zero() {
            full = &member_value | &aliases;
            let member_map = class_value(interp, &cls, "_member_map_")?;
            for (_, pm) in dict_items(interp, &member_map)? {
                if members.iter().any(|m| same(m, &pm)) {
                    continue;
                }
                let pm_value = interp.get_attr(&pm, "_value_")?;
                let Some(pv) = int_of(&pm_value) else {
                    continue;
                };
                if !pv.is_zero() && (&pv & &full) == pv {
                    members.push(pm);
                    combined |= pv;
                }
            }
        }
        let unknown = &full ^ &combined;
        let mut names = Vec::with_capacity(members.len());
        for m in &members {
            let name = interp.get_attr(m, "_name_")?;
            names.push(str_of(interp, &name)?);
        }
        let mut name = names.join("|");
        if combined.is_zero() {
            setattr(interp, &pseudo_member, "_name_", Value::none())?;
        } else if !unknown.is_zero() && same(&boundary, &strict) {
            let message = format!("{}: no members with value {}", repr(interp, &cls)?, unknown);
            return Err(value_error(interp, message));
        } else {
            if !unknown.is_zero() {
                let numeric_repr = class_value(interp, &cls, "_numeric_repr_")?;
                let rendered = call(interp, numeric_repr, &[int_value(unknown)])?;
                name.push('|');
                name.push_str(&str_of(interp, &rendered)?);
            }
            setattr(interp, &pseudo_member, "_name_", Value::string(name))?;
        }
    } else {
        setattr(interp, &pseudo_member, "_name_", Value::none())?;
    }
    // use setdefault in case another thread already created a composite
    // with this value; note: zero is a special case -- always add it
    let value2member = class_value(interp, &cls, "_value2member_map_")?;
    let pseudo_member = call_method(
        interp,
        &value2member,
        "setdefault",
        &[current, pseudo_member],
    )?;
    if let Some(neg_value) = neg_value {
        dict_set(interp, &value2member, neg_value, pseudo_member.clone())?;
    }
    Ok(pseudo_member)
}

/// `Flag.__contains__(self, other)`: `self` has at least the same flags set
/// as `other`.
fn flag_contains(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag.__contains__", &["self", "other"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let other = bound.take_or_none(1);
    let cls = interp.get_attr(&this, "__class__")?;
    if !isinstance(interp, &other, &cls)? {
        let other_name = Value::string(class_qualname(interp, &type_of(&other))?);
        let self_name = Value::string(class_qualname(interp, &cls)?);
        let message = format!(
            "unsupported operand type(s) for 'in': {} and {}",
            repr(interp, &other_name)?,
            repr(interp, &self_name)?
        );
        return Err(type_error(interp, message));
    }
    let other_value = interp.get_attr(&other, "_value_")?;
    let self_value = interp.get_attr(&this, "_value_")?;
    let masked = interp.eval_binary(other_value.clone(), BinaryOp::BitAnd, self_value)?;
    Ok(Value::bool_(py_eq(interp, &masked, &other_value)?))
}

/// `Flag.__iter__(self)`: flags in definition order.
fn flag_iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag.__iter__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let value = interp.get_attr(&this, "_value_")?;
    let iter_member = interp.get_attr(&this, "_iter_member_")?;
    let iterated = call(interp, iter_member, &[value])?;
    let members = collect(interp, &iterated)?;
    Ok(generator(MapGen {
        items: members.into_iter(),
        map: identity_map,
        context: Value::none(),
    }))
}

/// `Flag.__len__(self)`: `self._value_.bit_count()`.
fn flag_len(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag.__len__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let value = interp.get_attr(&this, "_value_")?;
    call_method(interp, &value, "bit_count", &[])
}

/// `Flag.__repr__(self)`.
fn flag_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag.__repr__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let cls = type_of(&this);
    let cls_name = class_name(interp, &cls)?;
    let value = interp.get_attr(&this, "_value_")?;
    let rendered = value_repr(interp, &cls, &value)?;
    let name = interp.get_attr(&this, "_name_")?;
    if name.is_none() {
        Ok(Value::string(format!("<{cls_name}: {rendered}>")))
    } else {
        Ok(Value::string(format!(
            "<{cls_name}.{}: {rendered}>",
            percent_s(interp, &name)?
        )))
    }
}

/// `Flag.__str__(self)`.
fn flag_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag.__str__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let cls = type_of(&this);
    let cls_name = class_name(interp, &cls)?;
    let name = interp.get_attr(&this, "_name_")?;
    if name.is_none() {
        let value = interp.get_attr(&this, "_value_")?;
        Ok(Value::string(format!(
            "{cls_name}({})",
            repr(interp, &value)?
        )))
    } else {
        Ok(Value::string(format!(
            "{cls_name}.{}",
            percent_s(interp, &name)?
        )))
    }
}

/// `Flag.__bool__(self)`: `bool(self._value_)`.
fn flag_bool(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag.__bool__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let value = interp.get_attr(&this, "_value_")?;
    Ok(Value::bool_(truthy(interp, &value)?))
}

/// `Flag._get_value(self, flag)`.
fn flag_get_value_impl(interp: &mut Interpreter, this: &Value, flag: &Value) -> Result<Value> {
    let cls = member_class(interp, this)?;
    if isinstance(interp, flag, &cls)? {
        return member_slot(interp, flag, "_value_");
    }
    let member_type = class_value(interp, &cls, "_member_type_")?;
    if !same(&member_type, &object_class()) && isinstance(interp, flag, &member_type)? {
        return Ok(flag.clone());
    }
    Ok(Value::not_implemented())
}

/// `Flag._get_value(self, flag)` as a method.
fn flag_get_value(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag._get_value", &["self", "flag"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    let flag = bound.take_or_none(1);
    flag_get_value_impl(interp, &this, &flag)
}

/// `self._get_value(flag)` through the instance (overridable).
fn get_value_of(interp: &mut Interpreter, this: &Value, flag: &Value) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = this.kind() {
        let class = Rc::clone(&instance.borrow().class);
        if let Some(method) = lookup_class_attr(&class, "_get_value")
            && matches!(method.kind(), ValueKind::BuiltinFunction(name) if name == "enum.Flag._get_value")
        {
            return flag_get_value_impl(interp, this, flag);
        }
    }
    call_method(interp, this, "_get_value", std::slice::from_ref(flag))
}

/// Shared body of `Flag.__or__` / `__and__` / `__xor__` (and the reflected
/// aliases, which CPython binds to the very same functions).
fn flag_binary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    op: BinaryOp,
    symbol: &str,
) -> Result<Value> {
    let sig = Sig {
        qualname,
        params: &["self", "other"],
        posonly: 0,
        defaults: 0,
        var_pos: false,
        kwonly: &[],
        var_kw: false,
    };
    let mut bound = bind(interp, &sig, args)?;
    let this = bound.take_or_none(0);
    let other = bound.take_or_none(1);
    let other_value = get_value_of(interp, &this, &other)?;
    if other_value.is_not_implemented() {
        return Ok(Value::not_implemented());
    }
    for flag in [&this, &other] {
        if get_value_of(interp, &this, flag)?.is_none() {
            let message = format!(
                "'{}' cannot be combined with other flags with {symbol}",
                str_of(interp, flag)?
            );
            return Err(type_error(interp, message));
        }
    }
    let value = member_slot(interp, &this, "_value_")?;
    let combined = fast_bitop(&value, &other_value, op)
        .map_or_else(|| interp.eval_binary(value, op, other_value), Ok)?;
    let cls = member_class(interp, &this)?;
    call_enum_class(interp, &cls, combined)
}

/// `a <op> b` for two exact ints without dispatching through the VM.
fn fast_bitop(a: &Value, b: &Value, op: BinaryOp) -> Option<Value> {
    let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) else {
        return None;
    };
    Some(Value::int(match op {
        BinaryOp::BitOr => x | y,
        BinaryOp::BitAnd => x & y,
        BinaryOp::BitXor => x ^ y,
        _ => return None,
    }))
}

fn flag_or(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    flag_binary(interp, args, "Flag.__or__", BinaryOp::BitOr, "|")
}

fn flag_and(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    flag_binary(interp, args, "Flag.__and__", BinaryOp::BitAnd, "&")
}

fn flag_xor(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    flag_binary(interp, args, "Flag.__xor__", BinaryOp::BitXor, "^")
}

/// `Flag.__invert__(self)`.
fn flag_invert(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = sig("Flag.__invert__", &["self"], 0);
    let mut bound = bind(interp, &SIG, args)?;
    let this = bound.take_or_none(0);
    if get_value_of(interp, &this, &this)?.is_none() {
        let message = format!("'{}' cannot be inverted", str_of(interp, &this)?);
        return Err(type_error(interp, message));
    }
    let inverted = interp.get_attr(&this, "_inverted_")?;
    if !inverted.is_none() {
        return Ok(inverted);
    }
    let boundary = interp.get_attr(&this, "_boundary_")?;
    let value = interp.get_attr(&this, "_value_")?;
    let not_value = match int_of(&value) {
        Some(n) if matches!(value.kind(), ValueKind::Int(_) | ValueKind::BigInt(_)) => {
            int_value(!n)
        }
        _ => {
            let invert = interp.get_attr(&value, "__invert__")?;
            call(interp, invert, &[])?
        }
    };
    let cls = interp.get_attr(&this, "__class__")?;
    let keeps_bits = same(&boundary, &boundary_value(|s| s.eject.clone()))
        || same(&boundary, &boundary_value(|s| s.keep.clone()));
    let result = if keeps_bits {
        call_enum_class(interp, &cls, not_value)?
    } else {
        let singles = interp.get_attr(&this, "_singles_mask_")?;
        let masked = interp.eval_binary(singles, BinaryOp::BitAnd, not_value)?;
        call_enum_class(interp, &cls, masked)?
    };
    setattr(interp, &this, "_inverted_", result.clone())?;
    Ok(result)
}
