/// Truthiness for tagged scalar values (`None`, `bool`, inline `int`) that
/// cannot invoke user code, using direct NaN-box bit-checks.
#[inline(always)]
pub(super) fn try_scalar_truthiness_fast(value: &Value) -> Option<bool> {
    value.try_scalar_truthiness()
}

/// Truth value of the fused `left <op> right` for a `CmpJumpIf*` test, when it
/// is decidable without protocol dispatch: int-int comparison / bitwise /
/// arithmetic (see `int_cmp`), float / mixed int-float `+ - * %`, whose
/// result is truth-tested as `!= 0.0`, or `in` / `not in` an exact dict or
/// set.  Everything else (including any operand pair that could raise)
/// returns `None` for the slow path.
#[inline]
pub(super) fn try_integer_compare_fast(left: &Value, right: &Value, op: BinaryOp) -> Option<bool> {
    if let Some(a) = left.as_int()
        && let Some(b) = right.as_int()
    {
        return int_cmp(a, b, op);
    }
    try_non_int_compare_fast(left, right, op)
}

/// Fused-jump tests past the int-int case that still run no Python code:
/// membership in an exact dict or set (#3722), and the truthiness of a float /
/// mixed-numeric arithmetic result (`bool(float)` is `x != 0.0`: NaN is
/// truthy, `-0.0` falsy; the produced value is a plain float).
#[inline(never)]
fn try_non_int_compare_fast(left: &Value, right: &Value, op: BinaryOp) -> Option<bool> {
    if left.is_unset() || right.is_unset() {
        return None;
    }
    match op {
        BinaryOp::In => try_exact_membership(left, right),
        BinaryOp::NotIn => try_exact_membership(left, right).map(|found| !found),
        _ => {
            let result = num_binop_fast(left, right, op)?;
            result.is_float().then(|| result.as_float_raw() != 0.0)
        }
    }
}

#[inline]
pub(super) fn try_constant_compare_fast(left: &Value, right: &Value, op: BinaryOp) -> Option<bool> {
    if let Some(result) = try_integer_compare_fast(left, right, op) {
        return Some(result);
    }
    // `x is None` / `x is True` / `x is not False`: identity against a
    // singleton constant is decided by the operand's own tag, with no
    // protocol dispatch.  An unset register still takes the slow path, which
    // owns the unbound-local diagnostic.
    if matches!(op, BinaryOp::Is | BinaryOp::IsNot) && !left.is_unset() {
        let identical = match (left.kind(), right.kind()) {
            (ValueKind::None, ValueKind::None) => true,
            (ValueKind::Bool(left), ValueKind::Bool(right)) => left == right,
            (_, ValueKind::None | ValueKind::Bool(_)) => false,
            _ => return None,
        };
        return Some(identical == matches!(op, BinaryOp::Is));
    }
    match (left.kind(), right.kind()) {
        (ValueKind::Str(left), ValueKind::Str(right)) => str_cmp(left, right, op),
        _ => None,
    }
}

/// The int-loop versioning `JumpIfNotInt` side-exit test, shared by the guard
/// and the fused `ForIterBackInt` back-edge (#3726) so both admit exactly the
/// same values: an inline or boxed machine `int`.  A `bool`, an `int` beyond
/// `i64`, any other object and an unset register all side-exit.
#[inline(always)]
pub(super) fn value_passes_int_guard(value: &Value) -> bool {
    !value.is_unset() && value.as_int().is_some()
}

/// Whether an iterator slot currently holds the canonical machine-int range
/// cursor — the only iterator kind the int-loop versioning guard admits,
/// because advancing it has no Python-visible effect.
#[inline(always)]
pub(super) fn iter_slot_is_int_range(state: Option<&IterState>) -> bool {
    matches!(state, Some(IterState::Range { .. }))
}

