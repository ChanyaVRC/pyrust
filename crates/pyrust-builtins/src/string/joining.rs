/// Return the CPython type name for a `PyKey` variant — used in join's
/// "sequence item N: expected str instance, X found" error messages.
/// `PyKey::Object` stores the original `Value`, so we derive the name
/// via `builtin_type_name` rather than hardcoding "object" (#576 Copilot
/// review: use the runtime class name, e.g. "MyKey").
fn pykey_type_name(k: &PyKey) -> std::borrow::Cow<'static, str> {
    match k {
        PyKey::Int(_) | PyKey::BigInt(_) => std::borrow::Cow::Borrowed("int"),
        PyKey::Float(_) => std::borrow::Cow::Borrowed("float"),
        PyKey::Bool(_) => std::borrow::Cow::Borrowed("bool"),
        PyKey::Str(_) => std::borrow::Cow::Borrowed("str"),
        PyKey::None => std::borrow::Cow::Borrowed("NoneType"),
        PyKey::Ellipsis => std::borrow::Cow::Borrowed("ellipsis"),
        PyKey::NotImplemented => std::borrow::Cow::Borrowed("NotImplementedType"),
        PyKey::FrozenSet(_) => std::borrow::Cow::Borrowed("frozenset"),
        PyKey::Tuple(_) => std::borrow::Cow::Borrowed("tuple"),
        PyKey::Bytes(_) => std::borrow::Cow::Borrowed("bytes"),
        PyKey::Complex(_, _) => std::borrow::Cow::Borrowed("complex"),
        PyKey::Object { value, .. } => builtin_type_name(value),
    }
}

#[cold]
#[inline(never)]
fn err_join_overflow() -> PyError {
    PyError::named("OverflowError", "join() result is too long")
}

#[cold]
#[inline(never)]
fn err_join_item_type(index: usize, item: &Value) -> PyError {
    PyError::named(
        "TypeError",
        format!(
            "sequence item {index}: expected str instance, {} found",
            builtin_type_name(item),
        ),
    )
}

#[cold]
#[inline(never)]
fn err_join_pykey_type(index: usize, key: &PyKey) -> PyError {
    PyError::named(
        "TypeError",
        format!(
            "sequence item {index}: expected str instance, {} found",
            pykey_type_name(key),
        ),
    )
}

/// Merge known ASCII-ness flags in O(1) without scanning string bytes:
/// `Some(false)` absorbs everything; `None` (uncomputed slice of a non-ASCII
/// parent) keeps the combined result `None` unless another part is known
/// non-ASCII.
#[inline(always)]
fn combine_ascii_known(acc: Option<bool>, next: Option<bool>) -> Option<bool> {
    match (acc, next) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

/// Write a single validated part `s` into `dst.add(off)` and return the new
/// offset, bypassing `memcpy` dispatch for 0-byte and 1-byte parts.
///
/// # Safety
/// `dst.add(off..off + s.len())` must be valid, non-overlapping writable memory.
#[inline(always)]
unsafe fn copy_join_part(dst: *mut u8, off: usize, s: &[u8]) -> usize {
    let len = s.len();
    if len == 1 {
        unsafe { *dst.add(off) = *s.as_ptr() };
        off + 1
    } else if len != 0 {
        unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), dst.add(off), len) };
        off + len
    } else {
        off
    }
}

