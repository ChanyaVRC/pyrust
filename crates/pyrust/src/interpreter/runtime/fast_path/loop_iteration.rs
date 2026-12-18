// VM-local iterator state specializations.
//
// The opcode loop owns control transfer and generator-frame switching. This
// file owns the representation-specific one-step operations for indexed,
// guarded, and range states, including fused two-target unpack.

/// Compact result returned across the fast-path/VM boundary.
///
/// The fast-path domain writes yielded values to their destination registers
/// itself. This keeps the two-`Value` pair out of the return ABI while the
/// opcode loop stays independent of concrete iterator representations.
pub(super) enum LoopFastOutcome {
    Advanced,
    Exhausted,
    PlainGenerator,
    MapFast,
    UserDefined,
    Error(PyError),
}

#[inline(always)]
pub(super) fn advance_loop_fast_state(
    state: &mut IterState,
    code: &crate::bytecode::FnCode,
    regs: &mut RegSlice,
    pc: &mut usize,
    dst: crate::bytecode::Reg,
) -> LoopFastOutcome {
    // Keep only the hot zero-allocation loop shapes (`range(...)`, indexed
    // `list`/`tuple`, the frozen-key `dict`/`set` fast step, and the trivial
    // `UserDefined` sentinel) inline in `run_bytecode_inner_impl`; outline all
    // other iterator representations into a `#[cold] #[inline(never)]` helper
    // so LLVM shrink-wraps spills out of the hot dispatch loop (#3163).
    match state {
        IterState::Range { cur, stop, step } => {
            let exhausted = if *step > 0 {
                *cur >= *stop
            } else {
                *cur <= *stop
            };
            if exhausted {
                LoopFastOutcome::Exhausted
            } else {
                let value = Value::int(*cur);
                // Construction promotes a cursor whose one-past-the-end value
                // cannot fit i64 to BigRange. Keep the step checked as a
                // defensive invariant boundary: if a future constructor misses
                // that promotion, overflow means the mathematical next value
                // is already beyond this i64 stop, so latching at stop safely
                // exhausts instead of wrapping into a near-infinite loop.
                *cur = cur.checked_add(*step).unwrap_or(*stop);
                regs[dst as usize] = value;
                LoopFastOutcome::Advanced
            }
        }
        IterState::ValueIndexed { value, pos } => {
            let current = *pos;
            match indexed_sequence_item(value, current) {
                Some(value) => {
                    *pos = current + 1;
                    regs[dst as usize] = value;
                    LoopFastOutcome::Advanced
                }
                _ => LoopFastOutcome::Exhausted,
            }
        }
        IterState::LiveKeysGuarded(guarded) => {
            let inner = guarded.state_mut();
            let cursor = &mut inner.cursor;
            if cursor.frozen_keys.is_some() {
                match crate::interpreter::iteration::next_frozen_key_step(cursor) {
                    crate::interpreter::iteration::FrozenKeyStep::Item(value) => {
                        regs[dst as usize] = value;
                        LoopFastOutcome::Advanced
                    }
                    crate::interpreter::iteration::FrozenKeyStep::Exhausted => {
                        LoopFastOutcome::Exhausted
                    }
                    crate::interpreter::iteration::FrozenKeyStep::Slow => {
                        advance_loop_fast_state_slow(state, code, regs, pc, dst)
                    }
                }
            } else {
                match crate::interpreter::iteration::next_positional_dict_step(cursor) {
                    crate::interpreter::iteration::PositionalDictStep::Item(value) => {
                        regs[dst as usize] = value;
                        LoopFastOutcome::Advanced
                    }
                    crate::interpreter::iteration::PositionalDictStep::Pair(first, second) => {
                        store_loop_pair(code, regs, pc, dst, first, second);
                        LoopFastOutcome::Advanced
                    }
                    crate::interpreter::iteration::PositionalDictStep::Exhausted => {
                        LoopFastOutcome::Exhausted
                    }
                    crate::interpreter::iteration::PositionalDictStep::Slow => {
                        advance_loop_fast_state_slow(state, code, regs, pc, dst)
                    }
                }
            }
        }
        IterState::StrAsciiIndexed { value, pos } => {
            advance_str_ascii_indexed(value, pos, regs, dst)
        }
        IterState::InlineNativeStep(_) => advance_inline_native_step_state(state, regs, dst),
        IterState::PlainGenerator(_) => LoopFastOutcome::PlainGenerator,
        IterState::MapFast(_) => LoopFastOutcome::MapFast,
        IterState::UserDefined(_) => LoopFastOutcome::UserDefined,
        other => advance_loop_fast_state_slow(other, code, regs, pc, dst),
    }
}

