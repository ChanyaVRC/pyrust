/// Python-visible `__reduce__` / `__setstate__` surface of the concrete
/// built-in iterators whose cursor lives directly in a `GeneratorCell`
/// (issue #3754, M52).
///
/// The typed reductions for `bytearray_iterator`, the deque iterators,
/// `reversed`, and the legacy `__getitem__` cursor stay in their own modules.
/// This file covers everything else CPython 3.12.3 can reduce:
///
/// * `list_iterator`, `tuple_iterator`, `str_iterator`, `bytes_iterator`,
///   `list_reverseiterator`, `range_iterator`, `longrange_iterator` and `zip`
///   (strictness) also accept `__setstate__`;
/// * the set / dict cursors, `callable_iterator`, `enumerate`, `map` and
///   `filter` reduce but have no `__setstate__`;
/// * `memory_iterator` exposes the reducer slot only to refuse it.
///
/// Whatever is not listed here (real generators, coroutines, provider
/// iterators) keeps its existing surface: generators must stay unpicklable.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IteratorPickleSurface {
    /// `__reduce__` / `__reduce_ex__` only.
    Reduce,
    /// `__reduce__` / `__reduce_ex__` plus `__setstate__`.
    ReduceAndSetstate,
}

/// The iterator type name CPython gives `iter(memoryview(...))`. It is the one
/// built-in iterator whose reduction is an outright refusal.
const MEMORY_ITERATOR: &str = "memory_iterator";

fn frame_pickle_surface(frame: &NativeIterFrame) -> Option<IteratorPickleSurface> {
    // Typed classes (bytearray, deque, generic reversed) own their reduction,
    // and a generator-policy frame is a real generator.
    if frame.class.is_some() || matches!(frame.copy_policy, NativeIterCopyPolicy::Generator) {
        return None;
    }
    let sequence_shaped = matches!(
        frame.source,
        NativeIterSource::Indexed(_)
            | NativeIterSource::ReverseIndexed { .. }
            | NativeIterSource::Bytes(_)
            | NativeIterSource::String { .. }
            | NativeIterSource::Exhausted { .. }
    ) && matches!(
        frame.type_name,
        "list_iterator"
            | "tuple_iterator"
            | "str_iterator"
            | "str_ascii_iterator"
            | "bytes_iterator"
            | "list_reverseiterator"
    );
    Some(if sequence_shaped {
        IteratorPickleSurface::ReduceAndSetstate
    } else {
        IteratorPickleSurface::Reduce
    })
}

/// Which pickling methods `value` exposes, or `None` when it is not one of the
/// iterators this module reduces.
pub(crate) fn builtin_iterator_pickle_surface(value: &Value) -> Option<IteratorPickleSurface> {
    let ValueKind::Generator(cell) = value.kind() else {
        return None;
    };
    if cell.kind().frame_type_name().is_some() {
        return None;
    }
    let borrow = cell.try_borrow().ok()?;
    if let Some(frame) = borrow.downcast_ref::<NativeIterFrame>() {
        return frame_pickle_surface(frame);
    }
    if borrow.downcast_ref::<RangeIter>().is_some()
        || borrow.downcast_ref::<BigRangeIter>().is_some()
        || borrow.downcast_ref::<ZipIter>().is_some()
    {
        return Some(IteratorPickleSurface::ReduceAndSetstate);
    }
    if borrow.downcast_ref::<CallableIter>().is_some()
        || borrow.downcast_ref::<MapIter>().is_some()
        || borrow.downcast_ref::<FilterIter>().is_some()
        || borrow.downcast_ref::<EnumerateIter>().is_some()
    {
        return Some(IteratorPickleSurface::Reduce);
    }
    None
}

/// The empty carrier an observed-exhausted iterator reduces through. CPython
/// releases the source once `next()` reports exhaustion, so each iterator
/// family substitutes its own empty sequence.
fn exhausted_frame_reduction(frame: &NativeIterFrame) -> Value {
    let iter = Value::builtin_function("iter");
    let (constructor, empty) = match frame.type_name {
        "list_reverseiterator" => (
            Value::py_class(BuiltinTypeClass::Reversed.singleton()),
            Value::list(Vec::new()),
        ),
        "str_iterator" | "str_ascii_iterator" => (iter, Value::string("")),
        "tuple_iterator" | "bytes_iterator" => (iter, Value::tuple(Vec::new())),
        _ => match frame.source.exhausted_copy_kind() {
            ExhaustedCopyKind::TupleIterator => (iter, Value::tuple(Vec::new())),
            _ => (iter, Value::list(Vec::new())),
        },
    };
    Value::tuple(vec![constructor, Value::tuple(vec![empty])])
}

