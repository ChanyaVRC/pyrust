/// Bit-test for `Py_UNICODE_ISSPACE` on a byte already known to be ASCII.
#[inline(always)]
fn is_py_ascii_space(c: u8) -> bool {
    c <= 0x20 && ((PY_ASCII_SPACE_MASK >> c) & 1) != 0
}

/// Fast ASCII whitespace split (`src.str_is_ascii() == true`), scanning `&[u8]`
/// directly with a hoisted [`pyrust_core::StringSlicer`] (#3634).
#[inline]
fn split_on_whitespace_ascii(src: &Value, b: &[u8], maxsplit: i64) -> Vec<Value> {
    let len = b.len();
    if len == 0 {
        return Vec::new();
    }
    let slicer = src.string_slicer();
    if maxsplit < 0 {
        let mut parts = Vec::with_capacity((len / 4 + 1).min(64));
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
            // SAFETY: `b` is pure ASCII so every byte offset is a valid UTF-8
            // codepoint boundary, and `start < i <= len`.
            parts.push(unsafe { slicer.slice_unchecked_boundaries(start, i) });
        }
        return parts;
    }
    let mut remaining = maxsplit as usize;
    let mut parts = Vec::with_capacity(remaining.saturating_add(1).min(16));
    let mut i = 0usize;
    while remaining > 0 {
        while i < len && is_py_ascii_space(b[i]) {
            i += 1;
        }
        if i == len {
            return parts;
        }
        let start = i;
        i += 1;
        while i < len && !is_py_ascii_space(b[i]) {
            i += 1;
        }
        // SAFETY: `b` is pure ASCII and `start < i <= len`.
        parts.push(unsafe { slicer.slice_unchecked_boundaries(start, i) });
        remaining -= 1;
    }
    while i < len && is_py_ascii_space(b[i]) {
        i += 1;
    }
    if i < len {
        // SAFETY: `b` is pure ASCII and `i < len`.
        parts.push(unsafe { slicer.slice_unchecked_boundaries(i, len) });
    }
    parts
}

/// Fast ASCII `str.rsplit(None, maxsplit)` with `maxsplit >= 0`.
#[inline]
fn rsplit_on_whitespace_ascii(src: &Value, b: &[u8], maxsplit: usize) -> Vec<Value> {
    let len = b.len();
    if len == 0 {
        return Vec::new();
    }
    let slicer = src.string_slicer();
    let mut remaining = maxsplit;
    let mut parts = Vec::with_capacity(remaining.saturating_add(1).min(16));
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
        parts.push(unsafe { slicer.slice_unchecked_boundaries(i, end) });
        remaining -= 1;
    }
    while i > 0 && is_py_ascii_space(b[i - 1]) {
        i -= 1;
    }
    if i > 0 {
        // SAFETY: `b` is pure ASCII and `0 < i <= len`.
        parts.push(unsafe { slicer.slice_unchecked_boundaries(0, i) });
    }
    parts.reverse();
    parts
}

/// `str.split()` / `str.split(None, maxsplit)`: CPython's `split_whitespace`.
///
/// Runs of `Py_UNICODE_ISSPACE` characters separate the parts; once
/// `maxsplit` parts are taken, leading whitespace of the remainder is skipped
/// and the rest (trailing whitespace included) is the final part.  Scans raw
/// bytes (see [`py_space_len_at`]), so lone surrogates are ordinary
/// non-whitespace characters and nothing is decoded into a `char` (#3315).
fn split_on_whitespace(src: &Value, s: &str, maxsplit: i64) -> Vec<Value> {
    let b = s.as_bytes();
    if src.str_is_ascii() {
        return split_on_whitespace_ascii(src, b, maxsplit);
    }
    let len = b.len();
    let slicer = src.string_slicer();
    let mut remaining = usize::try_from(maxsplit).unwrap_or(usize::MAX);
    // Heuristic capacity (avg word ~4 chars) avoids Vec realloc in one pass.
    let mut parts = Vec::with_capacity(if maxsplit < 0 {
        (len / 4 + 1).min(64)
    } else {
        0
    });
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
    parts
}

/// `str.rsplit(None, maxsplit)` with `maxsplit >= 0`: CPython's
/// `rsplit_whitespace`, the mirror image of [`split_on_whitespace`].
fn rsplit_on_whitespace(src: &Value, s: &str, maxsplit: usize) -> Vec<Value> {
    let b = s.as_bytes();
    if src.str_is_ascii() {
        return rsplit_on_whitespace_ascii(src, b, maxsplit);
    }
    let slicer = src.string_slicer();
    let mut remaining = maxsplit;
    let mut parts = Vec::new();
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
    parts
}

