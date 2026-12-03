// Cache storage, wrapper construction, counters, and CacheInfo creation.

fn lru_cache_value(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<Value> {
    let cache = inst
        .borrow()
        .attrs
        .get("_cache")
        .cloned()
        .ok_or_else(|| internal(fn_name))?;
    if !cache.is_dict() {
        return Err(internal(fn_name));
    }
    Ok(cache)
}

fn decode_cache_entry(
    entry: Value,
    bounded: bool,
    fn_name: &str,
) -> Result<(Value, Option<usize>)> {
    if !bounded {
        return Ok((entry, None));
    }
    let ValueKind::Tuple(items) = entry.kind() else {
        return Err(internal(fn_name));
    };
    if items.len() != 2 {
        return Err(internal(fn_name));
    }
    let node_id = match items[1].kind() {
        ValueKind::Int(index) if index >= 0 => index as usize,
        _ => return Err(internal(fn_name)),
    };
    Ok((items[0].clone(), Some(node_id)))
}

/// Insert a miss result and, for a bounded cache, evict the LRU entry.
///
/// The wrapped function may recursively call the wrapper or clear its cache,
/// so the live cache is re-fetched and the key rechecked before mutation.
fn insert_cache(
    interp: &mut Interpreter,
    inst: &Rc<RefCell<PyInstance>>,
    key: PyKey,
    value: Value,
    maxsize: Option<i64>,
    fn_name: &str,
) -> Result<()> {
    let cache = lru_cache_value(inst, fn_name)?;
    if interp.dict_lookup(&cache, &key)?.is_some() {
        return Ok(());
    }

    let Some(maxsize) = maxsize else {
        cache
            .dict_with_mut(|dict| {
                dict.insert(key, value);
            })
            .ok_or_else(|| internal(fn_name))?;
        return Ok(());
    };
    debug_assert!(maxsize > 0);

    let current_len = cache.as_dict().map(|dict| dict.len()).unwrap_or(0);
    if current_len >= maxsize as usize {
        let evicted = with_lru_links(inst, fn_name, LruLinks::pop_lru)?;
        if let Some(evicted) = evicted {
            cache
                .dict_with_mut(|dict| {
                    // Cache order is private; swap removal keeps eviction O(1).
                    dict.swap_remove(&evicted);
                })
                .ok_or_else(|| internal(fn_name))?;
        }
    }

    let node_id = with_lru_links(inst, fn_name, |links| links.insert_mru(key.clone()))?;
    let entry = Value::tuple(vec![value, Value::int(node_id as i64)]);
    cache
        .dict_with_mut(|dict| {
            dict.insert(key, entry);
        })
        .ok_or_else(|| internal(fn_name))?;
    Ok(())
}

/// Construct a cache wrapper with its private state initialized.
fn make_lru_wrapper(
    wrapper_class: Rc<RefCell<PyClass>>,
    cache_info_class: Value,
    func: Value,
    maxsize: Option<i64>,
    typed: bool,
    params: LruParams,
) -> Value {
    let mut attrs = InstanceAttrs::new();
    attrs.insert("__wrapped__", func.clone());
    attrs.insert("_func", func);
    attrs.insert("_maxsize", maxsize.map_or_else(Value::none, Value::int));
    attrs.insert("_typed", Value::bool_(typed));
    attrs.insert("_maxsize_param", params.maxsize);
    attrs.insert("_typed_param", params.typed);
    attrs.insert("_cache", Value::dict(PyDict::default()));
    attrs.insert("_links", lru_links_value());
    attrs.insert("_hits", Value::int(0));
    attrs.insert("_misses", Value::int(0));
    attrs.insert("_cache_info_class", cache_info_class);
    make_instance_with_class(wrapper_class, attrs)
}

/// `update_wrapper(_lru_cache_wrapper(user_function, ...), user_function)`:
/// CPython's `lru_cache` / `cache` copy `__module__`, `__name__`,
/// `__qualname__`, `__doc__` and `__dict__` onto the wrapper.
fn make_updated_lru_wrapper(
    interp: &mut Interpreter,
    wrapper_class: Rc<RefCell<PyClass>>,
    cache_info_class: Value,
    func: Value,
    maxsize: Option<i64>,
    typed: bool,
    params: LruParams,
) -> Result<Value> {
    if !value_is_callable(interp, &func)? {
        return Err(PyError::named(
            "TypeError",
            "the first argument must be callable".to_string(),
        ));
    }
    let wrapper = make_lru_wrapper(
        wrapper_class,
        cache_info_class,
        func.clone(),
        maxsize,
        typed,
        params,
    );
    do_update_wrapper_with(interp, &wrapper, &func, None, None)?;
    Ok(wrapper)
}

/// Construct the decorator returned by `lru_cache(maxsize=N)`.
fn make_lru_factory(
    generation: &Value,
    factory_class: Rc<RefCell<PyClass>>,
    maxsize: Option<i64>,
    typed: bool,
    params: LruParams,
) -> Value {
    let mut attrs = InstanceAttrs::new();
    attrs.insert("_maxsize", maxsize.map_or_else(Value::none, Value::int));
    attrs.insert("_typed", Value::bool_(typed));
    attrs.insert("_maxsize_param", params.maxsize);
    attrs.insert("_typed_param", params.typed);
    attrs.insert("_generation", generation.clone());
    make_instance_with_class(factory_class, attrs)
}

fn bump_counter(inst: &Rc<RefCell<PyInstance>>, key: &str) {
    let mut borrow = inst.borrow_mut();
    let current = match borrow.attrs.get(key).map(|value| value.kind()) {
        Some(ValueKind::Int(value)) => value,
        _ => 0,
    };
    borrow
        .attrs
        .insert(key, Value::int(current.wrapping_add(1)));
}

fn counter_value(attrs: &InstanceAttrs, key: &str) -> i64 {
    match attrs.get(key).map(|value| value.kind()) {
        Some(ValueKind::Int(value)) => value,
        _ => 0,
    }
}

/// Build a `CacheInfo(hits, misses, maxsize, currsize)` tuple subclass.
fn make_cache_info(
    interp: &mut Interpreter,
    class: Value,
    hits: i64,
    misses: i64,
    maxsize: Value,
    currsize: i64,
) -> Result<Value> {
    interp.call_function_expanded(
        class,
        &[
            ExpandedCallArg {
                name: None,
                value: Value::int(hits),
            },
            ExpandedCallArg {
                name: None,
                value: Value::int(misses),
            },
            ExpandedCallArg {
                name: None,
                value: maxsize,
            },
            ExpandedCallArg {
                name: None,
                value: Value::int(currsize),
            },
        ],
    )
}

const LRU_MAXSIZE_ERROR: &str = "Expected first argument to be an integer, a callable, or None";

/// `lru_cache(maxsize=128, typed=False)` argument handling, mirroring
/// `functools.lru_cache`: an integer (negative clamps to `0`), `None`
/// (unbounded) or — only while `typed` is a `bool` — the decorated callable.
fn lru_cache_entry(
    interp: &mut Interpreter,
    generation: &Value,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let mut maxsize_arg: Option<Value> = None;
    let mut typed_arg: Option<Value> = None;
    let mut positional = 0usize;
    for argument in args {
        match argument.name.as_deref() {
            None => {
                positional += 1;
                match positional {
                    1 => maxsize_arg = Some(argument.value.clone()),
                    2 => typed_arg = Some(argument.value.clone()),
                    _ => {}
                }
            }
            Some("maxsize") | Some("typed") => {}
            Some(other) => {
                return Err(PyError::named(
                    "TypeError",
                    format!("{fn_name}() got an unexpected keyword argument '{other}'"),
                ));
            }
        }
    }
    if positional > 2 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{fn_name}() takes from 0 to 2 positional arguments but {positional} were given"
            ),
        ));
    }
    for (name, slot, taken) in [
        ("maxsize", &mut maxsize_arg, positional >= 1),
        ("typed", &mut typed_arg, positional >= 2),
    ] {
        for argument in args {
            if argument.name.as_deref() == Some(name) {
                if taken {
                    return Err(PyError::named(
                        "TypeError",
                        format!("{fn_name}() got multiple values for argument '{name}'"),
                    ));
                }
                *slot = Some(argument.value.clone());
            }
        }
    }

    let maxsize_value = maxsize_arg.unwrap_or_else(|| Value::int(128));
    let typed_value = typed_arg.unwrap_or_else(|| Value::bool_(false));
    let typed_is_bool = matches!(typed_value.kind(), ValueKind::Bool(_));
    let typed = interp.truthy_value(&typed_value)?;

    // Instances of `int` subclasses behave as their integer value.
    let maxsize_value = if matches!(
        maxsize_value.kind(),
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) | ValueKind::None
    ) {
        maxsize_value
    } else {
        let int_class = value_class(&Value::int(0));
        let is_int = sd_call_builtin(interp, "isinstance", &[maxsize_value.clone(), int_class])?;
        if interp.truthy_value(&is_int)? {
            sd_call_builtin(interp, "int", std::slice::from_ref(&maxsize_value))?
        } else {
            maxsize_value
        }
    };
    let maxsize_param = match maxsize_value.kind() {
        ValueKind::Int(n) if n < 0 => Value::int(0),
        ValueKind::BigInt(big) if big.sign() == num_bigint::Sign::Minus => Value::int(0),
        _ => maxsize_value.clone(),
    };
    let maxsize: Option<i64> = match maxsize_value.kind() {
        ValueKind::Int(n) => Some(n.max(0)),
        ValueKind::Bool(flag) => Some(i64::from(flag)),
        ValueKind::BigInt(big) => {
            if big.sign() == num_bigint::Sign::Minus {
                Some(0)
            } else {
                return Err(PyError::named(
                    "OverflowError",
                    "cannot fit 'int' into an index-sized integer".to_string(),
                ));
            }
        }
        _ if typed_is_bool && value_is_callable(interp, &maxsize_value)? => {
            let (wrapper_class, cache_info_class) = lru_wrapper_classes(interp, generation)?;
            return make_updated_lru_wrapper(
                interp,
                wrapper_class,
                cache_info_class,
                maxsize_value.clone(),
                Some(128),
                typed,
                LruParams {
                    maxsize: Value::int(128),
                    typed: typed_value,
                },
            );
        }
        ValueKind::None => None,
        _ => return Err(PyError::named("TypeError", LRU_MAXSIZE_ERROR.to_string())),
    };
    let factory_class = lru_factory_class(interp, generation)?;
    Ok(make_lru_factory(
        generation,
        factory_class,
        maxsize,
        typed,
        LruParams {
            maxsize: maxsize_param,
            typed: typed_value,
        },
    ))
}

/// The exact `maxsize` / `typed` objects `cache_parameters()` reports.
struct LruParams {
    maxsize: Value,
    typed: Value,
}