/// Whether an iterator slot currently holds the canonical machine-int range
/// cursor in exactly the state `guard` describes: a cursor still parked at
/// `start`, over the same `stop` and `step`.
///
/// This is the entry guard for a closed-form loop copy, so it must pin the
/// iterated values, not merely the cursor kind.  Matching all three fields
/// does exactly that — the yielded sequence of an `IterState::Range` is a
/// function of nothing else — which is why the copy needs no assumption about
/// how the range was produced.
#[inline(always)]
pub(super) fn iter_slot_is_int_range_exact(
    state: Option<&IterState>,
    guard: &crate::bytecode::IntRangeExactGuard,
) -> bool {
    matches!(
        state,
        Some(IterState::Range { cur, stop, step })
            if *cur == guard.start && *stop == guard.stop && *step == guard.step
    )
}

/// Whether an iterator slot currently holds a canonical, side-effect-free
/// element cursor admitted by the int-loop versioning guard:
/// - `IterState::ValueIndexed`: canonical `list`/`tuple` index cursor;
/// - `IterState::LiveKeysGuarded`: an unmutated plain `dict`/`set` cursor with
///   a frozen key order (`#2924`), whose steps read directly from `frozen_keys`
///   and cannot invoke Python code or raise while the body performs only
///   guarded integer operations.
#[inline(always)]
pub(super) fn iter_slot_is_indexed_sequence(state: Option<&IterState>) -> bool {
    match state {
        Some(IterState::ValueIndexed { .. }) => true,
        Some(IterState::LiveKeysGuarded(guarded)) => {
            let cursor = &guarded.state().cursor;
            !cursor.dynamic_backing
                && !cursor.size_changed
                && !cursor.keys_changed
                && !cursor.exhausted
                && cursor.frozen_keys.is_some()
                && cursor
                    .mutation_state
                    .as_ref()
                    .is_some_and(|state| state.version() == cursor.observed_mutation)
        }
        _ => false,
    }
}

/// Whether an iterator slot currently holds `IterState::EnumerateElements`:
/// an unguarded native `enumerate` cursor whose first element is always an
/// exact `int` (`ValueKind::Int` or `ValueKind::BigInt`, never `bool` or an
/// `int` subclass), allowing versioned pair loops to omit the per-iteration
/// `JumpIfNotInt` on the counter register (#3727).
#[inline(always)]
pub(super) fn iter_slot_is_enumerate(state: Option<&IterState>) -> bool {
    matches!(state, Some(IterState::EnumerateElements(_)))
}

/// Whether an iterator slot currently holds a guarded native pair cursor
/// admitted by the int-loop versioning pair guard (#3683):
/// - `IterState::EnumerateElements`: `enumerate` over an unguarded built-in
///   element walk or an i64 `range` iterator;
/// - `IterState::ZipPair`: non-strict two-source `zip` over unguarded element
///   walks;
/// - `IterState::LiveKeysGuarded` with item kind (`dict.items()`): an
///   unmutated plain dict walk with a stable backing.
///
/// Each step is infallible native state (no `__next__`, `__hash__`, or
/// `__eq__` dispatch), and the plain dict walk can only raise after a
/// mutation, which a versioned body of guarded integer operations cannot
/// perform.
#[inline(always)]
pub(super) fn iter_slot_is_pair_cursor(state: Option<&IterState>) -> bool {
    /// `LiveKeyCursor::kind` of a `dict.items()` walk.
    const ITEM_PAIR_KIND: u8 = 2;
    match state {
        Some(IterState::EnumerateElements(_) | IterState::ZipPair(_)) => true,
        Some(IterState::LiveKeysGuarded(guarded)) => {
            let cursor = &guarded.state().cursor;
            cursor.kind == ITEM_PAIR_KIND
                && !cursor.dynamic_backing
                && !cursor.size_changed
                && !cursor.keys_changed
                && !cursor.exhausted
                && cursor.backing.is_some()
                && cursor
                    .mutation_state
                    .as_ref()
                    .is_some_and(|state| state.version() == cursor.observed_mutation)
        }
        _ => false,
    }
}