/// Hot out-of-line step for [`IterState::StrAsciiIndexed`] (#4208): emits
/// single-byte inline ASCII strings via [`Value::string_ascii_byte`] directly
/// from `as_bytes()[current]`, avoiding UTF-8/slice construction and `#[cold]`
/// `.text` placement while staying `#[inline(never)]` so
/// `run_bytecode_inner_impl`'s stack frame does not grow.
#[inline(never)]
fn advance_str_ascii_indexed(
    value: &Value,
    pos: &mut usize,
    regs: &mut RegSlice,
    dst: crate::bytecode::Reg,
) -> LoopFastOutcome {
    let current = *pos;
    let bytes = value.as_str().map_or(&[][..], str::as_bytes);
    if let Some(&byte) = bytes.get(current) {
        debug_assert!(byte < 0x80, "StrAsciiIndexed must only wrap ASCII strings");
        *pos = current + 1;
        regs[dst as usize] = Value::string_ascii_byte(byte);
        LoopFastOutcome::Advanced
    } else {
        LoopFastOutcome::Exhausted
    }
}

/// One step of an [`IterState::NativeStep`] slot (#4114): the provider's step
/// is the iterator's native `__next__`, and its cursor advances inside the
/// iterator object itself (#3675).
///
/// Kept out of line so the indirect step call and the demotion do not shape
/// [`advance_loop_fast_state_slow`]'s frame for every other cursor kind.
#[inline(never)]
fn advance_native_step_state(
    state: &mut IterState,
    regs: &mut RegSlice,
    dst: crate::bytecode::Reg,
) -> LoopFastOutcome {
    let IterState::NativeStep(cursor) = state else {
        unreachable!("advance_native_step_state is only reached for IterState::NativeStep");
    };
    match crate::interpreter::iteration::advance_native_step(cursor) {
        pyrust_core::NativeLoopStep::Item(value) => {
            regs[dst as usize] = value;
            LoopFastOutcome::Advanced
        }
        pyrust_core::NativeLoopStep::Exhausted => LoopFastOutcome::Exhausted,
        pyrust_core::NativeLoopStep::Error(error) => LoopFastOutcome::Error(error),
        pyrust_core::NativeLoopStep::Fallback => {
            // Nothing was consumed: hand the iterator to the generic protocol
            // for this and every later step.
            let iterator = Value::py_instance(Rc::clone(&cursor.iterator));
            *state = IterState::UserDefined(iterator);
            LoopFastOutcome::UserDefined
        }
    }
}

/// One step of an [`IterState::InlineNativeStep`] slot (#4153): zero-branch
/// counterpart to [`advance_native_step_state`] for `InlineOps`-backed
/// iterators (`io.BytesIO`, `io.StringIO`).
#[inline(never)]
fn advance_inline_native_step_state(
    state: &mut IterState,
    regs: &mut RegSlice,
    dst: crate::bytecode::Reg,
) -> LoopFastOutcome {
    let IterState::InlineNativeStep(cursor) = state else {
        unreachable!(
            "advance_inline_native_step_state is only reached for IterState::InlineNativeStep"
        );
    };
    match crate::interpreter::iteration::advance_inline_native_step(cursor) {
        pyrust_core::NativeLoopStep::Item(value) => {
            regs[dst as usize] = value;
            LoopFastOutcome::Advanced
        }
        pyrust_core::NativeLoopStep::Exhausted => LoopFastOutcome::Exhausted,
        pyrust_core::NativeLoopStep::Error(error) => LoopFastOutcome::Error(error),
        pyrust_core::NativeLoopStep::Fallback => {
            let iterator = Value::py_instance(Rc::clone(&cursor.iterator));
            *state = IterState::UserDefined(iterator);
            LoopFastOutcome::UserDefined
        }
    }
}

