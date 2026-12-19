/// Bit-test for `Py_UNICODE_ISSPACE` on a byte already known to be ASCII.
#[inline(always)]
fn is_py_ascii_space(c: u8) -> bool {
    c <= 0x20 && ((PY_ASCII_SPACE_MASK >> c) & 1) != 0
}

#[cold]
#[inline(never)]
fn err_empty_separator() -> PyError {
    PyError::named("ValueError", "empty separator".to_string())
}

#[cold]
#[inline(never)]
fn err_split_sep_type(sep: &Value) -> PyError {
    PyError::named(
        "TypeError",
        format!("must be str or None, not {}", builtin_type_name(sep)),
    )
}

/// Construct a substring `Value` for `b[start..end]`, fast-pathing 0-byte and
/// 1-byte ASCII parts directly into inline NaN-boxed `Value`s and initializing
/// `StringSlicer` lazily only when a part has `sub_len >= 2`.
///
/// # Safety
/// `start <= end <= b.len()`, and both `start` and `end` must lie on valid
/// UTF-8/CESU-8 codepoint boundaries of `src`.
#[inline(always)]
unsafe fn slice_part_lazy<'a>(
    src: &'a Value,
    slicer: &mut Option<pyrust_core::StringSlicer<'a>>,
    b: &[u8],
    start: usize,
    end: usize,
) -> Value {
    let sub_len = end - start;
    if sub_len == 1 {
        // SAFETY: a 1-byte span between UTF-8/CESU-8 codepoint boundaries is
        // guaranteed to be an ASCII byte (< 0x80).
        return Value::string_ascii_byte(unsafe { *b.get_unchecked(start) });
    }
    if sub_len == 0 {
        return Value::empty_str();
    }
    let slicer = slicer.get_or_insert_with(|| src.string_slicer());
    // SAFETY: caller guarantees valid codepoint boundaries within `src`.
    unsafe { slicer.slice_unchecked_boundaries(start, end) }
}

/// Borrow-free exact SWAR byte-equality mask: bit `8 * k + 7` is 1 iff byte `k`
/// of `word` equals the splatted byte in `splat`, and all other bits are 0.
/// Because `(x & 0x7F) + 0x7F <= 0xFE`, no byte can ever carry into the next
/// lane, so every set bit in the returned mask is an exact match.
#[inline(always)]
const fn swar_eq_mask(word: u64, splat: u64) -> u64 {
    const LO7: u64 = 0x7F7F_7F7F_7F7F_7F7F;
    let xor = word ^ splat;
    !(((xor & LO7) + LO7) | xor | LO7)
}

/// Fast ASCII whitespace split (`src.str_is_ascii() == true`), scanning `&[u8]`
/// directly with a lazily hoisted [`pyrust_core::StringSlicer`] (#3634) and
/// building straight into a `POOL_LIST`-backed `Value` (#4146).
#[inline]
fn split_on_whitespace_ascii(src: &Value, b: &[u8], maxsplit: i64) -> Value {
    let len = b.len();
    if len == 0 {
        return Value::list_empty();
    }
    if maxsplit < 0 {
        let cap = (len / 2 + 1).clamp(8, 64);
        return Value::list_build_with(cap, |parts| {
            let mut slicer: Option<pyrust_core::StringSlicer<'_>> = None;
            let mut i = 0usize;
            loop {
                while i < len && is_py_ascii_space(b[i]) {
                    i += 1;
                }
                if i == len {
                    break;
                }
                let start = i;
                i += 1;
                while i < len && !is_py_ascii_space(b[i]) {
                    i += 1;
                }
                // SAFETY: `b` is pure ASCII so every byte offset is a valid
                // UTF-8 codepoint boundary, and `start < i <= len`.
                parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, start, i) });
            }
        });
    }
    let mut remaining = maxsplit as usize;
    let cap = remaining.saturating_add(1).min(16);
    Value::list_build_with(cap, |parts| {
        let mut slicer: Option<pyrust_core::StringSlicer<'_>> = None;
        let mut i = 0usize;
        while remaining > 0 {
            while i < len && is_py_ascii_space(b[i]) {
                i += 1;
            }
            if i == len {
                return;
            }
            let start = i;
            i += 1;
            while i < len && !is_py_ascii_space(b[i]) {
                i += 1;
            }
            // SAFETY: `b` is pure ASCII and `start < i <= len`.
            parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, start, i) });
            remaining -= 1;
        }
        while i < len && is_py_ascii_space(b[i]) {
            i += 1;
        }
        if i < len {
            // SAFETY: `b` is pure ASCII and `i < len`.
            parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, i, len) });
        }
    })
}