/// Canonical-sequence element read for `GetItemSeqIntOrExit`: `Some(element)`
/// only when `sequence` is an exact `list`/`tuple`, `index` is a built-in
/// integer inside `0..len`, and the element read out is itself an `int`.
///
/// Every other operand shape — unset slots, negative or out-of-range indices,
/// `bool`, `float`, and huge-integer indices, mappings, and user
/// `__getitem__` receivers — returns `None` so the caller deopts to the
/// original subscript, which owns the raise, the coercion, and the
/// diagnostics.
///
/// The element check is the same per-iteration fact a standalone
/// `JumpIfNotInt` on the destination would establish; folding it in here is
/// sound because both share one deopt target — the original subscript — and a
/// region carrying a subscript admits no branch that could land between them.
#[inline]
pub(super) fn try_indexed_sequence_int_element(sequence: &Value, index: &Value) -> Option<Value> {
    if sequence.is_unset() || index.is_unset() {
        return None;
    }
    // `as_int()` accepts an exact `int` in either machine or big representation
    // and nothing else, so `True`/`False` deopt with the rest.  An integer
    // outside `usize` is out of range for any sequence and deopts too.
    let position = usize::try_from(index.as_int()?).ok()?;
    let element = indexed_sequence_item(sequence, position)?;
    // Matches `JumpIfNotInt`: unset slots and every non-int-family value divert
    // to the original loop, so the copy's arithmetic only ever sees ints.
    (!element.is_unset() && element.as_int().is_some()).then_some(element)
}

/// Whether `value` is an exact built-in `list` or `tuple` — the entry guard for
/// a versioned loop copy that rewrites `GetItem` to `GetItemSeqIntOrExit` (#3729).
///
/// Tag-only check with no `RefCell` borrow: unset slots, `dict`, `str`, `bytes`,
/// and `list`/`tuple` subclasses (`PyInstance`) all return `false` and divert to
/// the original unversioned loop.
#[inline(always)]
pub(super) fn value_is_exact_seq(value: &Value) -> bool {
    !value.is_unset() && (value.is_list() || value.is_tuple())
}

/// Whether `value` is the built-in `len` — the entry guard for a loop copy that
/// reads a sequence length natively instead of calling it.
///
/// A built-in callable dispatches purely by the `&'static str` its value kind
/// carries, so matching the name *is* matching the behaviour: every value that
/// answers `true` here calls the same Rust `len` body.  Nothing reachable from
/// Python can produce such a value other than by resolving the built-in, so a
/// `def len` shadow, an assignment, or a `builtins.len` patch all answer
/// `false` and run the original call.
#[inline(always)]
pub(super) fn value_is_builtin_len(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::BuiltinFunction("len"))
}

/// Canonical-sequence length for `LenSeqOrExit`: `Some(n)` only for the exact
/// built-in sequence types whose length is a field read that can neither raise
/// nor re-enter Python.
///
/// Deliberately narrower than `len()` itself.  `dict` / `set` lengths are just
/// as cheap but are not what the guarded loop shape indexes; `range` can
/// overflow `i64` and raise `OverflowError`; `BuiltinObject`, `PyInstance`, and
/// `PyClass` can all reach user `__len__`.  Every one of those returns `None`
/// so the caller deopts and the real `len` runs on the original path.
#[inline]
pub(super) fn try_builtin_sequence_len(sequence: &Value) -> Option<i64> {
    // `list` first and through its own accessor: it is the shape the guarded
    // loop is built for, and it reaches the length without materialising a
    // whole `ValueKind` around the borrow.
    if let Some(length) = sequence.list_len() {
        return Some(length as i64);
    }
    if sequence.is_unset() {
        return None;
    }
    match sequence.kind() {
        ValueKind::Tuple(items) => Some(items.len() as i64),
        ValueKind::Str(_) => Some(sequence.str_codepoint_len() as i64),
        ValueKind::Bytes(rc) => Some(rc.len() as i64),
        _ => None,
    }
}