/// Copy `slices` (`len >= 2`) interleaved with `sep_bytes` into a freshly
/// allocated `Value` string of `body_len + sep_bytes.len() * (n - 1)` bytes.
#[inline]
fn fill_joined_slices(
    sep_bytes: &[u8],
    slices: &[&[u8]],
    body_len: usize,
    ascii_known: Option<bool>,
) -> Result<Value> {
    let n = slices.len();
    let sep_total = sep_bytes
        .len()
        .checked_mul(n - 1)
        .ok_or_else(err_join_overflow)?;
    let total = body_len
        .checked_add(sep_total)
        .ok_or_else(err_join_overflow)?;
    if total == 0 {
        return Ok(Value::empty_str());
    }

    // SAFETY: every element in `slices` and `sep_bytes` is a validated `&str`
    // (or CESU-8 pyrust string), we write exactly `total` bytes, and
    // `ascii_known` accurately reflects the combined ASCII-ness.
    Ok(unsafe {
        Value::string_from_fill(total, |buf| {
            let dst = buf.as_mut_ptr();
            let mut off = 0usize;
            match sep_bytes.len() {
                0 => {
                    for &s in slices {
                        off = copy_join_part(dst, off, s);
                    }
                }
                1 => {
                    let sep_b = sep_bytes[0];
                    off = copy_join_part(dst, 0, slices[0]);
                    for &s in &slices[1..] {
                        *dst.add(off) = sep_b;
                        off += 1;
                        off = copy_join_part(dst, off, s);
                    }
                }
                sep_len => {
                    off = copy_join_part(dst, 0, slices[0]);
                    for &s in &slices[1..] {
                        std::ptr::copy_nonoverlapping(sep_bytes.as_ptr(), dst.add(off), sep_len);
                        off += sep_len;
                        off = copy_join_part(dst, off, s);
                    }
                }
            }
            debug_assert_eq!(off, total);
            ascii_known
        })
    })
}

/// Outlined zero-allocation two-pass join for sequences with `> 16` items.
/// Pass 1 validates every item and computes total byte length and ASCII-ness;
/// pass 2 copies each already-validated string directly into the output buffer
/// without allocating a temporary `Vec<&[u8]>`.
#[inline(never)]
fn join_value_slice_many(
    sep_val: &Value,
    sep_bytes: &[u8],
    items: &[Value],
    bail_on_instance: bool,
) -> Result<Option<Value>> {
    let n = items.len();
    let mut body_len = 0usize;
    let mut ascii_known = sep_val.str_is_ascii_known();
    for (i, v) in items.iter().enumerate() {
        if let Some(s) = v.as_str() {
            body_len = body_len
                .checked_add(s.len())
                .ok_or_else(err_join_overflow)?;
            if ascii_known != Some(false) {
                ascii_known = combine_ascii_known(ascii_known, v.str_is_ascii_known());
            }
        } else if bail_on_instance && v.as_py_instance_rc().is_some() {
            return Ok(None);
        } else {
            return Err(err_join_item_type(i, v));
        }
    }

    let sep_total = sep_bytes
        .len()
        .checked_mul(n - 1)
        .ok_or_else(err_join_overflow)?;
    let total = body_len
        .checked_add(sep_total)
        .ok_or_else(err_join_overflow)?;
    if total == 0 {
        return Ok(Some(Value::empty_str()));
    }

    // SAFETY: every element in `items` was validated as `Value::as_str()`
    // above while `items` remains immutably borrowed, we write exactly `total`
    // bytes, and `ascii_known` accurately reflects combined ASCII-ness.
    Ok(Some(unsafe {
        Value::string_from_fill(total, |buf| {
            let dst = buf.as_mut_ptr();
            let mut off = 0usize;
            match sep_bytes.len() {
                0 => {
                    for v in items {
                        let s = v.as_str().unwrap_unchecked().as_bytes();
                        off = copy_join_part(dst, off, s);
                    }
                }
                1 => {
                    let sep_b = sep_bytes[0];
                    let first = items[0].as_str().unwrap_unchecked().as_bytes();
                    off = copy_join_part(dst, 0, first);
                    for v in &items[1..] {
                        *dst.add(off) = sep_b;
                        off += 1;
                        let s = v.as_str().unwrap_unchecked().as_bytes();
                        off = copy_join_part(dst, off, s);
                    }
                }
                sep_len => {
                    let first = items[0].as_str().unwrap_unchecked().as_bytes();
                    off = copy_join_part(dst, 0, first);
                    for v in &items[1..] {
                        std::ptr::copy_nonoverlapping(sep_bytes.as_ptr(), dst.add(off), sep_len);
                        off += sep_len;
                        let s = v.as_str().unwrap_unchecked().as_bytes();
                        off = copy_join_part(dst, off, s);
                    }
                }
            }
            debug_assert_eq!(off, total);
            ascii_known
        })
    }))
}

