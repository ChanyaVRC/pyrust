/// Homogeneous inline-`int` lane: returns the extreme `i48` value, or `None`
/// as soon as any element is not an inline `i48` int (bool, wide int, BigInt,
/// float, ...), so the generic comparator keeps every other case.
/// Only a strictly greater/less element replaces the best, matching CPython's
/// first-extreme rule.
#[inline]
fn min_max_inline_int_lane(mut best: i64, rest: &[Value], is_max: bool) -> Option<Value> {
    if is_max {
        for value in rest {
            let current = value.as_inline_int()?;
            if current > best {
                best = current;
            }
        }
    } else {
        for value in rest {
            let current = value.as_inline_int()?;
            if current < best {
                best = current;
            }
        }
    }
    Some(Value::int(best))
}

/// Homogeneous `float` lane with IEEE `>` / `<` semantics: a NaN never
/// replaces the best and a NaN best is never replaced (`max([nan, 1.0])` is
/// `nan`, `max([1.0, nan])` is `1.0`), exactly as CPython's loop behaves.
/// Returning the winning `&Value` preserves signed zeros (`-0.0` vs `0.0`)
/// and minted NaN object identity.
#[inline]
fn min_max_float_lane<'a>(
    mut best: f64,
    mut best_val: &'a Value,
    rest: &'a [Value],
    is_max: bool,
) -> Option<Value> {
    if is_max {
        for value in rest {
            let current = value.as_float()?;
            if current > best {
                best = current;
                best_val = value;
            }
        }
    } else {
        for value in rest {
            let current = value.as_float()?;
            if current < best {
                best = current;
                best_val = value;
            }
        }
    }
    Some(best_val.clone())
}

fn min_max_primitive_slice(items: &[Value], is_max: bool) -> Option<Result<Value>> {
    let first = items.first()?;
    if let Some(best) = first.as_inline_int() {
        if let Some(result) = min_max_inline_int_lane(best, &items[1..], is_max) {
            return Some(Ok(result));
        }
    } else if let Some(best) = first.as_float()
        && let Some(result) = min_max_float_lane(best, first, &items[1..], is_max)
    {
        return Some(Ok(result));
    }
    if items
        .iter()
        .any(|value| matches!(value.kind(), ValueKind::PyInstance(_)))
    {
        return None;
    }
    let op = if is_max { ">" } else { "<" };
    let mut best = &items[0];
    for value in &items[1..] {
        match compare_values_with_op(value, best, op) {
            Ok(ordering) => {
                let take = if is_max {
                    ordering == std::cmp::Ordering::Greater
                } else {
                    ordering == std::cmp::Ordering::Less
                };
                if take {
                    best = value;
                }
            }
            // The interpreter-free comparator cannot see a PyInstance nested
            // inside a list/tuple.  Retry only that TypeError through
            // `min_max_take`; semantic failures such as RecursionError
            // must propagate without a second comparison pass.
            Err(error) => {
                if matches!(error.kind(), pyrust_core::PyErrorKind::Named(class, _) if class.as_ref() == "TypeError")
                {
                    return None;
                }
                return Some(Err(error));
            }
        }
    }
    Some(Ok(best.clone()))
}

/// Whether `candidate` replaces `best`: `candidate > best` for `max`,
/// `candidate < best` for `min`.
///
/// A user-class operand gets CPython's single `PyObject_RichCompareBool(item,
/// best, op)` (forward dunder, then the reflected one on `NotImplemented`);
/// the three-way comparator would add a second `best OP item` probe and
/// double-count user `__lt__` / `__gt__` calls.  Comparison protocol
/// ownership otherwise stays in the runtime: its first branch is still the
/// interpreter-free primitive comparator.
fn min_max_take(
    interp: &mut crate::Interpreter,
    candidate: &Value,
    best: &Value,
    is_max: bool,
) -> Result<bool> {
    if matches!(candidate.kind(), ValueKind::PyInstance(_))
        || matches!(best.kind(), ValueKind::PyInstance(_))
    {
        let op = if is_max { BinaryOp::Gt } else { BinaryOp::Lt };
        let result = interp.eval_binary(candidate.clone(), op, best.clone())?;
        return interp.truthy_value(&result);
    }
    let ordering = if is_max {
        interp.richcmp_order_gt(candidate, best)?
    } else {
        interp.richcmp_order(candidate, best)?
    };
    Ok(if is_max {
        ordering == std::cmp::Ordering::Greater
    } else {
        ordering == std::cmp::Ordering::Less
    })
}