/// Fast single-byte ASCII separator split (`s.split(",")`, `s.split(" ")`, ...).
///
/// In valid UTF-8 and CESU-8 an ASCII byte (`< 0x80`) never appears as part of
/// a multi-byte sequence, so scanning raw bytes for `needle` is sound even when
/// `s` contains non-ASCII or lone-surrogate sequences.
#[inline]
fn split_single_byte(src: &Value, b: &[u8], needle: u8, maxsplit: i64) -> Vec<Value> {
    debug_assert!(needle < 0x80);
    let len = b.len();
    if maxsplit == 0 {
        return vec![src.clone()];
    }
    let slicer = src.string_slicer();
    if maxsplit < 0 {
        let mut parts = Vec::with_capacity((len / 5 + 1).clamp(4, 32));
        let mut start = 0usize;
        let mut i = 0usize;
        while i < len {
            if b[i] == needle {
                // SAFETY: `start` is 0 or one byte past an ASCII `needle`, and
                // `i` is the offset of an ASCII `needle` — both are codepoint
                // boundaries.
                parts.push(unsafe { slicer.slice_unchecked_boundaries(start, i) });
                start = i + 1;
            }
            i += 1;
        }
        // SAFETY: `start <= len` and `start` is a codepoint boundary.
        parts.push(unsafe { slicer.slice_unchecked_boundaries(start, len) });
        return parts;
    }
    let mut remaining = maxsplit as usize;
    let mut parts = Vec::with_capacity(remaining.saturating_add(1).min(16));
    let mut start = 0usize;
    let mut i = 0usize;
    while i < len && remaining > 0 {
        if b[i] == needle {
            // SAFETY: both `start` and `i` lie on ASCII codepoint boundaries.
            parts.push(unsafe { slicer.slice_unchecked_boundaries(start, i) });
            start = i + 1;
            remaining -= 1;
        }
        i += 1;
    }
    // SAFETY: `start <= len` and `start` lies on a codepoint boundary.
    parts.push(unsafe { slicer.slice_unchecked_boundaries(start, len) });
    parts
}

/// Fast single-byte ASCII separator `rsplit` with `maxsplit >= 0`.
#[inline]
fn rsplit_single_byte(src: &Value, b: &[u8], needle: u8, maxsplit: usize) -> Vec<Value> {
    debug_assert!(needle < 0x80);
    if maxsplit == 0 {
        return vec![src.clone()];
    }
    let slicer = src.string_slicer();
    let mut remaining = maxsplit;
    let mut parts = Vec::with_capacity(remaining.saturating_add(1).min(16));
    let mut end = b.len();
    let mut i = end;
    while i > 0 && remaining > 0 {
        i -= 1;
        if b[i] == needle {
            // SAFETY: `i + 1` is one byte past an ASCII `needle` and `end` is
            // `b.len()` or the offset of an ASCII `needle`.
            parts.push(unsafe { slicer.slice_unchecked_boundaries(i + 1, end) });
            end = i;
            remaining -= 1;
        }
    }
    // SAFETY: `0 <= end <= b.len()` and `end` lies on a codepoint boundary.
    parts.push(unsafe { slicer.slice_unchecked_boundaries(0, end) });
    parts.reverse();
    parts
}

#[inline]
fn split_by_sep(src: &Value, s: &str, sep_str: &str, maxsplit: i64) -> Result<Value> {
    if sep_str.is_empty() {
        return Err(PyError::named("ValueError", "empty separator".to_string()));
    }
    let parts = if sep_str.len() == 1 {
        split_single_byte(src, s.as_bytes(), sep_str.as_bytes()[0], maxsplit)
    } else if maxsplit < 0 {
        let slicer = src.string_slicer();
        let cap = (s.len() / (sep_str.len() + 4) + 1).clamp(4, 32);
        let mut parts = Vec::with_capacity(cap);
        for p in s.split(sep_str) {
            let off = subslice_offset(s, p);
            // SAFETY: `p` is a `&str` subslice of `s`, so `off..off + p.len()`
            // lies on valid UTF-8/CESU-8 boundaries.
            parts.push(unsafe { slicer.slice_unchecked_boundaries(off, off + p.len()) });
        }
        parts
    } else {
        let slicer = src.string_slicer();
        s.splitn(maxsplit as usize + 1, sep_str)
            .map(|p| {
                let off = subslice_offset(s, p);
                // SAFETY: `p` is a `&str` subslice of `s`.
                unsafe { slicer.slice_unchecked_boundaries(off, off + p.len()) }
            })
            .collect()
    };
    Ok(Value::list(parts))
}