/// Out-of-line iterator advancement for non-range/non-list/slow `IterState`
/// variants (strings, bytes, bytearray, guarded collections, dict/set views &
/// live snapshots, materialized iterables, enumerate, big ranges). Marked
/// `#[cold] #[inline(never)]` so LLVM keeps spills out of `run_bytecode_inner_impl`
/// (#3163).
#[cold]
#[inline(never)]
fn advance_loop_fast_state_slow(
    state: &mut IterState,
    code: &crate::bytecode::FnCode,
    regs: &mut RegSlice,
    pc: &mut usize,
    dst: crate::bytecode::Reg,
) -> LoopFastOutcome {
    macro_rules! advanced_item {
        ($value:expr) => {{
            regs[dst as usize] = $value;
            LoopFastOutcome::Advanced
        }};
    }
    macro_rules! advanced_pair {
        ($first:expr, $second:expr) => {{
            store_loop_pair(code, regs, pc, dst, $first, $second);
            LoopFastOutcome::Advanced
        }};
    }
    macro_rules! fast_try {
        ($result:expr) => {{
            match $result {
                Ok(value) => value,
                Err(error) => return LoopFastOutcome::Error(error),
            }
        }};
    }

    match state {
        IterState::ValueIndexedPair {
            value,
            pos,
            unpack_pc,
            base,
        } => advance_value_indexed_pair(value, pos, regs, pc, dst, *unpack_pc, *base),
        IterState::BytesIndexed { value, pos } => {
            let current = *pos;
            let item = match value.kind() {
                ValueKind::Bytes(bytes) => bytes.get(current).copied(),
                _ => None,
            };
            if let Some(byte) = item {
                *pos = current + 1;
                advanced_item!(Value::int(byte as i64))
            } else {
                LoopFastOutcome::Exhausted
            }
        }
        IterState::BytearrayIndexed { data, pos } => {
            let current = *pos;
            // The buffer's guard is released before the element is stored: the
            // size is re-read on the next step, so a mid-loop append is
            // yielded and a shrink past the cursor ends the loop (#2921).
            let byte = data.borrow().get(current).copied();
            if let Some(byte) = byte {
                *pos = current + 1;
                advanced_item!(Value::int(byte as i64))
            } else {
                LoopFastOutcome::Exhausted
            }
        }
        IterState::NativeStep(_) => advance_native_step_state(state, regs, dst),
        IterState::StrCodepointIndexed { value, byte_pos } => {
            let Some(text) = value.as_str() else {
                return LoopFastOutcome::Exhausted;
            };
            if let Some((codepoint, next_pos)) = pyrust_core::cesu8_next_codepoint(text, *byte_pos)
            {
                *byte_pos = next_pos;
                advanced_item!(Value::string(pyrust_core::cesu8_encode_codepoint(
                    codepoint,
                )))
            } else {
                LoopFastOutcome::Exhausted
            }
        }
        IterState::Materialized(items, pos) => {
            let current = *pos;
            if current < items.len() {
                // SAFETY: the branch checked the index against the same vector.
                let value = unsafe { items.get_unchecked(current).clone() };
                *pos = current + 1;
                advanced_item!(value)
            } else {
                LoopFastOutcome::Exhausted
            }
        }
        IterState::MaterializedGuarded(guarded) => {
            if guarded.exhaust_first && guarded.pos >= guarded.items.len() {
                return LoopFastOutcome::Exhausted;
            }
            fast_try!(ensure_loop_collection_unchanged(
                &guarded.container,
                guarded.recorded_len,
                guarded.msg,
                guarded.ordered_watch.as_ref(),
            ));
            let current = guarded.pos;
            if current < guarded.items.len() {
                // SAFETY: the branch checked the index against the same vector.
                let value = unsafe { guarded.items.get_unchecked(current).clone() };
                guarded.pos = current + 1;
                advanced_item!(value)
            } else {
                LoopFastOutcome::Exhausted
            }
        }
        IterState::LiveKeysGuarded(guarded) => {
            let state = guarded.state_mut();
            let cursor = &mut state.cursor;
            let container = &state.container;
            if cursor.snapshot.is_some() {
                match fast_try!(
                    crate::interpreter::iteration::advance_stable_snapshot_cursor(
                        container, cursor,
                    )
                ) {
                    crate::interpreter::iteration::StableSnapshotAdvance::Item(
                        LiveDictViewItem::Item(value),
                    ) => return advanced_item!(value),
                    crate::interpreter::iteration::StableSnapshotAdvance::Item(
                        LiveDictViewItem::Pair(key, value),
                    ) => return advanced_pair!(key, value),
                    crate::interpreter::iteration::StableSnapshotAdvance::Exhausted => {
                        return LoopFastOutcome::Exhausted;
                    }
                    crate::interpreter::iteration::StableSnapshotAdvance::Changed => {}
                }
            }
            match fast_try!(crate::interpreter::iteration::advance_live_key_cursor(
                container, cursor,
            )) {
                Some(LiveDictViewItem::Item(value)) => advanced_item!(value),
                Some(LiveDictViewItem::Pair(key, value)) => advanced_pair!(key, value),
                None => LoopFastOutcome::Exhausted,
            }
        }
        IterState::DictViewGuarded(guarded) => {
            if guarded.exhaust_first && guarded.pos >= guarded.keys.len() {
                return LoopFastOutcome::Exhausted;
            }
            fast_try!(ensure_loop_collection_unchanged(
                &guarded.container,
                guarded.recorded_len,
                guarded.msg,
                guarded.ordered_watch.as_ref(),
            ));
            let current = guarded.pos;
            if current < guarded.keys.len() {
                // SAFETY: the branch checked the index against the same vector.
                let key = unsafe { guarded.keys.get_unchecked(current) };
                let item =
                    match fast_try!(live_dict_view_item(&guarded.container, key, guarded.kind)) {
                        LiveDictViewItem::Item(value) => advanced_item!(value),
                        LiveDictViewItem::Pair(key, value) => advanced_pair!(key, value),
                    };
                guarded.pos = current + 1;
                item
            } else {
                LoopFastOutcome::Exhausted
            }
        }
        IterState::BigRange(state) => {
            let BigRangeState { cur, stop, step } = &mut **state;
            let exhausted = if step.sign() == pyrust_core::PyBigIntSign::Plus {
                *cur >= *stop
            } else {
                *cur <= *stop
            };
            if exhausted {
                LoopFastOutcome::Exhausted
            } else {
                let value = value_from_bigint(cur.clone());
                *cur += &*step;
                advanced_item!(value)
            }
        }
        IterState::NativeElementFrame(cell) => {
            match crate::interpreter::iteration::advance_native_element_frame(cell) {
                Some(value) => advanced_item!(value),
                None => LoopFastOutcome::Exhausted,
            }
        }
        IterState::RangeCell(cell) => {
            match crate::interpreter::iteration::advance_range_cell(cell) {
                Some(value) => advanced_item!(value),
                None => LoopFastOutcome::Exhausted,
            }
        }
        IterState::EnumerateElements(cursor) => {
            match crate::interpreter::iteration::advance_enumerate_elements(cursor) {
                Some((index, item)) => advanced_pair!(index, item),
                None => LoopFastOutcome::Exhausted,
            }
        }
        IterState::ZipPair(cursor) => {
            match crate::interpreter::iteration::advance_zip_pair_elements(cursor) {
                Some((first, second)) => advanced_pair!(first, second),
                None => LoopFastOutcome::Exhausted,
            }
        }
        IterState::Range { .. }
        | IterState::ValueIndexed { .. }
        | IterState::StrAsciiIndexed { .. }
        | IterState::InlineNativeStep(_)
        | IterState::PlainGenerator(_)
        | IterState::MapFast(_)
        | IterState::UserDefined(_) => {
            unreachable!("hot IterState variants are handled inline in advance_loop_fast_state")
        }
    }
}