fn min_max_sequence_fast(value: &Value, is_max: bool) -> Option<Result<Value>> {
    if let Some(result) = value.list_with(|items| min_max_primitive_slice(items, is_max)) {
        return result;
    }
    if let Some(items) = value.as_tuple() {
        return min_max_primitive_slice(items, is_max);
    }
    None
}

/// Allocation-free reduction for `min(a, b, ...)` / `max(a, b, ...)` with two
/// or more positional arguments and no keywords (CPython `min_max`'s
/// `PyTuple_GET_SIZE(args) > 1` shape: the arguments *are* the iterable).
///
/// Keeps CPython's exact comparison shape: each later argument is compared
/// against the current best as `candidate OP best` (`>` for `max`, `<` for
/// `min`), strictly, so the first extreme wins ties, and the first comparison
/// error propagates immediately.  Only two exact pairs bypass the generic
/// comparator, both with the same result as their rich comparison:
/// inline `i48` ints (never `bool`, wide ints or subclasses) and exact
/// floats (IEEE `>` / `<`: NaN on either side never replaces the best, `-0.0`
/// and `0.0` compare equal).  Every other pair, including int/float mixes,
/// goes through one boolean rich comparison (`eval_binary`), so user `__lt__` / `__gt__` overrides,
/// reflected fallbacks and `TypeError` wording are untouched.
#[inline]
fn min_max_positional(
    interp: &mut crate::Interpreter,
    args: &[ExpandedCallArg],
    is_max: bool,
) -> Result<Value> {
    let mut best = &args[0].value;
    for arg in &args[1..] {
        let candidate = &arg.value;
        let take = if let (Some(c), Some(b)) = (candidate.as_inline_int(), best.as_inline_int()) {
            if is_max { c > b } else { c < b }
        } else if let (Some(c), Some(b)) = (candidate.as_float(), best.as_float()) {
            if is_max { c > b } else { c < b }
        } else {
            // CPython: `PyObject_RichCompareBool(item, best, op)` — exactly one
            // `item OP best` rich comparison (forward dunder, then the
            // reflected one on `NotImplemented`) and a truthiness test.  The
            // three-way comparator would add a second `best OP item`
            // probe whenever the first answer is false.
            let op = if is_max { BinaryOp::Gt } else { BinaryOp::Lt };
            let result = interp.eval_binary(candidate.clone(), op, best.clone())?;
            interp.truthy_value(&result)?
        };
        if take {
            best = candidate;
        }
    }
    Ok(best.clone())
}

