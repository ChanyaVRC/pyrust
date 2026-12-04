/// Length hint for pre-sizing a list-comprehension accumulator
/// (`BuildListReserve`).
///
/// Only values whose length can be read without invoking Python code qualify.
/// This is a capacity hint, so unknown or user-observable length protocols
/// deliberately return zero.
#[inline]
pub(super) fn list_reserve_hint(src: &Value) -> usize {
    use pyrust_core::range_len;

    match src.kind() {
        ValueKind::List(items) => items.len(),
        ValueKind::Tuple(items) => items.len(),
        ValueKind::Set(items) => items.len(),
        ValueKind::Dict(items) => items.len(),
        ValueKind::Bytes(rc) => rc.len(),
        // Byte length is a safe upper bound on the number of Unicode scalars.
        ValueKind::Str(text) => text.len(),
        ValueKind::Range { start, stop, step } => {
            let len = range_len(start, stop, step);
            // A reserve hint must never turn a mathematically valid wide range
            // into a capacity-overflow panic before iteration starts.
            i64::try_from(len)
                .ok()
                .and_then(|len| usize::try_from(len).ok())
                .unwrap_or(0)
        }
        _ => 0,
    }
}

/// `GetItem` on an exact `dict` whose lookup cannot run Python code (#3722):
/// a pure key (no user `__hash__`/`__eq__`, no nested object) and no stored
/// key of another representation that could compare equal to it.
///
/// Reads both registers in place: the receiver is neither cloned nor
/// re-decoded, and the key probes the table without building a `PyKey`.
/// Returns the stored value on a hit. A miss, an unset register, a dict
/// subclass (a `PyInstance`), or a key needing Python equality returns
/// `None`, and the generic subscript path owns the `KeyError` (raised with
/// the original key object), `__missing__`, and the diagnostics.
///
/// Every other receiver (list, tuple, instance, unset) is rejected by one
/// inline tag test (`is_dict` is false for an unset slot) before any call.
#[inline(always)]
pub(super) fn try_exact_dict_get_item(receiver: &Value, key: &Value) -> Option<Value> {
    if !receiver.is_dict() || key.is_unset() {
        return None;
    }
    exact_dict_pure_key_probe(receiver, key, |hit| hit.cloned()).flatten()
}

/// `SetItem` on an exact `dict` whose store cannot run Python code (#3722):
/// see [`Value::dict_store_pure_key`]. Returns `false`, having changed
/// nothing, for every other shape so the generic store path runs.
///
/// Only the receiver tag test is inline; the store itself stays out of line
/// so the set-item entry keeps its generic shape for every other receiver.
#[inline(always)]
pub(super) fn try_exact_dict_set_item(receiver: &Value, key: &Value, value: &Value) -> bool {
    receiver.is_dict() && store_exact_dict_item(receiver, key, value)
}

#[inline(never)]
fn store_exact_dict_item(receiver: &Value, key: &Value, value: &Value) -> bool {
    !key.is_unset() && !value.is_unset() && receiver.dict_store_pure_key(key, value)
}

/// `item in container` for an exact `dict` or `set` container answered by
/// one native probe (#3722). `None` for every other container (including
/// subclasses, which may override `__contains__`), for an item whose
/// `__hash__`/`__eq__` is Python code, and for a container that may hold a
/// Python-equal key of another representation.
#[inline(always)]
pub(super) fn try_exact_membership(item: &Value, container: &Value) -> Option<bool> {
    if item.is_unset() {
        return None;
    }
    if container.is_dict() {
        return exact_dict_pure_key_probe(container, item, |hit| hit.is_some());
    }
    if container.is_set() {
        return exact_set_pure_key_contains(container, item);
    }
    None
}

/// Upper bound on the entries a `BuildDictReserve` pre-allocates (~4M entries).
///
/// A dict comprehension over a huge lazy source (`range(10**12)`) may raise
/// long before producing that many entries, so the reservation must stay a
/// bounded hint. Larger results fall back to normal geometric growth.
const DICT_RESERVE_CAP: usize = 1 << 22;

/// Capped length hint for pre-sizing a dict-comprehension accumulator
/// (`BuildDictReserve`). `view_len` is the already-decoded length of a dict
/// view source (`d.items()` / `.keys()` / `.values()`), supplied by the
/// semantic owner of dict views.
#[inline]
pub(super) fn dict_reserve_hint(src: &Value, view_len: Option<usize>) -> usize {
    view_len
        .unwrap_or_else(|| list_reserve_hint(src))
        .min(DICT_RESERVE_CAP)
}

/// Build the already-formatted fragments of an f-string with one allocation.
///
/// The compiler guarantees that every fragment is a string. Fragments are
/// borrowed straight from the register window (no per-fragment clone) and the
/// result is filled in place via `Value::string_from_fill`, so the bytes are
/// copied once and no intermediate `String` exists. A single fragment is
/// returned as-is. Keeping the capacity scan and representation
/// specialization here leaves the VM with register decoding and result
/// placement only.
#[inline]
pub(super) fn build_string_fast(
    regs: &RegSlice,
    base: crate::bytecode::Reg,
    count: u8,
    num_locals: crate::bytecode::Reg,
) -> Result<Value> {
    let count = crate::bytecode::Reg::from(count);
    let start = base as usize;
    let window: &[Value] = regs;
    let fragments = &window[start..start + count as usize];
    if count == 1 {
        return vm_read(regs, base, num_locals);
    }
    let mut total = 0usize;
    let mut ascii = Some(true);
    for (offset, fragment) in fragments.iter().enumerate() {
        let Some(text) = fragment.as_str() else {
            // Unset register: the checked read reports the same error the
            // previous implementation did. (A non-string fragment is a
            // compiler bug and contributes no bytes, as before.)
            vm_read(regs, base + offset as crate::bytecode::Reg, num_locals)?;
            continue;
        };
        total += text.len();
        ascii = match (ascii, fragment.str_is_ascii_known()) {
            (Some(true), Some(true)) => Some(true),
            (Some(false), _) | (_, Some(false)) => Some(false),
            _ => None,
        };
    }
    if total > u32::MAX as usize {
        let mut output = String::with_capacity(total);
        for fragment in fragments {
            if let Some(text) = fragment.as_str() {
                output.push_str(text);
            }
        }
        return Ok(Value::string(output));
    }
    // SAFETY: every fragment is a validated `&str`; exactly `total` bytes are
    // written, and `ascii` is the exact combination of the fragments' flags
    // (`None` when any fragment's flag is not yet computed).
    Ok(unsafe {
        Value::string_from_fill(total, |buf| {
            let dst = buf.as_mut_ptr();
            let mut off = 0usize;
            for fragment in fragments {
                if let Some(text) = fragment.as_str() {
                    std::ptr::copy_nonoverlapping(text.as_ptr(), dst.add(off), text.len());
                    off += text.len();
                }
            }
            ascii
        })
    })
}
