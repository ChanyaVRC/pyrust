// C3 linearisation helpers behind `functools.singledispatch`.
//
// These are direct ports of `functools._c3_merge`, `_c3_mro`, `_compose_mro`
// and `_find_impl` from CPython 3.12.3. They resolve the implementation for a
// class by merging its real `__mro__` with the registered abstract base
// classes (including virtual subclasses recorded through `ABCMeta.register`).

fn sd_call_builtin(interp: &mut Interpreter, name: &'static str, args: &[Value]) -> Result<Value> {
    let call_args: Vec<ExpandedCallArg> = args
        .iter()
        .map(|value| ExpandedCallArg {
            name: None,
            value: value.clone(),
        })
        .collect();
    interp.call_function_expanded(Value::builtin_function(name), &call_args)
}

fn sd_issubclass(interp: &mut Interpreter, cls: &Value, base: &Value) -> Result<bool> {
    let result = sd_call_builtin(interp, "issubclass", &[cls.clone(), base.clone()])?;
    interp.truthy_value(&result)
}

fn sd_has_attr(interp: &mut Interpreter, value: &Value, name: &str) -> Result<bool> {
    match interp.get_attr(value, name) {
        Ok(_) => Ok(true),
        Err(error) if error.class_name_is("AttributeError") => Ok(false),
        Err(error) => Err(error),
    }
}

/// Read a class attribute that holds a tuple/list of classes.
fn sd_class_tuple(interp: &mut Interpreter, value: &Value, name: &str) -> Result<Vec<Value>> {
    let attr = match interp.get_attr(value, name) {
        Ok(attr) => attr,
        // Opaque runtime types (e.g. `list_iterator`) expose no `__mro__`; they
        // behave as direct subclasses of `object`.
        Err(error) if error.class_name_is("AttributeError") && name == "__mro__" => {
            let object = Value::py_class(object_class_singleton());
            return Ok(if value.is_identical_to(&object) {
                vec![object]
            } else {
                vec![value.clone(), object]
            });
        }
        Err(error) if error.class_name_is("AttributeError") && name == "__bases__" => {
            return Ok(vec![Value::py_class(object_class_singleton())]);
        }
        Err(error) => return Err(error),
    };
    let listed = sd_call_builtin(interp, "list", &[attr])?;
    sd_list_items(&listed)
}

fn sd_list_items(value: &Value) -> Result<Vec<Value>> {
    value
        .as_list()
        .map(|items| items.to_vec())
        .ok_or_else(|| internal("singledispatch"))
}

fn sd_contains(items: &[Value], needle: &Value) -> bool {
    items.iter().any(|item| item.is_identical_to(needle))
}

fn sd_runtime_error(message: String) -> PyError {
    PyError::named("RuntimeError", message)
}

/// `functools._c3_merge(sequences)`.
fn sd_c3_merge(mut sequences: Vec<Vec<Value>>) -> Result<Vec<Value>> {
    let mut result: Vec<Value> = Vec::new();
    loop {
        sequences.retain(|sequence| !sequence.is_empty());
        if sequences.is_empty() {
            return Ok(result);
        }
        let candidate = sequences
            .iter()
            .map(|sequence| &sequence[0])
            .find(|candidate| {
                !sequences
                    .iter()
                    .any(|other| sd_contains(&other[1..], candidate))
            })
            .cloned();
        let Some(candidate) = candidate else {
            return Err(sd_runtime_error("Inconsistent hierarchy".to_string()));
        };
        result.push(candidate.clone());
        for sequence in &mut sequences {
            if sequence[0].is_identical_to(&candidate) {
                sequence.remove(0);
            }
        }
    }
}

/// `functools._c3_mro(cls, abcs=None)`.
fn sd_c3_mro(interp: &mut Interpreter, cls: &Value, abcs: Vec<Value>) -> Result<Vec<Value>> {
    let bases = sd_class_tuple(interp, cls, "__bases__")?;
    // Bases up to the last explicit ABC are considered first.
    let mut boundary = 0;
    for (index, base) in bases.iter().rev().enumerate() {
        if sd_has_attr(interp, base, "__abstractmethods__")? {
            boundary = bases.len() - index;
            break;
        }
    }
    let mut abcs = abcs;
    let explicit_bases = bases[..boundary].to_vec();
    let other_bases = bases[boundary..].to_vec();
    let mut abstract_bases: Vec<Value> = Vec::new();
    for base in &abcs {
        if !sd_issubclass(interp, cls, base)? {
            continue;
        }
        let mut introduced_by_base = false;
        for parent in &bases {
            if sd_issubclass(interp, parent, base)? {
                introduced_by_base = true;
                break;
            }
        }
        // `cls` is the class that introduces the behaviour of this abstract base.
        if !introduced_by_base {
            abstract_bases.push(base.clone());
        }
    }
    for base in &abstract_bases {
        if let Some(position) = abcs.iter().position(|item| item.is_identical_to(base)) {
            abcs.remove(position);
        }
    }
    let mut sequences: Vec<Vec<Value>> = vec![vec![cls.clone()]];
    for group in [&explicit_bases, &abstract_bases, &other_bases] {
        for base in group {
            sequences.push(sd_c3_mro(interp, base, abcs.clone())?);
        }
    }
    sequences.push(explicit_bases);
    sequences.push(abstract_bases);
    sequences.push(other_bases);
    sd_c3_merge(sequences)
}

