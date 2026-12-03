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

/// Join a slice of `Value`s (from an exact `list` or `tuple`) directly without
/// `ValueKind` construction/drop per item or a separate subclass-coercion scan
/// (#3634).
///
/// When `BAIL_ON_INSTANCE` is `true`, encountering any `PyInstance` returns
/// `Ok(None)` so the interpreter can coerce `str` subclasses (or raise the
/// canonical `TypeError` for non-str instances). When `false`, every non-exact-
/// `str` item immediately raises the canonical `TypeError`.
#[inline]
fn join_value_slice<const BAIL_ON_INSTANCE: bool>(
    sep_val: &Value,
    sep: &str,
    items: &[Value],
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
        if BAIL_ON_INSTANCE && item.as_py_instance_rc().is_some() {
            return Ok(None);
        }
        return Err(PyError::named(
            "TypeError",
            format!(
                "sequence item 0: expected str instance, {} found",
                builtin_type_name(item),
            ),
        ));
    }

    let mut slices: smallvec::SmallVec<[&[u8]; 16]> = smallvec::SmallVec::with_capacity(n);
    let mut body_len = 0usize;
    let mut ascii_known = sep_val.str_is_ascii_known();
    for (i, v) in items.iter().enumerate() {
        if let Some(s) = v.as_str() {
            body_len = body_len
                .checked_add(s.len())
                .ok_or_else(|| PyError::named("OverflowError", "join() result is too long"))?;
            if ascii_known != Some(false) {
                ascii_known = combine_ascii_known(ascii_known, v.str_is_ascii_known());
            }
            slices.push(s.as_bytes());
        } else if BAIL_ON_INSTANCE && v.as_py_instance_rc().is_some() {
            return Ok(None);
        } else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "sequence item {i}: expected str instance, {} found",
                    builtin_type_name(v),
                ),
            ));
        }
    }

    let sep_bytes = sep.as_bytes();
    let sep_total = sep_bytes
        .len()
        .checked_mul(n - 1)
        .ok_or_else(|| PyError::named("OverflowError", "join() result is too long"))?;
    let total = body_len
        .checked_add(sep_total)
        .ok_or_else(|| PyError::named("OverflowError", "join() result is too long"))?;

    // SAFETY: every element in `slices` and `sep_bytes` is a validated `&str`
    // (or CESU-8 pyrust string), we write exactly `total` bytes, and
    // `ascii_known` accurately reflects the combined ASCII-ness.
    Ok(Some(unsafe {
        Value::string_from_fill(total, |buf| {
            let dst = buf.as_mut_ptr();
            let mut off = 0usize;
            match sep_bytes.len() {
                0 => {
                    for s in &slices {
                        let len = s.len();
                        std::ptr::copy_nonoverlapping(s.as_ptr(), dst.add(off), len);
                        off += len;
                    }
                }
                1 => {
                    let sep_b = sep_bytes[0];
                    let first = slices[0];
                    std::ptr::copy_nonoverlapping(first.as_ptr(), dst, first.len());
                    off = first.len();
                    for s in &slices[1..] {
                        *dst.add(off) = sep_b;
                        off += 1;
                        let len = s.len();
                        std::ptr::copy_nonoverlapping(s.as_ptr(), dst.add(off), len);
                        off += len;
                    }
                }
                sep_len => {
                    let first = slices[0];
                    std::ptr::copy_nonoverlapping(first.as_ptr(), dst, first.len());
                    off = first.len();
                    for s in &slices[1..] {
                        std::ptr::copy_nonoverlapping(sep_bytes.as_ptr(), dst.add(off), sep_len);
                        off += sep_len;
                        let len = s.len();
                        std::ptr::copy_nonoverlapping(s.as_ptr(), dst.add(off), len);
                        off += len;
                    }
                }
            }
            debug_assert_eq!(off, total);
            ascii_known
        })
    }))
}

/// Direct 1-arg `sep.join(seq)` fast path for cached `Insn::CallMethod` sites
/// (#3634).
///
/// Handles exact `list` and `tuple` iterables containing exact `str` items in
/// a single validation pass + single buffer fill. Returns `Ok(None)` for any
/// other iterable (generators, dicts, strs, custom iterables) or when an item
/// is a `PyInstance` (possible `str` subclass) so the interpreter fallback
/// handles it.
#[inline]
pub fn try_join_exact_seq(sep_val: &Value, iterable: &Value) -> Result<Option<Value>> {
    let sep = sep_val.as_str().unwrap();
    match iterable.kind() {
        ValueKind::List(items) => join_value_slice::<true>(sep_val, sep, &items),
        ValueKind::Tuple(items) => join_value_slice::<true>(sep_val, sep, items),
        _ => Ok(None),
    }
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
    // Borrow each element as &str (no owned String per element); the result
    // string is allocated exactly once. The borrow guard from `kind()` must
    // stay alive across the build, so do it inside each arm.
    match iterable.kind() {
        ValueKind::List(items) => Ok(join_value_slice::<false>(sep_val, sep, &items)?.unwrap()),
        ValueKind::Tuple(items) => Ok(join_value_slice::<false>(sep_val, sep, items)?.unwrap()),
        ValueKind::Dict(d) => join_borrowed(
            sep,
            d.keys().enumerate().map(|(i, k)| match k {
                PyKey::Str(s) => Ok(s.as_str().unwrap_or("")),
                _ => Err(PyError::named(
                    "TypeError",
                    format!(
                        "sequence item {i}: expected str instance, {} found",
                        pykey_type_name(k),
                    ),
                )),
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