fn min_max_impl(
    interp: &mut crate::Interpreter,
    args: &[ExpandedCallArg],
    is_max: bool,
    fn_name: &str,
) -> Result<Value> {
    if args.len() == 1
        && args[0].name.is_none()
        && let Some(output) = min_max_sequence_fast(&args[0].value, is_max)
    {
        return output;
    }
    if args.len() >= 2 && args.iter().all(|arg| arg.name.is_none()) {
        return min_max_positional(interp, args, is_max);
    }
    let positional: Vec<&ExpandedCallArg> = args.iter().filter(|arg| arg.name.is_none()).collect();
    if positional.is_empty() {
        return Err(PyError::named(
            "TypeError",
            format!("{fn_name} expected at least 1 argument, got 0"),
        ));
    }
    let key_fn = args
        .iter()
        .find(|arg| arg.name.as_deref() == Some("key"))
        .map(|arg| arg.value.clone())
        .filter(|value| !value.is_none());
    let default_value = args
        .iter()
        .find(|arg| arg.name.as_deref() == Some("default"))
        .map(|arg| arg.value.clone());
    for arg in args.iter().filter(|arg| arg.name.is_some()) {
        if arg.name.as_deref() != Some("key") && arg.name.as_deref() != Some("default") {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "'{}' is an invalid keyword argument for {fn_name}()",
                    arg.name.as_ref().unwrap()
                ),
            ));
        }
    }
    if key_fn.is_none()
        && positional.len() == 1
        && let Some(output) = min_max_sequence_fast(&positional[0].value, is_max)
    {
        return output;
    }
    if positional.len() > 1 && default_value.is_some() {
        return Err(PyError::named(
            "TypeError",
            format!("Cannot specify a default for {fn_name}() with multiple positional arguments"),
        ));
    }
    if let Some(key_fn) = key_fn.as_ref()
        && positional.len() == 1
    {
        let mut iterator = ConsumerIterator::new(interp, &positional[0].value)?;
        let Some(mut best_value) = iterator.next(interp)? else {
            if let Some(default) = default_value {
                return Ok(default);
            }
            return Err(PyError::named(
                "ValueError",
                format!("{fn_name}() iterable argument is empty"),
            ));
        };
        let mut best_key = interp.call_function_expanded(
            key_fn.clone(),
            &[ExpandedCallArg {
                name: None,
                value: best_value.clone(),
            }],
        )?;
        while let Some(candidate_value) = iterator.next(interp)? {
            let candidate_key = interp.call_function_expanded(
                key_fn.clone(),
                &[ExpandedCallArg {
                    name: None,
                    value: candidate_value.clone(),
                }],
            )?;
            if min_max_take(interp, &candidate_key, &best_key, is_max)? {
                best_key = candidate_key;
                best_value = candidate_value;
            }
        }
        return Ok(best_value);
    }
    if key_fn.is_none() && positional.len() == 1 {
        let mut iterator = ConsumerIterator::new(interp, &positional[0].value)?;
        let Some(mut best_value) = iterator.next(interp)? else {
            if let Some(default) = default_value {
                return Ok(default);
            }
            return Err(PyError::named(
                "ValueError",
                format!("{fn_name}() iterable argument is empty"),
            ));
        };
        while let Some(candidate_value) = iterator.next(interp)? {
            let ordering = min_max_compare(interp, &candidate_value, &best_value, is_max)?;
            if (is_max && ordering == std::cmp::Ordering::Greater)
                || (!is_max && ordering == std::cmp::Ordering::Less)
            {
                best_value = candidate_value;
            }
        }
        return Ok(best_value);
    }
    let items = if positional.len() == 1 {
        interp.collect_iterable(&positional[0].value)?
    } else {
        positional.iter().map(|arg| arg.value.clone()).collect()
    };
    if items.is_empty() {
        if let Some(default) = default_value {
            return Ok(default);
        }
        return Err(PyError::named(
            "ValueError",
            format!("{fn_name}() iterable argument is empty"),
        ));
    }
    if let Some(key_fn) = key_fn {
        let mut keyed = Vec::with_capacity(items.len());
        for value in items {
            let key = interp.call_function_expanded(
                key_fn.clone(),
                &[ExpandedCallArg {
                    name: None,
                    value: value.clone(),
                }],
            )?;
            keyed.push((key, value));
        }
        let mut result_error = None;
        let result = keyed
            .into_iter()
            .reduce(|best, candidate| {
                if result_error.is_some() {
                    return best;
                }
                match min_max_take(interp, &candidate.0, &best.0, is_max) {
                    Ok(true) => candidate,
                    Ok(false) => best,
                    Err(error) => {
                        result_error = Some(error);
                        best
                    }
                }
            })
            .unwrap();
        if let Some(error) = result_error {
            return Err(error);
        }
        Ok(result.1)
    } else {
        let mut result_error = None;
        let result = items
            .into_iter()
            .reduce(|best, candidate| {
                if result_error.is_some() {
                    return best;
                }
                match min_max_take(interp, &candidate, &best, is_max) {
                    Ok(true) => candidate,
                    Ok(false) => best,
                    Err(error) => {
                        result_error = Some(error);
                        best
                    }
                }
            })
            .unwrap();
        if let Some(error) = result_error {
            return Err(error);
        }
        Ok(result)
    }
}
