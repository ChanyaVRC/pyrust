use pyrust_derive::pyrust_module;

pyrust_module! {
    /// CPython: sum(iterable, /, start=0) — sum elements of an iterable.
    /// <https://docs.python.org/3/library/functions.html#sum>
    ///
    /// Migrated to the typed-signature dialect (#400): `iterable` is
    /// positional-only `PyValueRef` and `start` is `OptValueRef` so omitted
    /// `start` (0) stays distinct from explicit `sum([], None)` (`None`).
    ///
    /// Mirrors CPython 3.12 `builtin_sum` (#1975 / #2050):
    ///   * iterates the argument lazily — no full materialisation;
    ///   * keeps an `i64` int fast path (drops to generic `__add__` on
    ///     overflow or a big int, exactly like CPython's C-long path);
    ///   * switches to Neumaier (Kahan–Babuška) compensated summation
    ///     the moment a `float` is involved, for bit-exact float sums;
    ///   * falls back to the general `__add__` loop for a non-numeric
    ///     start or the first non-numeric element.
    ///
    /// The accumulator state machine itself is the runtime's
    /// `SumAccumulator`, shared with the compiler-inlined `sum(<genexpr>)`
    /// step (`Insn::SumStep`, #3384).
    #[arity_style(clinic)]
    fn sum(
        #[positional_only] iterable: PyValueRef,
        #[default(OptionalArg::Omitted)] start: OptValueRef,
    ) -> Result<Value> {
        let start = start.as_value();
        // CPython rejects str/bytes/bytearray as the *start* (accumulator)
        // before entering the loop; element-level rejection falls out of the
        // normal `int + str` TypeError in the generic path.
        // Fast path: omitted start (0) or inline int/float cannot be str/bytes/bytearray.
        let mut acc = match start {
            None => SumAccumulator::Int(0),
            Some(s) => {
                if let Some(n) = s.as_inline_int() {
                    SumAccumulator::Int(n)
                } else if let Some(f) = s.as_float() {
                    SumAccumulator::Float(f, 0.0)
                } else {
                    if s.is_str() {
                        return Err(PyError::named(
                            "TypeError",
                            "sum() can't sum strings [use ''.join(seq) instead]",
                        ));
                    }
                    if matches!(s.kind(), ValueKind::Bytes(_)) {
                        return Err(PyError::named(
                            "TypeError",
                            "sum() can't sum bytes [use b''.join(seq) instead]",
                        ));
                    }
                    if let ValueKind::BuiltinObject { ops, .. } = s.kind()
                        && ops.canonical_class_tag()
                            == Some(pyrust_core::CanonicalClassTag::Bytearray)
                    {
                        return Err(PyError::named(
                            "TypeError",
                            "sum() can't sum bytearray [use b''.join(seq) instead]",
                        ));
                    }
                    SumAccumulator::from_start(Some(s))
                }
            }
        };

        // Fast path for exact `list`: single RefCell borrow across the tight
        // numeric slice loop, dropping the borrow before any generic fallback
        // so user `__add__` / `__radd__` can safely observe or mutate the list.
        if iterable.0.is_list() {
            let resume = if matches!(acc, SumAccumulator::Generic(_)) {
                Some(0)
            } else {
                iterable.0.list_with(|items| acc.add_slice_fast(items)).flatten()
            };
            if let Some(mut idx) = resume {
                loop {
                    let Some(item) = iterable
                        .0
                        .list_with(|items| items.get(idx).cloned())
                        .flatten()
                    else {
                        break;
                    };
                    idx += 1;
                    acc.add(_interp, item)?;
                }
            }
            return Ok(acc.finish());
        }

        // Fast path for exact `tuple`: immutable slice, no RefCell borrow.
        if let Some(items) = iterable.0.as_tuple() {
            let resume = if matches!(acc, SumAccumulator::Generic(_)) {
                Some(0)
            } else {
                acc.add_slice_fast(items)
            };
            if let Some(start_idx) = resume {
                for item in &items[start_idx..] {
                    acc.add(_interp, item.clone())?;
                }
            }
            return Ok(acc.finish());
        }

        // Fast path for exact `i64`-domain `range`.
        if let Some((rstart, rstop, rstep)) = iterable.0.as_range() {
            acc.add_range(_interp, rstart, rstop, rstep)?;
            return Ok(acc.finish());
        }

        let iter = make_iterator(_interp, iterable.0)?;

        // Generator frame with a numeric sum (#4073): its yields of exact
        // `int` / `bool` / `float` values are folded inside one VM entry. Any
        // other value suspends the generator and is added here, with the
        // generator suspended exactly as between two `next()` calls; once
        // that leaves the sum numeric the fold resumes, otherwise (generic
        // mode) the ordinary loop below takes over.
        if !matches!(acc, SumAccumulator::Generic(_)) {
            let mut fold = crate::interpreter::NumericFold(acc);
            loop {
                match _interp.fold_generator_sum_step(&iter, &mut fold)? {
                    crate::interpreter::GenFoldStep::Exhausted => return Ok(fold.0.finish()),
                    crate::interpreter::GenFoldStep::Yielded(item) => {
                        fold.0.add(_interp, item)?;
                        if matches!(fold.0, SumAccumulator::Generic(_)) {
                            break;
                        }
                    }
                    crate::interpreter::GenFoldStep::Unsupported => break,
                }
            }
            acc = fold.0;
        }

        // Native lazy iterators (`map` / `filter` / `enumerate` / `zip` /
        // standard-library providers, #4086): step the concrete iterator
        // directly, dropping the per-element `advance_iterator` dispatch. The
        // iterator-state borrow is released between steps, so `__add__` and the
        // wrapped callables may re-enter the same iterator.
        if _interp.for_each_native_step(&iter, |interp, item| acc.add(interp, item))? {
            return Ok(acc.finish());
        }

        while let Some(item) = _interp.try_call_next(&iter)? {
            acc.add(_interp, item)?;
        }

        Ok(acc.finish())
    }

    /// CPython: any(iterable) — true if any element is truthy.
    /// <https://docs.python.org/3/library/functions.html#any>
    ///
    /// Migrated to the typed-signature dialect (#400).  `PyValue` as
    /// `iterable` so user-defined iterables (PyInstance with `__iter__`)
    /// reach the iter protocol rather than the registry-only path.
    /// Iterates lazily so it short-circuits on the first truthy value
    /// without consuming the rest of the iterator (fixes #1224).
    fn any(#[positional_only] iterable: PyValue) -> Result<Value> {
        let iter = _interp.call_function_expanded(
            Value::builtin_function("iter"),
            &[ExpandedCallArg { name: None, value: iterable.0 }],
        )?;
        while let Some(item) = _interp.try_call_next(&iter)? {
            if _interp.truthy_value(&item)? {
                return Ok(Value::bool_(true));
            }
        }
        Ok(Value::bool_(false))
    }

    /// CPython: all(iterable) — true if every element is truthy (or empty).
    /// <https://docs.python.org/3/library/functions.html#all>
    ///
    /// Migrated to the typed-signature dialect (#400).  `PyValue` as
    /// `iterable` — same rationale as `any`.
    /// Iterates lazily so it short-circuits on the first falsy value
    /// without consuming the rest of the iterator (fixes #1224).
    fn all(#[positional_only] iterable: PyValue) -> Result<Value> {
        let iter = _interp.call_function_expanded(
            Value::builtin_function("iter"),
            &[ExpandedCallArg { name: None, value: iterable.0 }],
        )?;
        while let Some(item) = _interp.try_call_next(&iter)? {
            if !_interp.truthy_value(&item)? {
                return Ok(Value::bool_(false));
            }
        }
        Ok(Value::bool_(true))
    }
}