/// Fast ASCII `str.rsplit(None, maxsplit)` with `maxsplit >= 0`.
#[inline]
fn rsplit_on_whitespace_ascii(src: &Value, b: &[u8], maxsplit: usize) -> Value {
    let len = b.len();
    if len == 0 {
        return Value::list_empty();
    }
    let cap = maxsplit.saturating_add(1).min(16);
    Value::list_build_with(cap, |parts| {
        let mut slicer: Option<pyrust_core::StringSlicer<'_>> = None;
        let mut remaining = maxsplit;
        let mut i = len;
        while remaining > 0 {
            while i > 0 && is_py_ascii_space(b[i - 1]) {
                i -= 1;
            }
            if i == 0 {
                break;
            }
            let end = i;
            i -= 1;
            while i > 0 && !is_py_ascii_space(b[i - 1]) {
                i -= 1;
            }
            // SAFETY: `b` is pure ASCII and `i < end <= len`.
            parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, i, end) });
            remaining -= 1;
        }
        while i > 0 && is_py_ascii_space(b[i - 1]) {
            i -= 1;
        }
        if i > 0 {
            // SAFETY: `b` is pure ASCII and `0 < i <= len`.
            parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, 0, i) });
        }
        parts.reverse();
    })
}

/// `str.split()` / `str.split(None, maxsplit)`: CPython's `split_whitespace`.
///
/// Runs of `Py_UNICODE_ISSPACE` characters separate the parts; once
/// `maxsplit` parts are taken, leading whitespace of the remainder is skipped
/// and the rest (trailing whitespace included) is the final part.  Scans raw
/// bytes (see [`py_space_len_at`]), so lone surrogates are ordinary
/// non-whitespace characters and nothing is decoded into a `char` (#3315).
#[inline(never)]
fn split_on_whitespace(src: &Value, s: &str, maxsplit: i64) -> Value {
    let b = s.as_bytes();
    if src.str_is_ascii() {
        return split_on_whitespace_ascii(src, b, maxsplit);
    }
    let len = b.len();
    if len == 0 {
        return Value::list_empty();
    }
    let slicer = src.string_slicer();
    let mut remaining = usize::try_from(maxsplit).unwrap_or(usize::MAX);
    let cap = if maxsplit < 0 {
        (len / 2 + 1).clamp(8, 64)
    } else {
        remaining.saturating_add(1).min(16)
    };
    Value::list_build_with(cap, |parts| {
        let mut i = 0;
        while remaining > 0 {
            i = skip_py_spaces(b, i);
            if i == len {
                break;
            }
            let start = i;
            // Step from codepoint boundary to codepoint boundary.
            i = (i + codepoint_width(b[i])).min(len);
            while i < len && py_space_len_at(b, i) == 0 {
                i = (i + codepoint_width(b[i])).min(len);
            }
            // SAFETY: `start` and `i` are stepped by `py_space_len_at` and
            // `codepoint_width`, so both lie on codepoint boundaries within `b`.
            parts.push(unsafe { slicer.slice_unchecked_boundaries(start, i) });
            remaining -= 1;
        }
        if i < len {
            i = skip_py_spaces(b, i);
            if i < len {
                // SAFETY: `i` was stepped by `skip_py_spaces` and `i < len`.
                parts.push(unsafe { slicer.slice_unchecked_boundaries(i, len) });
            }
        }
    })
}