/// Core slice-join implementation shared between the outlined direct list fast
/// path ([`try_join_exact_seq`]) and [`join_value_slice`].
///
/// Uses a zero-drop fixed stack array (`MaybeUninit<&[u8]>`) for `<= 16` items
/// and delegates `> 16` items to the zero-allocation two-pass helper
/// [`join_value_slice_many`].
#[inline]
fn join_value_slice_core(
    sep_val: &Value,
    items: &[Value],
    bail_on_instance: bool,
) -> Result<Option<Value>> {
    let n = items.len();
    if n == 0 {
        return Ok(Some(Value::empty_str()));
    }
    if n == 1 {
        let item = &items[0];
        if item.is_str() {
            // CPython returns an exact-str singleton unchanged (`sep.join([s]) is s`).
            return Ok(Some(item.clone()));
        }
        if bail_on_instance && item.as_py_instance_rc().is_some() {
            return Ok(None);
        }
        return Err(err_join_item_type(0, item));
    }

    let sep_bytes = sep_val.as_str().unwrap().as_bytes();
    const INLINE_PARTS: usize = 16;
    if n > INLINE_PARTS {
        return join_value_slice_many(sep_val, sep_bytes, items, bail_on_instance);
    }

    let mut slices: [std::mem::MaybeUninit<&[u8]>; INLINE_PARTS] =
        [const { std::mem::MaybeUninit::uninit() }; INLINE_PARTS];
    let mut body_len = 0usize;
    let mut ascii_known = sep_val.str_is_ascii_known();
    for (i, v) in items.iter().enumerate() {
        if let Some(s) = v.as_str() {
            body_len = body_len
                .checked_add(s.len())
                .ok_or_else(err_join_overflow)?;
            if ascii_known != Some(false) {
                ascii_known = combine_ascii_known(ascii_known, v.str_is_ascii_known());
            }
            // SAFETY: `i < n <= INLINE_PARTS`.
            unsafe { slices.get_unchecked_mut(i).write(s.as_bytes()) };
        } else if bail_on_instance && v.as_py_instance_rc().is_some() {
            return Ok(None);
        } else {
            return Err(err_join_item_type(i, v));
        }
    }

    // SAFETY: slots `0..n` were all initialized in the loop above.
    let initialized: &[&[u8]] =
        unsafe { std::slice::from_raw_parts(slices.as_ptr() as *const &[u8], n) };
    fill_joined_slices(sep_bytes, initialized, body_len, ascii_known).map(Some)
}

/// Outlined entry point for joining a `&[Value]` slice (used by `join` and the
/// tuple branch of `try_join_exact_seq`).
#[inline(never)]
fn join_value_slice(
    sep_val: &Value,
    items: &[Value],
    bail_on_instance: bool,
) -> Result<Option<Value>> {
    join_value_slice_core(sep_val, items, bail_on_instance)
}

/// Direct 1-arg `sep.join(seq)` fast path for cached `Insn::CallMethod` sites
/// (#3634).
///
/// Outlined (`#[inline(never)]`) so `exec_call_method` stays compact with zero
/// `RefCell` drop glue or stack spills, while the hot exact-`list` path runs
/// in a single call hop.
///
/// Handles exact `list` and `tuple` iterables containing exact `str` items in
/// a single validation pass + single buffer fill. Returns `Ok(None)` for any
/// other iterable (generators, dicts, strs, custom iterables) or when an item
/// is a `PyInstance` (possible `str` subclass) so the interpreter fallback
/// handles it.
#[inline(never)]
pub fn try_join_exact_seq(sep_val: &Value, iterable: &Value) -> Result<Option<Value>> {
    if let Some(res) = iterable.list_with(|items| join_value_slice_core(sep_val, items, true)) {
        return res;
    }
    if let Some(items) = iterable.as_tuple() {
        return join_value_slice(sep_val, items, true);
    }
    Ok(None)
}