fn frame_pickle_reduction(frame: &NativeIterFrame) -> Result<Option<Value>> {
    if frame.class.is_some() || matches!(frame.copy_policy, NativeIterCopyPolicy::Generator) {
        return Ok(None);
    }
    if frame.type_name == MEMORY_ITERATOR {
        return Err(pyrust_core::type_err!(
            "cannot pickle '{MEMORY_ITERATOR}' object"
        ));
    }
    let iter = Value::builtin_function("iter");
    // A set / dict cursor cannot resume by index: CPython drains a copy of it
    // into a plain list and reduces to `iter(list)`.
    if frame.source.reduces_to_list() {
        let remaining = frame.remaining_snapshot()?;
        return Ok(Some(Value::tuple(vec![
            iter,
            Value::tuple(vec![Value::list(remaining)]),
        ])));
    }
    if frame.exhausted || matches!(frame.source, NativeIterSource::Exhausted { .. }) {
        return Ok(Some(exhausted_frame_reduction(frame)));
    }
    Ok(match &frame.source {
        NativeIterSource::Indexed(owner)
        | NativeIterSource::Bytes(owner)
        | NativeIterSource::String { value: owner, .. } => Some(Value::tuple(vec![
            iter,
            Value::tuple(vec![owner.clone()]),
            Value::int(frame.pos as i64),
        ])),
        NativeIterSource::ReverseIndexed { value, next_index } => Some(Value::tuple(vec![
            Value::py_class(BuiltinTypeClass::Reversed.singleton()),
            Value::tuple(vec![value.clone()]),
            Value::int(
                i64::try_from(*next_index)
                    .unwrap_or(i64::MAX)
                    .saturating_sub(1),
            ),
        ])),
        _ => None,
    })
}

/// `(iter, (range(cur, cur + remaining * step, step),), None)` — CPython's
/// `range_iterator` / `longrange_iterator` reduction. The stop is rebuilt from
/// the live position so an exhausted cursor reports `range(end, end, step)`.
fn range_pickle_reduction(cursor: i64, stop: i64, step: i64) -> Value {
    let remaining = range_len(cursor, stop, step);
    let end = i128::from(cursor) + i128::from(step) * remaining;
    Value::tuple(vec![
        Value::builtin_function("iter"),
        Value::tuple(vec![Value::range_big(
            PyBigInt::from(cursor),
            PyBigInt::from(end),
            PyBigInt::from(step),
        )]),
        Value::none(),
    ])
}

fn bigrange_pickle_reduction(range: &BigRangeIter) -> Value {
    let remaining = pyrust_core::bigrange_len(&range.cur, &range.stop, &range.step);
    let end = &range.cur + &range.step * remaining;
    Value::tuple(vec![
        Value::builtin_function("iter"),
        Value::tuple(vec![Value::range_big(
            range.cur.clone(),
            end,
            range.step.clone(),
        )]),
        Value::none(),
    ])
}

/// The class `__reduce__` names as its constructor. A genuine built-in
/// iterator is its exact type; a subclass instance carries its own class.
fn pickle_constructor(builtin: BuiltinTypeClass) -> Value {
    Value::py_class(builtin.singleton())
}

/// Python-visible `__reduce__` result for the iterators of
/// [`IteratorPickleSurface`]; `Ok(None)` for every other value.
pub(crate) fn builtin_iterator_pickle_reduce(value: &Value) -> Result<Option<Value>> {
    let ValueKind::Generator(cell) = value.kind() else {
        return Ok(None);
    };
    if cell.kind().frame_type_name().is_some() {
        return Ok(None);
    }
    let borrow = cell
        .try_borrow()
        .map_err(|_| pyrust_core::value_err!("generator already executing"))?;
    if let Some(frame) = borrow.downcast_ref::<NativeIterFrame>() {
        return frame_pickle_reduction(frame);
    }
    if let Some(range) = borrow.downcast_ref::<RangeIter>() {
        return Ok(Some(range_pickle_reduction(
            range.cur, range.stop, range.step,
        )));
    }
    if let Some(range) = borrow.downcast_ref::<BigRangeIter>() {
        return Ok(Some(bigrange_pickle_reduction(range)));
    }
    if let Some(callable) = borrow.downcast_ref::<CallableIter>() {
        let args = if callable.done {
            vec![Value::tuple(Vec::new())]
        } else {
            vec![callable.callable.clone(), callable.sentinel.clone()]
        };
        return Ok(Some(Value::tuple(vec![
            Value::builtin_function("iter"),
            Value::tuple(args),
        ])));
    }
    if let Some(map) = borrow.downcast_ref::<MapIter>() {
        let mut args = Vec::with_capacity(map.sources.len() + 1);
        args.push(map.func.clone());
        args.extend(map.sources.iter().cloned());
        return Ok(Some(Value::tuple(vec![
            pickle_constructor(BuiltinTypeClass::Map),
            Value::tuple(args),
        ])));
    }
    if let Some(filter) = borrow.downcast_ref::<FilterIter>() {
        return Ok(Some(Value::tuple(vec![
            pickle_constructor(BuiltinTypeClass::Filter),
            Value::tuple(vec![
                filter.func.clone().unwrap_or_else(Value::none),
                filter.source.clone(),
            ]),
        ])));
    }
    if let Some(enumerate) = borrow.downcast_ref::<EnumerateIter>() {
        return Ok(Some(Value::tuple(vec![
            pickle_constructor(BuiltinTypeClass::Enumerate),
            Value::tuple(vec![enumerate.source.clone(), enumerate.counter.clone()]),
        ])));
    }
    if let Some(zip) = borrow.downcast_ref::<ZipIter>() {
        let mut reduction = vec![
            pickle_constructor(BuiltinTypeClass::Zip),
            Value::tuple(zip.sources.clone()),
        ];
        if zip.strict {
            reduction.push(Value::bool_(true));
        }
        return Ok(Some(Value::tuple(reduction)));
    }
    Ok(None)
}