/// `str.rsplit(None, maxsplit)` with `maxsplit >= 0`: CPython's
/// `rsplit_whitespace`, the mirror image of [`split_on_whitespace`].
#[inline(never)]
fn rsplit_on_whitespace(src: &Value, s: &str, maxsplit: usize) -> Value {
    let b = s.as_bytes();
    if src.str_is_ascii() {
        return rsplit_on_whitespace_ascii(src, b, maxsplit);
    }
    if b.is_empty() {
        return Value::list_empty();
    }
    let slicer = src.string_slicer();
    let cap = maxsplit.saturating_add(1).min(16);
    Value::list_build_with(cap, |parts| {
        let mut remaining = maxsplit;
        let mut i = b.len();
        while remaining > 0 {
            i = skip_py_spaces_back(b, i);
            if i == 0 {
                break;
            }
            let end = i;
            // Step back bytewise; a whitespace match always ends at a codepoint
            // boundary (see [`py_space_len_before`]).
            i -= 1;
            while i > 0 && py_space_len_before(b, i) == 0 {
                i -= 1;
            }
            // SAFETY: `end` and `i` lie on codepoint boundaries within `b`.
            parts.push(unsafe { slicer.slice_unchecked_boundaries(i, end) });
            remaining -= 1;
        }
        if i > 0 {
            i = skip_py_spaces_back(b, i);
            if i > 0 {
                // SAFETY: `0` and `i` lie on codepoint boundaries within `b`.
                parts.push(unsafe { slicer.slice_unchecked_boundaries(0, i) });
            }
        }
        parts.reverse();
    })
}

/// Fast unlimited single-byte ASCII separator split (`maxsplit < 0`).
///
/// Uses borrow-free 8-byte SWAR bitmask extraction so every matching separator
/// in an 8-byte chunk is popped directly with `trailing_zeros` (zero pre-scan,
/// zero per-separator reload) and initializes `StringSlicer` lazily only for
/// `>= 2`-byte parts.
#[inline]
fn split_single_byte_unlimited(src: &Value, b: &[u8], needle: u8) -> Value {
    debug_assert!(needle < 0x80);
    let len = b.len();
    let cap = (len / 2 + 1).clamp(8, 64);
    Value::list_build_with(cap, |parts| {
        let mut slicer: Option<pyrust_core::StringSlicer<'_>> = None;
        let mut start = 0usize;
        let mut i = 0usize;
        if cfg!(target_endian = "little") && len >= 8 {
            let splat = u64::from_ne_bytes([needle; 8]);
            let ptr = b.as_ptr();
            while i + 8 <= len {
                // SAFETY: `i + 8 <= len` guarantees 8 readable bytes.
                let word = unsafe { (ptr.add(i) as *const u64).read_unaligned() };
                let mut mask = swar_eq_mask(word, splat);
                while mask != 0 {
                    let pos = i + (mask.trailing_zeros() as usize >> 3);
                    mask &= mask - 1;
                    // SAFETY: `start` and `pos` lie on ASCII codepoint boundaries.
                    parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, start, pos) });
                    start = pos + 1;
                }
                i += 8;
            }
        }
        while i < len {
            // SAFETY: `i < len`.
            if unsafe { *b.get_unchecked(i) } == needle {
                // SAFETY: `start` and `i` lie on ASCII codepoint boundaries.
                parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, start, i) });
                start = i + 1;
            }
            i += 1;
        }
        if start == 0 {
            parts.push(src.clone());
        } else {
            // SAFETY: `start <= len` and `start` lies on a codepoint boundary.
            parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, start, len) });
        }
    })
}

