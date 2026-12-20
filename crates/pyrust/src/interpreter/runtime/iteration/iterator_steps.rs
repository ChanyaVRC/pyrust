// ---------------------------------------------------------------------------
// Built-in iterator step family (`step_*_iter`), owned by iteration semantics.
//
// One cohesive group of six lazy "advance one element" steps backing the
// built-in iterator types (`getitem` / `callable` / `map` / `filter` /
// `enumerate` / `zip`).  Each is called once per produced element from
// `call_next` and from the `ForIter` dispatch, so they are marked `#[inline]`
// to keep the file boundary zero-cost.  (Forcing `#[inline(always)]` here was
// measured to *regress* `sum(map(user_fn, ...))` by bloating the already-huge
// `call_next`; plain `#[inline]` is perf-neutral — see the PR perf table.)
// Iterator construction, materialisation, and one-step advancement belong to
// this domain. Python-visible `next()` argument validation remains at the
// built-in API boundary.
// ---------------------------------------------------------------------------

/// The counter `enumerate` yields after `counter`.
///
/// Promotes to `BigInt` at the `i64` boundary instead of wrapping to a negative
/// index (#2125); the common inline-int case stays a single `checked_add`.
#[inline]
fn next_enumerate_counter(counter: &Value) -> Value {
    match counter.as_int() {
        Some(n) => match n.checked_add(1) {
            Some(m) => Value::int(m),
            None => value_from_bigint(PyBigInt::from(n) + 1),
        },
        None => value_from_bigint(
            value_to_bigint(counter).expect("enumerate counter is always an int") + 1,
        ),
    }
}

/// Advance an `enumerate(...)` whose inner iterator is an unguarded built-in
/// element cursor or an i64 range cursor, yielding the `(counter, element)`
/// pair unwrapped.
///
/// This is the same state transition as [`Interpreter::step_enumerate_iter`]
/// with the adapter chain's per-step dispatch removed: the concrete types were
/// proven once when the loop classified the iterator, and neither cell can
/// change type afterwards. The counter and the element position stay in the
/// cells the Python objects own, so an aliased `next()` on either object still
/// shares one cursor with the loop, and a list mutated mid-iteration is
/// observed by the same live index walk.
///
/// Returning the pair unwrapped lets the caller store it into two registers
/// without materialising a tuple the loop would immediately unpack. Callers
/// that need the Python-visible tuple use `step_enumerate_iter`.
#[inline]
pub(crate) fn advance_enumerate_elements(
    cursor: &EnumerateElementCursor,
) -> Option<(Value, Value)> {
    // The counter cell is held across the inner advance. The two cells are
    // always distinct — one holds an `EnumerateIter`, the other a
    // `NativeIterFrame` or a `RangeIter` — and neither inner step can run
    // Python code, so nothing can re-enter the enumerate object here.
    let mut borrow = cursor.enumerate.borrow_mut();
    let state = borrow
        .downcast_mut::<EnumerateIter>()
        .expect("classified enumerate cursor keeps its state type");
    if state.done {
        return None;
    }
    let item = match &cursor.inner {
        EnumerateInnerCursor::Frame(frame) => frame
            .borrow_mut()
            .downcast_mut::<NativeIterFrame>()
            .expect("classified enumerate source keeps its frame type")
            .advance_element(),
        EnumerateInnerCursor::Range(range) => range
            .borrow_mut()
            .downcast_mut::<RangeIter>()
            .expect("classified enumerate source keeps its range cursor type")
            .advance(),
    };
    let Some(item) = item else {
        state.done = true;
        return None;
    };
    let next = next_enumerate_counter(&state.counter);
    Some((std::mem::replace(&mut state.counter, next), item))
}

/// Advance a classified unguarded [`NativeIterFrame`] cell directly in one
/// borrow, keeping the shared cursor position inside the Python iterator
/// object (#3675).
#[inline]
pub(crate) fn advance_native_element_frame(cell: &Rc<GeneratorCell>) -> Option<Value> {
    cell.borrow_mut()
        .downcast_mut::<NativeIterFrame>()
        .expect("classified native element cursor keeps its frame type")
        .advance_element()
}