fn sd_is_generic_alias(value: &Value) -> bool {
    pyrust_core::error_type_name(value) == "GenericAlias"
}

/// `functools._compose_mro(cls, types)`.
fn sd_compose_mro(interp: &mut Interpreter, cls: &Value, types: Vec<Value>) -> Result<Vec<Value>> {
    let bases = sd_class_tuple(interp, cls, "__mro__")?;
    // Drop entries already present in the MRO or unrelated to `cls`.
    let mut related: Vec<Value> = Vec::new();
    for candidate in types {
        if sd_contains(&bases, &candidate)
            || !sd_has_attr(interp, &candidate, "__mro__")?
            || sd_is_generic_alias(&candidate)
            || !sd_issubclass(interp, cls, &candidate)?
        {
            continue;
        }
        related.push(candidate);
    }
    // Drop entries that are strict bases of other entries; they end up in the MRO anyway.
    let mut types: Vec<Value> = Vec::new();
    for candidate in &related {
        let mut is_strict_base = false;
        for other in &related {
            if candidate.is_identical_to(other) {
                continue;
            }
            if sd_contains(&sd_class_tuple(interp, other, "__mro__")?, candidate) {
                is_strict_base = true;
                break;
            }
        }
        if !is_strict_base {
            types.push(candidate.clone());
        }
    }
    // Subclasses of the ABCs in `types` which `cls` also implements stabilise the ABC order.
    let mut mro: Vec<Value> = Vec::new();
    for typ in &types {
        let subclasses_method = interp.get_attr(typ, "__subclasses__")?;
        let subclasses = interp.call_function_expanded(subclasses_method, &[])?;
        let subclasses = sd_call_builtin(interp, "list", &[subclasses])?;
        let subclasses = sd_list_items(&subclasses)?;
        let mut found: Vec<Vec<Value>> = Vec::new();
        for sub in &subclasses {
            if sd_contains(&bases, sub) || !sd_issubclass(interp, cls, sub)? {
                continue;
            }
            let sub_mro = sd_class_tuple(interp, sub, "__mro__")?;
            found.push(
                sub_mro
                    .into_iter()
                    .filter(|item| sd_contains(&types, item))
                    .collect(),
            );
        }
        if found.is_empty() {
            mro.push(typ.clone());
            continue;
        }
        // Favour subclasses with the biggest number of useful bases.
        found.sort_by_key(|sub| std::cmp::Reverse(sub.len()));
        for sub in found {
            for subcls in sub {
                if !sd_contains(&mro, &subcls) {
                    mro.push(subcls);
                }
            }
        }
    }
    sd_c3_mro(interp, cls, mro)
}

/// `functools._find_impl(cls, registry)`.
fn sd_find_impl(interp: &mut Interpreter, cls: &Value, registry: &Value) -> Result<Value> {
    let keys = sd_call_builtin(interp, "list", std::slice::from_ref(registry))?;
    let keys = sd_list_items(&keys)?;
    let mro = sd_compose_mro(interp, cls, keys)?;
    let cls_mro = sd_class_tuple(interp, cls, "__mro__")?;
    let mut found: Option<(Value, Value)> = None;
    for typ in mro {
        let key = interp.value_to_pykey(&typ)?;
        let registered = interp.dict_lookup(registry, &key)?.map(|(_, value)| value);
        if let Some((matched, _)) = &found {
            // An implicit ABC with another unrelated, equally specific implicit
            // ABC: refuse to guess.
            if registered.is_some()
                && !sd_contains(&cls_mro, &typ)
                && !sd_contains(&cls_mro, matched)
                && !sd_issubclass(interp, matched, &typ)?
            {
                let left = sd_call_builtin(interp, "str", std::slice::from_ref(matched))?;
                let right = sd_call_builtin(interp, "str", std::slice::from_ref(&typ))?;
                return Err(sd_runtime_error(format!(
                    "Ambiguous dispatch: {} or {}",
                    left.as_str().unwrap_or_default(),
                    right.as_str().unwrap_or_default()
                )));
            }
            break;
        }
        if let Some(implementation) = registered {
            found = Some((typ, implementation));
        }
    }
    Ok(found.map_or_else(Value::none, |(_, implementation)| implementation))
}

fn sd_arity_error(fn_name: &str, expected: usize, given: usize) -> PyError {
    PyError::named(
        "TypeError",
        format!(
            "{fn_name}() takes exactly {expected} argument{} ({given} given)",
            if expected == 1 { "" } else { "s" }
        ),
    )
}