/// Fast single-byte ASCII separator split (`s.split(",")`, `s.split(" ")`, ...).
///
/// In valid UTF-8 and CESU-8 an ASCII byte (`< 0x80`) never appears as part of
/// a multi-byte sequence, so scanning raw bytes for `needle` is sound even when
/// `s` contains non-ASCII or lone-surrogate sequences.
#[inline]
fn split_single_byte(src: &Value, b: &[u8], needle: u8, maxsplit: i64) -> Value {
    debug_assert!(needle < 0x80);
    if maxsplit < 0 {
        return split_single_byte_unlimited(src, b, needle);
    }
    if maxsplit == 0 {
        return Value::list_build_with(1, |parts| parts.push(src.clone()));
    }
    let len = b.len();
    let mut remaining = maxsplit as usize;
    let cap = remaining.saturating_add(1).min(16);
    Value::list_build_with(cap, |parts| {
        let mut slicer: Option<pyrust_core::StringSlicer<'_>> = None;
        let mut start = 0usize;
        let mut i = 0usize;
        if cfg!(target_endian = "little") && len >= 8 {
            let splat = u64::from_ne_bytes([needle; 8]);
            let ptr = b.as_ptr();
            while i + 8 <= len && remaining > 0 {
                // SAFETY: `i + 8 <= len` guarantees 8 readable bytes.
                let word = unsafe { (ptr.add(i) as *const u64).read_unaligned() };
                let mut mask = swar_eq_mask(word, splat);
                while mask != 0 && remaining > 0 {
                    let pos = i + (mask.trailing_zeros() as usize >> 3);
                    mask &= mask - 1;
                    // SAFETY: both `start` and `pos` lie on ASCII codepoint boundaries.
                    parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, start, pos) });
                    start = pos + 1;
                    remaining -= 1;
                }
                i += 8;
            }
        }
        while i < len && remaining > 0 {
            // SAFETY: `i < len`.
            if unsafe { *b.get_unchecked(i) } == needle {
                // SAFETY: both `start` and `i` lie on ASCII codepoint boundaries.
                parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, start, i) });
                start = i + 1;
                remaining -= 1;
            }
            i += 1;
        }
        if start == 0 {
            parts.push(src.clone());
        } else {
            // SAFETY: `start <= len` and `start` lies on a codepoint boundary.
            parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, start, len) });
        }
    })
}

/// Fast single-byte ASCII separator `rsplit` with `maxsplit >= 0`.
#[inline]
fn rsplit_single_byte(src: &Value, b: &[u8], needle: u8, maxsplit: usize) -> Value {
    debug_assert!(needle < 0x80);
    if maxsplit == 0 {
        return Value::list_build_with(1, |parts| parts.push(src.clone()));
    }
    let len = b.len();
    let cap = maxsplit.saturating_add(1).min(16);
    Value::list_build_with(cap, |parts| {
        let mut slicer: Option<pyrust_core::StringSlicer<'_>> = None;
        let mut remaining = maxsplit;
        let mut end = len;
        let mut i = len;
        if cfg!(target_endian = "little") && len >= 8 {
            let splat = u64::from_ne_bytes([needle; 8]);
            let ptr = b.as_ptr();
            while i >= 8 && remaining > 0 {
                let chunk_start = i - 8;
                // SAFETY: `chunk_start + 8 <= len`.
                let word = unsafe { (ptr.add(chunk_start) as *const u64).read_unaligned() };
                let mut mask = swar_eq_mask(word, splat);
                while mask != 0 && remaining > 0 {
                    let byte_idx = 7 - (mask.leading_zeros() as usize >> 3);
                    mask ^= 0x80u64 << (byte_idx * 8);
                    let pos = chunk_start + byte_idx;
                    // SAFETY: `pos + 1` is one byte past an ASCII `needle` and
                    // `end` is `len` or the offset of an ASCII `needle`.
                    parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, pos + 1, end) });
                    end = pos;
                    remaining -= 1;
                }
                i = chunk_start;
            }
        }
        while i > 0 && remaining > 0 {
            i -= 1;
            // SAFETY: `i < len`.
            if unsafe { *b.get_unchecked(i) } == needle {
                // SAFETY: `i + 1` is one byte past an ASCII `needle` and `end`
                // is `len` or the offset of an ASCII `needle`.
                parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, i + 1, end) });
                end = i;
                remaining -= 1;
            }
        }
        if end == len {
            parts.push(src.clone());
        } else {
            // SAFETY: `0 <= end <= len` and `end` lies on a codepoint boundary.
            parts.push(unsafe { slice_part_lazy(src, &mut slicer, b, 0, end) });
            parts.reverse();
        }
    })
}