/// Advance a classified [`RangeIter`] cell directly in one borrow, keeping the
/// shared cursor position inside the Python `range_iterator` object (#3675).
#[inline]
pub(crate) fn advance_range_cell(cell: &Rc<GeneratorCell>) -> Option<Value> {
    cell.borrow_mut()
        .downcast_mut::<RangeIter>()
        .expect("classified range cursor keeps its range type")
        .advance()
}

impl RangeIter {
    /// Yield `cur` and move the cursor one step, or `None` once `stop` is
    /// reached.
    ///
    /// Shared by [`Interpreter::step_range_iter`] and the enumerate loop step
    /// so the two cannot drift at the cursor's final increment.
    #[inline]
    pub(crate) fn advance(&mut self) -> Option<Value> {
        let exhausted = if self.step > 0 {
            self.cur >= self.stop
        } else {
            self.cur <= self.stop
        };
        if exhausted {
            return None;
        }
        let value = self.cur;
        // A valid range never yields an out-of-i64 value. Saturation handles
        // the final overshooting addition without wrapping the cursor back
        // across the stop boundary.
        self.cur = self.cur.saturating_add(self.step);
        Some(Value::int(value))
    }
}

fn zip_shorter_message(short_idx: usize) -> String {
    if short_idx == 1 {
        format!(
            "zip() argument {} is shorter than argument 1",
            short_idx + 1
        )
    } else {
        format!(
            "zip() argument {} is shorter than arguments 1-{}",
            short_idx + 1,
            short_idx
        )
    }
}

fn zip_longer_message(long_idx: usize) -> String {
    if long_idx == 1 {
        format!("zip() argument {} is longer than argument 1", long_idx + 1)
    } else {
        format!(
            "zip() argument {} is longer than arguments 1-{}",
            long_idx + 1,
            long_idx
        )
    }
}

/// Row buffer for one `zip` step: the common 1- to 4-source row stays on the
/// stack, so building a row never touches the allocator.
type ZipRowBuf = smallvec::SmallVec<[Value; 4]>;

/// Outcome of stepping a source iterator cell without the generic protocol.
enum PlainStep {
    /// The next element.
    Item(Value),
    /// The cursor is exhausted.
    Stop,
    /// Not an unguarded built-in element cursor (or its cell is checked out):
    /// the caller must use `call_next`.
    NotPlain,
}

/// Advance `source` in place when it is an unguarded `NativeIterFrame` element
/// cursor (a forward/reverse list/tuple index walk, `str`, `bytes`,
/// `bytearray`, or snapshot) or an i64-backed `RangeIter`.
///
/// This is exactly the transition `call_next` performs for such a cursor —
/// `advance_element` reads the live list length at the current position, so a
/// list mutated mid-iteration is observed, and exhaustion latches — minus the
/// cell `Rc` clone, the type-id dispatch and the `StopIteration` error value.
/// Guarded cursors (dict/set/deque), generators, user iterators and a cell
/// that is currently borrowed all report `NotPlain` untouched.
#[inline]
fn advance_plain_source(source: &Value) -> PlainStep {
    if let ValueKind::Generator(cell) = source.kind()
        && let Ok(mut borrow) = cell.try_borrow_mut()
    {
        if let Some(frame) = borrow.downcast_mut::<NativeIterFrame>() {
            if frame.is_unguarded_element_source() {
                return match frame.advance_element() {
                    Some(item) => PlainStep::Item(item),
                    None => PlainStep::Stop,
                };
            }
        } else if let Some(range) = borrow.downcast_mut::<RangeIter>() {
            return match range.advance() {
                Some(item) => PlainStep::Item(item),
                None => PlainStep::Stop,
            };
        }
    }
    PlainStep::NotPlain
}