/// Build the joined string from an iterator that yields each element as a
/// validated `&str`. Used by the `dict` key join path.
fn join_borrowed<'a, I>(sep: &str, parts: I) -> Result<Value>
where
    I: ExactSizeIterator<Item = Result<&'a str>>,
{
    let n = parts.len();
    if n == 0 {
        return Ok(Value::empty_str());
    }
    let mut slices: smallvec::SmallVec<[&str; 16]> = smallvec::SmallVec::with_capacity(n);
    let mut body_len = 0usize;
    for part in parts {
        let s = part?;
        body_len += s.len();
        slices.push(s);
    }
    let total = body_len + sep.len() * (n - 1);
    let eager_ascii = total <= 256;
    let sep_ascii = sep.is_ascii();
    // SAFETY: every slice is a validated `&str` and `sep` is a `&str`, so the
    // bytes written are valid UTF-8, and we write exactly `total` bytes.
    Ok(unsafe {
        Value::string_from_fill(total, |buf| {
            let mut off = 0usize;
            let mut all_ascii = sep_ascii;
            for (i, s) in slices.iter().enumerate() {
                if i != 0 {
                    buf[off..off + sep.len()].copy_from_slice(sep.as_bytes());
                    off += sep.len();
                }
                let b = s.as_bytes();
                buf[off..off + b.len()].copy_from_slice(b);
                off += b.len();
                if eager_ascii {
                    all_ascii &= s.is_ascii();
                }
            }
            eager_ascii.then_some(all_ascii)
        })
    })
}

fn join(sep_val: &Value, sep: &str, args: &[Value]) -> Result<Value> {
    let iterable = args
        .first()
        .ok_or_else(|| PyError::runtime("str.join() requires 1 argument".to_string()))?;
    // Borrow list/tuple storage directly without constructing `ValueKind` or
    // cloning `Value`s; the result string is allocated exactly once.
    if let Some(res) = iterable.list_with(|items| join_value_slice(sep_val, items, false)) {
        return Ok(res?.unwrap());
    }
    if let Some(items) = iterable.as_tuple() {
        return Ok(join_value_slice(sep_val, items, false)?.unwrap());
    }
    match iterable.kind() {
        ValueKind::Dict(d) => join_borrowed(
            sep,
            d.keys().enumerate().map(|(i, k)| match k {
                PyKey::Str(s) => Ok(s.as_str().unwrap_or("")),
                _ => Err(err_join_pykey_type(i, k)),
            }),
        ),
        ValueKind::Str(s) => {
            // Iterating a str yields single codepoints; join them with `sep`
            // between each, allocating the result once.
            let n = str_codepoint_count(s);
            if n == 0 {
                return Ok(Value::empty_str());
            }
            let total = s.len() + sep.len() * (n - 1);
            let mut out = String::with_capacity(total);
            if !iterable.str_is_ascii() && str_has_surrogates(s) {
                // Lone surrogates are not `char`s (decoding one is UB,
                // #3315): walk raw codepoints and re-push them as CESU-8.
                for (i, cp) in cesu8_codepoints(s).enumerate() {
                    if i != 0 {
                        out.push_str(sep);
                    }
                    push_codepoint(&mut out, cp);
                }
            } else {
                for (i, c) in s.chars().enumerate() {
                    if i != 0 {
                        out.push_str(sep);
                    }
                    out.push(c);
                }
            }
            Ok(Value::string(out))
        }
        _ => Err(PyError::named(
            "TypeError",
            "can only join an iterable".to_string(),
        )),
    }
}