#[inline(never)]
fn split_by_sep(src: &Value, s: &str, sep_str: &str, maxsplit: i64) -> Result<Value> {
    if sep_str.is_empty() {
        return Err(err_empty_separator());
    }
    if sep_str.len() == 1 {
        return Ok(split_single_byte(
            src,
            s.as_bytes(),
            sep_str.as_bytes()[0],
            maxsplit,
        ));
    }
    let slicer = src.string_slicer();
    if maxsplit < 0 {
        let cap = (s.len() / (sep_str.len() + 4) + 1).clamp(4, 32);
        return Ok(Value::list_build_with(cap, |parts| {
            for p in s.split(sep_str) {
                let off = subslice_offset(s, p);
                // SAFETY: `p` is a `&str` subslice of `s`, so `off..off + p.len()`
                // lies on valid UTF-8/CESU-8 boundaries.
                parts.push(unsafe { slicer.slice_unchecked_boundaries(off, off + p.len()) });
            }
        }));
    }
    let limit = (maxsplit as usize).saturating_add(1);
    let cap = limit.min(16);
    Ok(Value::list_build_with(cap, |parts| {
        for p in s.splitn(limit, sep_str) {
            let off = subslice_offset(s, p);
            // SAFETY: `p` is a `&str` subslice of `s`.
            parts.push(unsafe { slicer.slice_unchecked_boundaries(off, off + p.len()) });
        }
    }))
}

#[inline(never)]
fn rsplit_by_sep(src: &Value, s: &str, sep_str: &str, maxsplit: i64) -> Result<Value> {
    if sep_str.is_empty() {
        return Err(err_empty_separator());
    }
    if sep_str.len() == 1 {
        return Ok(if maxsplit < 0 {
            // A 1-byte separator cannot overlap with itself, so left and right
            // unlimited splits produce identical parts without reversing.
            split_single_byte(src, s.as_bytes(), sep_str.as_bytes()[0], -1)
        } else {
            rsplit_single_byte(src, s.as_bytes(), sep_str.as_bytes()[0], maxsplit as usize)
        });
    }
    let slicer = src.string_slicer();
    if maxsplit < 0 {
        let cap = (s.len() / (sep_str.len() + 4) + 1).clamp(4, 32);
        return Ok(Value::list_build_with(cap, |parts| {
            for p in s.rsplit(sep_str) {
                let off = subslice_offset(s, p);
                // SAFETY: `p` is a `&str` subslice of `s`.
                parts.push(unsafe { slicer.slice_unchecked_boundaries(off, off + p.len()) });
            }
            parts.reverse();
        }));
    }
    let limit = (maxsplit as usize).saturating_add(1);
    let cap = limit.min(16);
    Ok(Value::list_build_with(cap, |parts| {
        for p in s.rsplitn(limit, sep_str) {
            let off = subslice_offset(s, p);
            // SAFETY: `p` is a `&str` subslice of `s`.
            parts.push(unsafe { slicer.slice_unchecked_boundaries(off, off + p.len()) });
        }
        parts.reverse();
    }))
}