/// Advance a non-strict 2-source `zip(...)` whose sources are unguarded
/// element cursors, yielding the row unwrapped.
///
/// The same state transition as [`Interpreter::step_zip_iter`] for such a
/// zip: each source is stepped in order, the first exhausted source stops the
/// zip (later sources are not touched), and `done`/`count` are kept on the
/// zip object. Returning the pair unwrapped lets the loop store it straight
/// into the two unpack registers without materialising a tuple.
#[inline]
pub(crate) fn advance_zip_pair_elements(cursor: &ZipPairCursor) -> Option<(Value, Value)> {
    let mut borrow = cursor.zip.borrow_mut();
    let state = borrow
        .downcast_mut::<ZipIter>()
        .expect("classified zip cursor keeps its state type");
    if state.done {
        return None;
    }
    let first = cursor
        .first
        .borrow_mut()
        .downcast_mut::<NativeIterFrame>()
        .expect("classified zip source keeps its frame type")
        .advance_element();
    let second = match first {
        Some(_) => cursor
            .second
            .borrow_mut()
            .downcast_mut::<NativeIterFrame>()
            .expect("classified zip source keeps its frame type")
            .advance_element(),
        None => None,
    };
    match (first, second) {
        (Some(a), Some(b)) => {
            state.count += 1;
            Some((a, b))
        }
        _ => {
            state.done = true;
            None
        }
    }
}