#[inline(always)]
fn ensure_loop_collection_unchanged(
    container: &Value,
    recorded_len: usize,
    default_message: &'static str,
    ordered_watch: Option<&OrderedIterationWatch>,
) -> Result<()> {
    // A relink that restored the mapping's length is invisible to the size
    // comparison, so an ordered mapping consults its entry-order generation
    // even when the length still matches (#2931).
    let relinked = ordered_watch.is_some_and(|watch| watch.relinked());
    if !relinked && live_collection_len(container) == Some(recorded_len) {
        return Ok(());
    }
    let message = match ordered_watch {
        Some(watch) => ordered_mapping_guard_outcome(container, recorded_len, watch).message,
        None => default_message,
    };
    Err(PyError::runtime(message.to_string()))
}

/// Direct pair unpack for `for a, b in seq:` over an exact `list`/`tuple`
/// (`IterState::ValueIndexedPair`) when `*pc == unpack_pc` (proven at `GetIter`
/// to be `Insn::Unpack(base, dst, 2)` consuming the anonymous temp `dst`) (#4147).
///
/// For 2-tuple elements this clones only the two elements straight into
/// `regs[base..base + 2]` and skips `Insn::Unpack`, avoiding the temporary
/// `SmallTuple2` clone/drop and second VM dispatch. Any non-2-tuple element
/// (list, wrong-length tuple, generator, non-iterable) falls back to storing
/// `regs[dst]` and letting `Insn::Unpack` run with exact CPython diagnostics.
#[inline(always)]
fn advance_value_indexed_pair(
    value: &Value,
    pos: &mut usize,
    regs: &mut RegSlice,
    pc: &mut usize,
    dst: crate::bytecode::Reg,
    unpack_pc: u32,
    base: crate::bytecode::Reg,
) -> LoopFastOutcome {
    let current = *pos;
    let base_idx = base as usize;
    if *pc != unpack_pc as usize || base_idx.saturating_add(2) > regs.len() {
        return match indexed_sequence_item(value, current) {
            Some(item) => {
                *pos = current + 1;
                regs[dst as usize] = item;
                LoopFastOutcome::Advanced
            }
            None => LoopFastOutcome::Exhausted,
        };
    }
    enum PairStep {
        Pair(Value, Value),
        Fallback(Value),
        Exhausted,
    }
    let step = if let Some(items) = value.as_list() {
        match items.get(current) {
            Some(elem) => match elem.as_tuple() {
                Some(pair) if pair.len() == 2 => PairStep::Pair(pair[0].clone(), pair[1].clone()),
                _ => PairStep::Fallback(elem.clone()),
            },
            None => PairStep::Exhausted,
        }
    } else if let Some(items) = value.as_tuple() {
        match items.get(current) {
            Some(elem) => match elem.as_tuple() {
                Some(pair) if pair.len() == 2 => PairStep::Pair(pair[0].clone(), pair[1].clone()),
                _ => PairStep::Fallback(elem.clone()),
            },
            None => PairStep::Exhausted,
        }
    } else {
        PairStep::Exhausted
    };
    match step {
        PairStep::Pair(first, second) => {
            *pos = current + 1;
            let dst_reg = &mut regs[dst as usize];
            if !dst_reg.is_unset() && dst_reg.as_int().is_none() {
                *dst_reg = Value::unset();
            }
            regs[base_idx] = first;
            regs[base_idx + 1] = second;
            *pc += 1;
            LoopFastOutcome::Advanced
        }
        PairStep::Fallback(elem) => {
            *pos = current + 1;
            regs[dst as usize] = elem;
            LoopFastOutcome::Advanced
        }
        PairStep::Exhausted => LoopFastOutcome::Exhausted,
    }
}

#[inline(always)]
pub(super) fn store_loop_pair(
    code: &crate::bytecode::FnCode,
    regs: &mut RegSlice,
    pc: &mut usize,
    dst: crate::bytecode::Reg,
    first: Value,
    second: Value,
) {
    if dst >= code.num_locals
        && let Some(crate::bytecode::Insn::Unpack(base, source, 2)) = code.insns.get(*pc)
        && *source == dst
        && (*base as usize).saturating_add(2) <= regs.len()
    {
        let base = *base as usize;
        regs[base] = first;
        regs[base + 1] = second;
        *pc += 1;
    } else {
        regs[dst as usize].store_tuple_pair(first, second);
    }
}