/// Direct 0-arg `s.split()` fast path for cached `Insn::CallMethod` sites (#3634).
///
/// Outlined (`#[inline(never)]`) so `exec_call_method` stays compact and passes
/// only `src: &Value` in a single register.
#[inline(never)]
pub fn split_0arg(src: &Value) -> Value {
    let s = src.as_str().unwrap();
    if src.str_is_ascii() {
        return split_on_whitespace_ascii(src, s.as_bytes(), -1);
    }
    split_on_whitespace(src, s, -1)
}

/// Direct 0-arg `s.rsplit()` fast path for cached `Insn::CallMethod` sites (#3634).
#[inline]
pub fn rsplit_0arg(src: &Value) -> Value {
    split_0arg(src)
}

/// Direct 1-arg `s.split(sep)` fast path for cached `Insn::CallMethod` sites (#3634).
///
/// Outlined (`#[inline(never)]`) so `exec_call_method` stays compact and passes
/// only `(src, sep)` in two registers with zero stack spills, while the common
/// single-byte ASCII separator case executes in a single call hop.
///
/// Returns `Ok(None)` when `sep` is a `PyInstance` (which may be a `str`
/// subclass requiring interpreter coercion), `Ok(Some(list))` for exact `str`
/// or `None`, and `Err(TypeError|ValueError)` for invalid non-instance args.
#[inline(never)]
pub fn try_split_1arg(src: &Value, sep: &Value) -> Result<Option<Value>> {
    let s = src.as_str().unwrap();
    if let Some(sep_str) = sep.as_str() {
        if sep_str.len() == 1 {
            return Ok(Some(split_single_byte_unlimited(
                src,
                s.as_bytes(),
                sep_str.as_bytes()[0],
            )));
        }
        return split_by_sep(src, s, sep_str, -1).map(Some);
    }
    if sep.is_none() {
        return Ok(Some(split_on_whitespace(src, s, -1)));
    }
    if sep.as_py_instance_rc().is_some() {
        return Ok(None);
    }
    Err(err_split_sep_type(sep))
}

/// Direct 1-arg `s.rsplit(sep)` fast path for cached `Insn::CallMethod` sites (#3634).
///
/// Outlined (`#[inline(never)]`) so `exec_call_method` stays compact; for a
/// 1-byte separator or `None` with unlimited `maxsplit`, right-splitting is
/// identical to left-splitting and reuses the single-byte fast path directly.
#[inline(never)]
pub fn try_rsplit_1arg(src: &Value, sep: &Value) -> Result<Option<Value>> {
    let s = src.as_str().unwrap();
    if let Some(sep_str) = sep.as_str() {
        if sep_str.len() == 1 {
            return Ok(Some(split_single_byte_unlimited(
                src,
                s.as_bytes(),
                sep_str.as_bytes()[0],
            )));
        }
        return rsplit_by_sep(src, s, sep_str, -1).map(Some);
    }
    if sep.is_none() {
        return Ok(Some(split_on_whitespace(src, s, -1)));
    }
    if sep.as_py_instance_rc().is_some() {
        return Ok(None);
    }
    Err(err_split_sep_type(sep))
}

fn split(src: &Value, s: &str, args: &[Value]) -> Result<Value> {
    let (sep, maxsplit) = split_args(args)?;
    match sep {
        None => Ok(split_on_whitespace(src, s, maxsplit)),
        Some(sep_str) => split_by_sep(src, s, sep_str, maxsplit),
    }
}

fn rsplit(src: &Value, s: &str, args: &[Value]) -> Result<Value> {
    let (sep, maxsplit) = split_args(args)?;
    match sep {
        // Without a limit, splitting from the right yields the same parts.
        None if maxsplit < 0 => Ok(split_on_whitespace(src, s, maxsplit)),
        None => Ok(rsplit_on_whitespace(src, s, maxsplit as usize)),
        Some(sep_str) => rsplit_by_sep(src, s, sep_str, maxsplit),
    }
}