/// Decode the `Py_ssize_t` state of `__setstate__` on a sequence cursor.
/// Integers, bools and int subclasses are accepted; anything else is
/// `TypeError: an integer is required`.
pub(crate) fn setstate_ssize_index(interp: &mut Interpreter, raw: &Value) -> Result<i64> {
    let normalized = if matches!(
        raw.kind(),
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
    ) {
        raw.clone()
    } else {
        effective_builtin_receiver(raw, &[])
            .filter(|value| {
                matches!(
                    value.kind(),
                    ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
                )
            })
            .ok_or_else(|| pyrust_core::type_err!("an integer is required"))?
    };
    interp.value_to_isize(&normalized, "Python int too large to convert to C ssize_t")
}

/// `__setstate__` for the iterators of [`IteratorPickleSurface::ReduceAndSetstate`].
/// Returns `Ok(false)` when `value` is not one of them.
pub(crate) fn builtin_iterator_pickle_setstate(
    interp: &mut Interpreter,
    value: &Value,
    state: &Value,
) -> Result<bool> {
    let ValueKind::Generator(cell) = value.kind() else {
        return Ok(false);
    };
    let (is_frame, is_range, is_bigrange, is_zip) = {
        let borrow = cell
            .try_borrow()
            .map_err(|_| pyrust_core::value_err!("generator already executing"))?;
        (
            borrow.downcast_ref::<NativeIterFrame>().is_some(),
            borrow.downcast_ref::<RangeIter>().is_some(),
            borrow.downcast_ref::<BigRangeIter>().is_some(),
            borrow.downcast_ref::<ZipIter>().is_some(),
        )
    };
    if is_frame {
        let position = setstate_ssize_index(interp, state)?;
        let observed_exhausted = cell
            .try_borrow()
            .map_err(|_| pyrust_core::value_err!("generator already executing"))?
            .downcast_ref::<NativeIterFrame>()
            .is_some_and(|frame| frame.exhausted);
        // Once `next()` has reported exhaustion CPython has dropped the
        // source, so a later `__setstate__` cannot revive the iterator.
        if !observed_exhausted {
            restore_reduced_iterator_position(value, position)?;
        }
        return Ok(true);
    }
    if is_range {
        let index = interp.value_to_isize(state, "Python int too large to convert to C long")?;
        let mut borrow = cell.borrow_mut();
        let range = borrow
            .downcast_mut::<RangeIter>()
            .ok_or_else(|| PyError::runtime("range iterator lost its state".to_string()))?;
        let remaining = range_len(range.cur, range.stop, range.step);
        let consumed = i128::from(index).clamp(0, remaining);
        let advanced = i128::from(range.cur) + i128::from(range.step) * consumed;
        range.cur =
            i64::try_from(advanced).unwrap_or(if range.step > 0 { i64::MAX } else { i64::MIN });
        return Ok(true);
    }
    if is_bigrange {
        // `longrangeiter_setstate` compares the state with Python's `<` and
        // `>` rather than converting it, so CPython's errors differ from the
        // fixed-width iterator's.
        let index = match interp.try_value_to_index(state)? {
            Some(index) => index,
            None if value_type_name_str(state) == "float" => {
                return Err(pyrust_core::type_err!(
                    "__length_hint__ must be an integer, not float"
                ));
            }
            None => {
                return Err(pyrust_core::type_err!(
                    "'<' not supported between instances of '{}' and 'int'",
                    value_type_name_str(state)
                ));
            }
        };
        let index = match index.kind() {
            ValueKind::Int(n) => PyBigInt::from(n),
            ValueKind::Bool(flag) => PyBigInt::from(u8::from(flag)),
            ValueKind::BigInt(big) => (*big).clone(),
            _ => PyBigInt::from(0),
        };
        let mut borrow = cell.borrow_mut();
        let range = borrow
            .downcast_mut::<BigRangeIter>()
            .ok_or_else(|| PyError::runtime("range iterator lost its state".to_string()))?;
        let remaining = pyrust_core::bigrange_len(&range.cur, &range.stop, &range.step);
        let zero = PyBigInt::from(0);
        let consumed = if index < zero {
            zero
        } else if index > remaining {
            remaining
        } else {
            index
        };
        range.cur = &range.cur + &range.step * consumed;
        return Ok(true);
    }
    if is_zip {
        let strict = interp.truthy_value(state)?;
        let mut borrow = cell.borrow_mut();
        let zip = borrow
            .downcast_mut::<ZipIter>()
            .ok_or_else(|| PyError::runtime("zip iterator lost its state".to_string()))?;
        zip.strict = strict;
        return Ok(true);
    }
    Ok(false)
}