impl Interpreter {
    /// One step of the lazy `__getitem__` iterator.
    /// `Ok(Some(v))` → next element; `Ok(None)` → exhausted (caller
    /// should yield `StopIteration` or return default); `Err(e)` →
    /// any non-terminator exception from `__getitem__` propagates.
    ///
    /// Called from `call_next`'s GetItemIter branch and from
    /// `ForIter`'s `UserDefined` arm via the same downcast.
    #[inline]
    pub(crate) fn step_getitem_iter(
        &mut self,
        state_rc: &Rc<GeneratorCell>,
    ) -> Result<Option<Value>> {
        let snapshot: Option<(Value, i64, i64)> = {
            let borrow = state_rc.borrow();
            if let Some(it) = borrow.downcast_ref::<GetItemIter>() {
                if it.exhausted {
                    return Ok(None);
                }
                if it.remaining == Some(0) {
                    // Forward `__setstate__` uses the existing remaining
                    // slot as a countdown to PY_SSIZE_T_MAX. Keeping the
                    // sentinel here avoids adding an overflow branch to every
                    // ordinary legacy-iterator step.
                    if it.step > 0 && it.index == i64::MAX {
                        return Err(pyrust_core::overflow_err!("iter index too large"));
                    }
                    drop(borrow);
                    if let Some(it) = state_rc.borrow_mut().downcast_mut::<GetItemIter>() {
                        it.exhausted = true;
                        it.obj = Value::tuple(Vec::new());
                    }
                    return Ok(None);
                }
                Some((it.obj.clone(), it.index, it.step))
            } else {
                return Err(PyError::runtime(
                    "step_getitem_iter on non-GetItemIter state".to_string(),
                ));
            }
        };
        let (obj, index, step) = snapshot.unwrap();
        // Resolve `__getitem__` live on every step (matching CPython's
        // `PySequence_GetItem`) so mid-loop class mutation, `__getitem__`
        // deletion, and `__class__` reassignment take effect immediately.
        let method = match lookup_value_special_method(&obj, "__getitem__") {
            Some(Ok(method)) => method,
            Some(Err(err)) => return Err(err),
            None => {
                return Err(pyrust_core::type_err!(
                    "'{}' object does not support indexing",
                    value_type_name_str(&obj),
                ));
            }
        };
        let arg = ExpandedCallArg {
            name: None,
            value: Value::int(index),
        };
        let saved = pyrust_core::take_captured_error_frames();
        let result = invoke_class_method(self, method, obj, &[arg]);
        match result {
            Ok(v) => {
                if saved.is_some() {
                    pyrust_core::restore_captured_error_frames(saved);
                }
                if let Some(it) = state_rc.borrow_mut().downcast_mut::<GetItemIter>() {
                    it.index = it.index.saturating_add(step);
                    if let Some(remaining) = &mut it.remaining {
                        *remaining -= 1;
                    }
                }
                Ok(Some(v))
            }
            Err(e) if is_sequence_iter_terminator(self, &e) => {
                pyrust_core::restore_captured_error_frames(saved);
                if let Some(it) = state_rc.borrow_mut().downcast_mut::<GetItemIter>() {
                    it.exhausted = true;
                    it.obj = Value::tuple(Vec::new());
                }
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// One step of the callable iterator created by `iter(callable, sentinel)`.
    /// Invokes `callable()` with no arguments, then checks whether the returned
    /// value equals `sentinel`.  Returns `Ok(Some(v))` when a value was
    /// produced, `Ok(None)` when the sentinel was matched (exhausted), or
    /// `Err(e)` when the callable raised.
    ///
    /// The borrow on `state_rc` is fully released before `call_function_expanded`
    /// is invoked, mirroring the `step_getitem_iter` approach.
    #[inline]
    pub(crate) fn step_callable_iter(
        &mut self,
        state_rc: &Rc<GeneratorCell>,
    ) -> Result<Option<Value>> {
        // Extract callable and sentinel while releasing the borrow, so that
        // call_function_expanded can re-enter the interpreter without aliasing.
        let snapshot: Option<(Value, Value)> = {
            let borrow = state_rc.borrow();
            if let Some(it) = borrow.downcast_ref::<CallableIter>() {
                if it.done {
                    return Ok(None);
                }
                Some((it.callable.clone(), it.sentinel.clone()))
            } else {
                return Err(PyError::runtime(
                    "step_callable_iter on non-CallableIter state".to_string(),
                ));
            }
        };
        let (callable, sentinel) = snapshot.unwrap();
        let result = self.call_function_expanded(callable, &[]);
        match result {
            Ok(v) => {
                let equal = self.values_user_eq(&v, &sentinel)?;
                if equal {
                    if let Some(it) = state_rc.borrow_mut().downcast_mut::<CallableIter>() {
                        it.done = true;
                    }
                    Ok(None)
                } else {
                    Ok(Some(v))
                }
            }
            Err(e) => Err(e),
        }
    }

    /// The cached one-argument fast entry of a `map` cursor, unless profiling
    /// requires the generic call path (checked per element).
    #[inline(always)]
    pub(crate) fn map_direct_fast(
        &self,
        fast: Option<crate::builtin_registry::BuiltinFastDispatchFn>,
    ) -> Option<crate::builtin_registry::BuiltinFastDispatchFn> {
        if self.vm_hooks_flags & crate::interpreter::execution::VM_HOOK_PROFILE == 0 {
            fast
        } else {
            None
        }
    }

    /// Call a `map` function with the single element taken from a plain
    /// single-source cursor.
    ///
    /// A plain registry builtin (`map(abs, xs)`) whose typed positional fast
    /// entry was cached on the `MapIter` (`direct`, see [`MapIter::new`] and
    /// [`Interpreter::map_direct_fast`]) skips the generic callable
    /// classification and `[ExpandedCallArg]` staging; everything else keeps
    /// the full path.
    #[inline]
    pub(crate) fn call_map_func_one(
        &mut self,
        direct: Option<crate::builtin_registry::BuiltinFastDispatchFn>,
        func: Value,
        item: Value,
    ) -> Result<Value> {
        if let Some(fast) = direct {
            return fast(self, std::slice::from_ref(&item));
        }
        let arg = [ExpandedCallArg {
            name: None,
            value: item,
        }];
        self.call_function_expanded(func, &arg)
    }

    /// One step of the lazy `map(func, *iterables)` iterator.
    ///
    /// Advances each stored source iterator by one element via `call_next`
    /// and invokes `func` with the resulting row.  Stops as soon as any
    /// source raises `StopIteration` (CPython map stops at the shortest).
    ///
    /// `Ok(Some(v))` → next mapped value; `Ok(None)` → exhausted;
    /// `Err(e)` → error from `func` or an iterator.
    #[inline]
    pub(crate) fn step_map_iter(&mut self, state_rc: &Rc<GeneratorCell>) -> Result<Option<Value>> {
        // Snapshot func + source iterators with a SINGLE borrow+downcast.  The
        // `func`/`sources` fields are immutable after construction (only `done`
        // is mutated), so the clones — cheap Rc bumps — stay valid across the
        // call_next / call_function_expanded callouts below.  The borrow is
        // dropped before any callout so a re-entrant `next()` on the same map
        // object can re-borrow the state.
        let (func, sources): (Value, IterSrcBuf) = {
            let borrow = state_rc.borrow();
            let s = borrow.downcast_ref::<MapIter>().ok_or_else(|| {
                PyError::runtime("step_map_iter on non-MapIter state".to_string())
            })?;
            if s.done {
                return Ok(None);
            }
            // Single-source `map` over an unguarded list/tuple/str/bytes
            // cursor: step it in place (see `advance_plain_source`) and call
            // `func` with the lone element, skipping the source-list clone and
            // the generic `call_next` dispatch.
            if let [source] = s.sources.as_slice() {
                match advance_plain_source(source) {
                    PlainStep::Item(item) => {
                        let direct = self.map_direct_fast(s.fast);
                        let func = if direct.is_some() {
                            Value::none()
                        } else {
                            s.func.clone()
                        };
                        drop(borrow);
                        return Ok(Some(self.call_map_func_one(direct, func, item)?));
                    }
                    PlainStep::Stop => {
                        drop(borrow);
                        state_rc
                            .borrow_mut()
                            .downcast_mut::<MapIter>()
                            .unwrap()
                            .done = true;
                        return Ok(None);
                    }
                    PlainStep::NotPlain => {}
                }
            }
            (s.func.clone(), s.sources.clone())
        };
        // Advance each source iterator by one element into a stack-allocated arg
        // buffer (no heap Vec for the common 1-/2-source case).
        let mut args: ExpandedArgBuf = ExpandedArgBuf::with_capacity(sources.len());
        for iter_val in &sources {
            match self.call_next(iter_val, None) {
                Ok(v) => args.push(ExpandedCallArg {
                    name: None,
                    value: v,
                }),
                Err(e) if is_stop_iteration_error(&e) => {
                    state_rc
                        .borrow_mut()
                        .downcast_mut::<MapIter>()
                        .unwrap()
                        .done = true;
                    return Ok(None);
                }
                Err(e) => return Err(e),
            }
        }
        let result = self.call_function_expanded(func, &args)?;
        Ok(Some(result))
    }

    /// One step of the lazy `filter(func, iterable)` iterator.
    ///
    /// Advances the stored source iterator by one element via `call_next` and
    /// tests the result with `func` (or truthiness when `func` is `None`).
    /// Repeats until a passing item is found or the source is exhausted.
    ///
    /// `Ok(Some(v))` → next passing value; `Ok(None)` → exhausted;
    /// `Err(e)` → error from `func` or the iterator.
    #[inline]
    pub(crate) fn step_filter_iter(
        &mut self,
        state_rc: &Rc<GeneratorCell>,
    ) -> Result<Option<Value>> {
        // Snapshot func + source iterator ONCE with a single borrow+downcast.
        // Both fields are immutable after construction (only `done` is mutated),
        // so these clones — cheap Rc bumps — stay valid across the whole
        // scan loop and every callout, avoiding a re-borrow/re-downcast/re-clone
        // per candidate element.  The borrow is dropped before any callout so a
        // re-entrant `next()` on the same filter object can re-borrow the state.
        let (func_opt, iter_val): (Option<Value>, Value) = {
            let borrow = state_rc.borrow();
            let s = borrow.downcast_ref::<FilterIter>().ok_or_else(|| {
                PyError::runtime("step_filter_iter on non-FilterIter state".to_string())
            })?;
            if s.done {
                return Ok(None);
            }
            (s.func.clone(), s.source.clone())
        };
        loop {
            // Advance the source by one element, stepping plain unguarded
            // cursors in place without generic `call_next` dispatch.
            let item = match advance_plain_source(&iter_val) {
                PlainStep::Item(v) => v,
                PlainStep::Stop => {
                    state_rc
                        .borrow_mut()
                        .downcast_mut::<FilterIter>()
                        .unwrap()
                        .done = true;
                    return Ok(None);
                }
                PlainStep::NotPlain => match self.call_next(&iter_val, None) {
                    Ok(v) => v,
                    Err(e) if is_stop_iteration_error(&e) => {
                        state_rc
                            .borrow_mut()
                            .downcast_mut::<FilterIter>()
                            .unwrap()
                            .done = true;
                        return Ok(None);
                    }
                    Err(e) => return Err(e),
                },
            };
            let keep = if let Some(func) = &func_opt {
                let test = self.call_function_expanded(
                    func.clone(),
                    &[ExpandedCallArg {
                        name: None,
                        value: item.clone(),
                    }],
                )?;
                self.truthy_value(&test)?
            } else {
                self.truthy_value(&item)?
            };
            if keep {
                return Ok(Some(item));
            }
            // else continue to next candidate
        }
    }

    /// Advance a standard-library iterator through its owner-supplied typed
    /// callback. The generic runtime never inspects the provider's cursor or
    /// names its public API.
    #[inline]
    pub(crate) fn step_provider_iterator(
        &mut self,
        state_rc: &Rc<GeneratorCell>,
    ) -> Result<Option<Value>> {
        let (advance, provider_state) = {
            let state = state_rc.borrow();
            state
                .downcast_ref::<ProviderIterator>()
                .map(ProviderIterator::advance_parts)
                .ok_or_else(|| {
                    PyError::runtime("invalid standard-library iterator adapter".to_string())
                })?
        };
        advance(self, &provider_state)
    }

    /// One step of the lazy `enumerate(iterable, start=N)` iterator.
    ///
    /// Advances the stored source iterator by one element via `call_next` and
    /// returns `(counter, element)`.  Counter is incremented after each yield.
    ///
    /// `Ok(Some(v))` → next `(i, x)` tuple; `Ok(None)` → exhausted;
    /// `Err(e)` → error from the source iterator.
    #[inline]
    pub(crate) fn step_enumerate_iter(
        &mut self,
        state_rc: &Rc<GeneratorCell>,
    ) -> Result<Option<Value>> {
        let (iter_val, counter): (Value, Value) = {
            let borrow = state_rc.borrow();
            let s = borrow.downcast_ref::<EnumerateIter>().ok_or_else(|| {
                PyError::runtime("step_enumerate_iter on non-EnumerateIter state".to_string())
            })?;
            if s.done {
                return Ok(None);
            }
            (s.source.clone(), s.counter.clone())
        };
        match self.call_next(&iter_val, None) {
            Ok(item) => {
                let next = next_enumerate_counter(&counter);
                let mut borrow = state_rc.borrow_mut();
                let s = borrow.downcast_mut::<EnumerateIter>().unwrap();
                s.counter = next;
                Ok(Some(Value::tuple(vec![counter, item])))
            }
            Err(e) if is_stop_iteration_error(&e) => {
                state_rc
                    .borrow_mut()
                    .downcast_mut::<EnumerateIter>()
                    .unwrap()
                    .done = true;
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// One step of the lazy arbitrary-precision range iterator (#2118).
    /// Yields `cur` then advances by `step`; `Ok(None)` once `stop` is reached.
    pub(crate) fn step_bigrange_iter(
        &mut self,
        state_rc: &Rc<GeneratorCell>,
    ) -> Result<Option<Value>> {
        let mut borrow = state_rc.borrow_mut();
        let s = borrow.downcast_mut::<BigRangeIter>().ok_or_else(|| {
            PyError::runtime("step_bigrange_iter on non-BigRangeIter state".to_string())
        })?;
        let exhausted = if s.step.sign() == PyBigIntSign::Plus {
            s.cur >= s.stop
        } else {
            s.cur <= s.stop
        };
        if exhausted {
            return Ok(None);
        }
        let v = value_from_bigint(s.cur.clone());
        s.cur += &s.step;
        Ok(Some(v))
    }

    /// One step of the lazy i64-backed range iterator.
    pub(crate) fn step_range_iter(
        &mut self,
        state_rc: &Rc<GeneratorCell>,
    ) -> Result<Option<Value>> {
        let mut borrow = state_rc.borrow_mut();
        let state = borrow.downcast_mut::<RangeIter>().ok_or_else(|| {
            PyError::runtime("step_range_iter on non-RangeIter state".to_string())
        })?;
        Ok(state.advance())
    }

    /// One step of the lazy `zip(it1, it2, ..., strict=False)` iterator.
    ///
    /// Advances all stored source iterators by one element each via `call_next`
    /// and returns a tuple of the results.  Stops at the first `StopIteration`
    /// from any source.  When `strict=True`, checks that all other sources also
    /// raise `StopIteration` at the same position and raises `ValueError` if any
    /// mismatch is detected.
    ///
    /// `Ok(Some(v))` → next row tuple; `Ok(None)` → exhausted;
    /// `Err(e)` → error from a source or strict-mode mismatch.
    #[inline]
    pub(crate) fn step_zip_iter(&mut self, state_rc: &Rc<GeneratorCell>) -> Result<Option<Value>> {
        // One borrow of the zip state serves the done/strict/length reads and
        // the plain-cursor fast phase: sources that are unguarded list/tuple/
        // str/bytes cursors advance in place with no `Rc` bump, no generic
        // `call_next` dispatch and no `StopIteration` materialisation.  The
        // first source that needs the generic protocol ends the phase; the
        // remaining sources (including that one) take the slow loop below.
        let mut row: ZipRowBuf = ZipRowBuf::new();
        let mut stopped_at: Option<usize> = None;
        let (n_sources, strict) = {
            let borrow = state_rc.borrow();
            let s = borrow.downcast_ref::<ZipIter>().ok_or_else(|| {
                PyError::runtime("step_zip_iter on non-ZipIter state".to_string())
            })?;
            if s.done {
                return Ok(None);
            }
            for (i, src) in s.sources.iter().enumerate() {
                match advance_plain_source(src) {
                    PlainStep::Item(v) => row.push(v),
                    PlainStep::Stop => {
                        stopped_at = Some(i);
                        break;
                    }
                    PlainStep::NotPlain => break,
                }
            }
            (s.sources.len(), s.strict)
        };
        if n_sources == 0 {
            state_rc
                .borrow_mut()
                .downcast_mut::<ZipIter>()
                .unwrap()
                .done = true;
            return Ok(None);
        }
        if stopped_at.is_none() {
            for i in row.len()..n_sources {
                match self.zip_advance_source(state_rc, i, false)? {
                    Some(v) => row.push(v),
                    None => {
                        stopped_at = Some(i);
                        break;
                    }
                }
            }
        }
        if let Some(short_idx) = stopped_at {
            state_rc
                .borrow_mut()
                .downcast_mut::<ZipIter>()
                .unwrap()
                .done = true;
            if strict && n_sources > 1 {
                // CPython clears the exhausted source's StopIteration before
                // probing the remaining sources so neither a strict-mode
                // ValueError nor a clean StopIteration inherits its frames.
                pyrust_core::reset_captured_error_frames();
                let check_start = if short_idx == 0 { 1 } else { 0 };
                for j in check_start..n_sources {
                    if j == short_idx {
                        continue;
                    }
                    if self.zip_advance_source(state_rc, j, true)?.is_some() {
                        if short_idx == 0 {
                            return Err(pyrust_core::value_err!(zip_longer_message(j)));
                        } else {
                            return Err(pyrust_core::value_err!(zip_shorter_message(short_idx)));
                        }
                    }
                }
                if short_idx > 0 {
                    return Err(pyrust_core::value_err!(zip_shorter_message(short_idx)));
                }
            }
            return Ok(None);
        }
        state_rc
            .borrow_mut()
            .downcast_mut::<ZipIter>()
            .unwrap()
            .count += 1;
        Ok(Some(match row.len() {
            2 => {
                let b = row.pop().unwrap();
                let a = row.pop().unwrap();
                Value::tuple_pair(a, b)
            }
            3 => {
                let c = row.pop().unwrap();
                let b = row.pop().unwrap();
                let a = row.pop().unwrap();
                Value::tuple_triple(a, b, c)
            }
            _ => Value::tuple(row.into_vec()),
        }))
    }

    /// Advance zip source `i` by one element: in place when it is a plain
    /// unguarded cursor, otherwise through the generic `call_next` protocol
    /// with no zip borrow held.  `Ok(None)` is exhaustion.
    #[inline]
    fn zip_advance_source(
        &mut self,
        state_rc: &Rc<GeneratorCell>,
        i: usize,
        clear_stop_frames: bool,
    ) -> Result<Option<Value>> {
        let iter_val = {
            let borrow = state_rc.borrow();
            let src = &borrow.downcast_ref::<ZipIter>().unwrap().sources[i];
            match advance_plain_source(src) {
                PlainStep::Item(v) => return Ok(Some(v)),
                PlainStep::Stop => return Ok(None),
                PlainStep::NotPlain => src.clone(),
            }
        };
        if clear_stop_frames {
            return self.try_call_next(&iter_val);
        }
        match self.call_next(&iter_val, None) {
            Ok(v) => Ok(Some(v)),
            Err(e) if is_stop_iteration_error(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
}