#[inline]
fn rsplit_by_sep(src: &Value, s: &str, sep_str: &str, maxsplit: i64) -> Result<Value> {
    if sep_str.is_empty() {
        return Err(PyError::named("ValueError", "empty separator".to_string()));
    }
    let parts = if sep_str.len() == 1 {
        if maxsplit < 0 {
            // A 1-byte separator cannot overlap with itself, so left and right
            // unlimited splits produce identical parts without reversing.
            split_single_byte(src, s.as_bytes(), sep_str.as_bytes()[0], -1)
        } else {
            rsplit_single_byte(src, s.as_bytes(), sep_str.as_bytes()[0], maxsplit as usize)
        }
    } else if maxsplit < 0 {
        let slicer = src.string_slicer();
        let cap = (s.len() / (sep_str.len() + 4) + 1).clamp(4, 32);
        let mut parts = Vec::with_capacity(cap);
        for p in s.rsplit(sep_str) {
            let off = subslice_offset(s, p);
            // SAFETY: `p` is a `&str` subslice of `s`.
            parts.push(unsafe { slicer.slice_unchecked_boundaries(off, off + p.len()) });
        }
        parts.reverse();
        parts
    } else {
        let slicer = src.string_slicer();
        let mut parts: Vec<Value> = s
            .rsplitn(maxsplit as usize + 1, sep_str)
            .map(|p| {
                let off = subslice_offset(s, p);
                // SAFETY: `p` is a `&str` subslice of `s`.
                unsafe { slicer.slice_unchecked_boundaries(off, off + p.len()) }
            })
            .collect();
        parts.reverse();
        parts
    };
    Ok(Value::list(parts))
}

/// Direct 0-arg `s.split()` fast path for cached `Insn::CallMethod` sites (#3634).
#[inline]
pub fn split_0arg(src: &Value) -> Value {
    let s = src.as_str().unwrap();
    Value::list(split_on_whitespace(src, s, -1))
}

/// Direct 0-arg `s.rsplit()` fast path for cached `Insn::CallMethod` sites (#3634).
#[inline]
pub fn rsplit_0arg(src: &Value) -> Value {
    split_0arg(src)
}

/// Direct 1-arg `s.split(sep)` fast path for cached `Insn::CallMethod` sites (#3634).
///
/// Returns `Ok(None)` when `sep` is a `PyInstance` (which may be a `str`
/// subclass requiring interpreter coercion), `Ok(Some(list))` for exact `str`
/// or `None`, and `Err(TypeError|ValueError)` for invalid non-instance args.
#[inline]
pub fn try_split_1arg(src: &Value, sep: &Value) -> Result<Option<Value>> {
    let s = src.as_str().unwrap();
    if let Some(sep_str) = sep.as_str() {
        return split_by_sep(src, s, sep_str, -1).map(Some);
    }
    if sep.is_none() {
        return Ok(Some(Value::list(split_on_whitespace(src, s, -1))));
    }
    if sep.as_py_instance_rc().is_some() {
        return Ok(None);
    }
    Err(PyError::named(
        "TypeError",
        format!("must be str or None, not {}", builtin_type_name(sep)),
    ))
}

/// Direct 1-arg `s.rsplit(sep)` fast path for cached `Insn::CallMethod` sites (#3634).
#[inline]
pub fn try_rsplit_1arg(src: &Value, sep: &Value) -> Result<Option<Value>> {
    let s = src.as_str().unwrap();
    if let Some(sep_str) = sep.as_str() {
        return rsplit_by_sep(src, s, sep_str, -1).map(Some);
    }
    if sep.is_none() {
        return Ok(Some(Value::list(split_on_whitespace(src, s, -1))));
    }
    if sep.as_py_instance_rc().is_some() {
        return Ok(None);
    }
    Err(PyError::named(
        "TypeError",
        format!("must be str or None, not {}", builtin_type_name(sep)),
    ))
}

fn split(src: &Value, s: &str, args: &[Value]) -> Result<Value> {
    let (sep, maxsplit) = split_args(args)?;
    match sep {
        None => Ok(Value::list(split_on_whitespace(src, s, maxsplit))),
        Some(sep_str) => split_by_sep(src, s, sep_str, maxsplit),
    }
}

fn rsplit(src: &Value, s: &str, args: &[Value]) -> Result<Value> {
    let (sep, maxsplit) = split_args(args)?;
    match sep {
        // Without a limit, splitting from the right yields the same parts.
        None if maxsplit < 0 => Ok(Value::list(split_on_whitespace(src, s, maxsplit))),
        None => Ok(Value::list(rsplit_on_whitespace(src, s, maxsplit as usize))),
        Some(sep_str) => rsplit_by_sep(src, s, sep_str, maxsplit),
    }
}
