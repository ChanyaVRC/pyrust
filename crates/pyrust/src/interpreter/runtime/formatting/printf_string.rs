/// Append base-10 ASCII digits of `n` to `out` without `core::fmt` overhead
/// (#4123).  Uses a 20-byte stack buffer (exact width of `i64::MIN`:
/// `"-9223372036854775808"`) and a 2-digit lookup table matching
/// `Value::int_string`.
#[inline(always)]
pub(super) fn push_i64_decimal(out: &mut smallvec::SmallVec<[u8; 64]>, n: i64) {
    const DEC_DIGITS_LUT: &[u8; 200] = b"0001020304050607080910111213141516171819\
        2021222324252627282930313233343536373839\
        4041424344454647484950515253545556575859\
        6061626364656667686970717273747576777879\
        8081828384858687888990919293949596979899";

    if (0..10).contains(&n) {
        out.push(b'0' + (n as u8));
        return;
    }
    if (10..100).contains(&n) {
        let idx = (n as usize) * 2;
        out.extend_from_slice(&DEC_DIGITS_LUT[idx..idx + 2]);
        return;
    }

    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    let neg = n < 0;
    let mut mag = n.unsigned_abs();
    while mag >= 100 {
        let rem = ((mag % 100) as usize) * 2;
        mag /= 100;
        pos -= 2;
        buf[pos] = DEC_DIGITS_LUT[rem];
        buf[pos + 1] = DEC_DIGITS_LUT[rem + 1];
    }
    if mag >= 10 {
        let rem = (mag as usize) * 2;
        pos -= 2;
        buf[pos] = DEC_DIGITS_LUT[rem];
        buf[pos + 1] = DEC_DIGITS_LUT[rem + 1];
    } else {
        pos -= 1;
        buf[pos] = b'0' + (mag as u8);
    }
    if neg {
        pos -= 1;
        buf[pos] = b'-';
    }
    out.extend_from_slice(&buf[pos..]);
}

/// Fast path for zero-width `%s` (exact `str`, no precision) and `%d`/`%i`/`%u`
/// (exact `int`, no `+`/` ` flags): writes straight into `out` without cloning
/// `arg` or allocating a per-conversion temporary `String`.
#[inline]
fn try_fast_printf_arg(
    out: &mut smallvec::SmallVec<[u8; 64]>,
    conv: char,
    arg: &Value,
    precision: Option<usize>,
    flag_plus: bool,
    flag_space: bool,
) -> bool {
    match conv {
        's' if precision.is_none() => {
            if let Some(s) = arg.as_str() {
                out.extend_from_slice(s.as_bytes());
                return true;
            }
        }
        'd' | 'i' | 'u' if !flag_plus && !flag_space => {
            if let ValueKind::Int(n) = arg.kind() {
                push_i64_decimal(out, n);
                return true;
            }
        }
        _ => {}
    }
    false
}

impl Interpreter {
    /// `str % args` — CPython-compatible printf-style string formatting (#1393).
    ///
    /// Handles positional (`%s`, `%d`, …) and named (`%(key)s`) format codes.
    /// The right-hand side may be a single value (implicitly a one-element
    /// positional tuple), a tuple (positional), or a dict (named lookup).
    pub(super) fn str_printf_format(&mut self, fmt: &str, args: &Value) -> Result<Value> {
        let bytes = fmt.as_bytes();
        let len = bytes.len();

        // Single-specifier fast paths (`"%d" % i`, `"%s" % s`) on exact
        // `int` / `str`: bypasses scanning, buffer construction, and refcount
        // churn completely.  Exact `ValueKind::Int` excludes `bool`, `BigInt`,
        // `int` subclasses, and tuples; `args.is_str()` excludes `str`
        // subclasses and tuples.
        if len == 2 && bytes[0] == b'%' {
            match bytes[1] {
                b'd' | b'i' | b'u' => {
                    if let ValueKind::Int(n) = args.kind() {
                        return Ok(Value::int_string(n));
                    }
                }
                b's' if args.is_str() => {
                    return Ok(args.clone());
                }
                _ => {}
            }
        }

        // CPython mapping mode is triggered by an unescaped `%(key)` specifier
        // in the format string, not by the RHS type.  Fast-skip the scan when
        // `fmt` contains no `'('` byte at all, and skip `%%` escapes when it
        // does so `"%%(not_named)s"` does not falsely enter mapping mode.
        let has_named_key = if memchr::memchr(b'(', bytes).is_some() {
            let mut found = false;
            let mut j = 0;
            while j + 1 < len {
                if bytes[j] == b'%' {
                    if bytes[j + 1] == b'%' {
                        j += 2;
                        continue;
                    }
                    if bytes[j + 1] == b'(' {
                        found = true;
                        break;
                    }
                }
                j += 1;
            }
            found
        } else {
            false
        };
        // CPython enters mapping mode when the format has a `%(key)` code and the
        // rhs is a mapping (issue #2089): a `dict`, a `dict` subclass, or any
        // non-tuple/non-str object exposing `__getitem__`.  A plain `dict` keeps
        // the fast `d.get` lookup; a subclass / custom mapping routes the lookup
        // through `__getitem__` so `__missing__` and a custom `KeyError` are
        // honoured.
        let is_mapping = has_named_key && is_percent_format_mapping(args);
        // Unpack `tuple` subclasses (e.g. `collections.namedtuple`) into their
        // backing tuple elements, matching CPython's `PyTuple_Check(args)`.
        let tuple_backing: Option<Value> = if is_mapping {
            None
        } else {
            match args.kind() {
                ValueKind::PyInstance(inst)
                    if find_immutable_primitive_base(&inst.borrow().class) == Some("tuple") =>
                {
                    builtin_data_backing(args)
                }
                _ => None,
            }
        };
        // Wrap a non-tuple, non-mapping rhs in a virtual single-element tuple.
        // Use &[Value] to avoid cloning the tuple's items upfront; borrow from
        // args directly for the single-value case to avoid an extra clone.
        let positional: Option<&[Value]> = if is_mapping {
            None
        } else if let Some(backing) = tuple_backing.as_ref() {
            match backing.kind() {
                ValueKind::Tuple(items) => Some(items),
                _ => Some(std::slice::from_ref(args)),
            }
        } else {
            match args.kind() {
                ValueKind::Tuple(items) => Some(items),
                _ => Some(std::slice::from_ref(args)),
            }
        };
        let mut pos_idx: usize = 0;

        // Pre-size output with a stack-inline buffer (`<= 64` bytes avoids heap
        // alloc/free altogether before `Value::string` packs inline or owns the
        // final result; larger formats allocate once with room for expansions).
        let extra = match positional {
            Some(items) => 16usize.saturating_mul(items.len().min(64)),
            None => 16,
        };
        let mut out: smallvec::SmallVec<[u8; 64]> =
            smallvec::SmallVec::with_capacity(len.saturating_add(extra));
        let mut i = 0;

        while i < len {
            if bytes[i] != b'%' {
                // Copy the whole run of literal (non-'%') bytes in one shot
                // rather than decoding and pushing char-by-char.  `bytes` is a
                // valid UTF-8 slice and `%` is ASCII, so a run boundary never
                // splits a multibyte char.
                let start = i;
                i += 1;
                while i < len && bytes[i] != b'%' {
                    i += 1;
                }
                out.extend_from_slice(&bytes[start..i]);
                continue;
            }
            i += 1; // consume '%'
            if i >= len {
                return Err(pyrust_core::value_err!("incomplete format"));
            }

            // `%%` — a literal percent, no argument consumed.  CPython only
            // recognises it directly after the introducing '%': `%5%` or
            // `%(k)%` go through the full conversion path, take an argument
            // and then fail as an unsupported format character.
            if bytes[i] == b'%' {
                out.push(b'%');
                i += 1;
                continue;
            }

            // Named key: %(key)s — borrow a slice of fmt directly to avoid allocating.
            let named_key: Option<&str> = if bytes[i] == b'(' {
                i += 1;
                let start = i;
                while i < len && bytes[i] != b')' {
                    i += 1;
                }
                if i >= len {
                    return Err(pyrust_core::value_err!("incomplete format key"));
                }
                let key = &fmt[start..i];
                i += 1; // consume ')'
                Some(key)
            } else {
                None
            };

            // Flags: -, +, space, #, 0
            let mut flag_minus = false;
            let mut flag_plus = false;
            let mut flag_space = false;
            let mut flag_zero = false;
            let mut flag_hash = false;
            while i < len {
                match bytes[i] {
                    b'-' => flag_minus = true,
                    b'+' => flag_plus = true,
                    b' ' => flag_space = true,
                    b'0' => flag_zero = true,
                    b'#' => flag_hash = true,
                    _ => break,
                }
                i += 1;
            }

            // Width: integer or '*'
            let width: Option<usize> = if i < len && bytes[i] == b'*' {
                i += 1;
                let w = str_printf_take_positional(&positional, &mut pos_idx)?;
                match w.kind() {
                    ValueKind::Int(n) if n >= 0 => Some(n as usize),
                    ValueKind::Int(n) => {
                        flag_minus = true;
                        Some((-n) as usize)
                    }
                    _ => {
                        return Err(pyrust_core::type_err!("* wants int"));
                    }
                }
            } else if i < len && bytes[i].is_ascii_digit() {
                let start = i;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                Some(fmt[start..i].parse::<usize>().unwrap())
            } else {
                None
            };

            // Precision: .integer or .*
            let precision: Option<usize> = if i < len && bytes[i] == b'.' {
                i += 1;
                if i < len && bytes[i] == b'*' {
                    i += 1;
                    let p = str_printf_take_positional(&positional, &mut pos_idx)?;
                    match p.kind() {
                        ValueKind::Int(n) if n >= 0 => Some(n as usize),
                        ValueKind::Int(_) => Some(0),
                        _ => {
                            return Err(pyrust_core::type_err!("* wants int"));
                        }
                    }
                } else {
                    let start = i;
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == start {
                        Some(0)
                    } else {
                        Some(fmt[start..i].parse::<usize>().unwrap())
                    }
                }
            } else {
                None
            };

            // Length modifier: h, l, L — ignored (CPython ignores them too).
            if i < len && matches!(bytes[i], b'h' | b'l' | b'L') {
                i += 1;
            }

            if i >= len {
                return Err(pyrust_core::value_err!("incomplete format"));
            }
            let conv = bytes[i] as char;
            i += 1;

            // Get the argument value, running the zero-width `%s`/`%d` fast
            // path by reference before cloning when possible.
            let arg: Value = if let Some(key) = named_key {
                if is_mapping {
                    match args.kind() {
                        ValueKind::Dict(d) => {
                            let k = PyKey::Str(intern_string(key));
                            match d.get(&k) {
                                Some(v) => {
                                    if width.is_none()
                                        && try_fast_printf_arg(
                                            &mut out, conv, v, precision, flag_plus, flag_space,
                                        )
                                    {
                                        continue;
                                    }
                                    v.clone()
                                }
                                None => {
                                    return Err(PyError::key_error(Value::string(key)));
                                }
                            }
                        }
                        // dict subclass / custom mapping: subscript via
                        // `__getitem__` so `__missing__` and a custom `KeyError`
                        // are honoured (issue #2089).
                        _ => {
                            let v = self.eval_index(args, Value::string(key))?;
                            if width.is_none()
                                && try_fast_printf_arg(
                                    &mut out, conv, &v, precision, flag_plus, flag_space,
                                )
                            {
                                continue;
                            }
                            v
                        }
                    }
                } else {
                    return Err(pyrust_core::type_err!("format requires a mapping"));
                }
            } else {
                let arg_ref = match positional {
                    Some(items) if pos_idx < items.len() => {
                        let v = &items[pos_idx];
                        pos_idx += 1;
                        v
                    }
                    _ => {
                        return Err(pyrust_core::type_err!(
                            "not enough arguments for format string"
                        ));
                    }
                };
                if width.is_none()
                    && try_fast_printf_arg(
                        &mut out, conv, arg_ref, precision, flag_plus, flag_space,
                    )
                {
                    continue;
                }
                arg_ref.clone()
            };

            // Format the argument according to the conversion code.
            let formatted = self.str_printf_convert(
                conv,
                arg,
                precision,
                flag_plus,
                flag_space,
                flag_hash,
                i - 1,
                false,
            )?;

            // Apply width and alignment.
            let padded = apply_printf_width(formatted, width, flag_minus, flag_zero, conv);
            out.extend_from_slice(padded.as_bytes());
        }

        // Unconsumed positional arguments: raise TypeError, except when the
        // RHS is a mapping (matching CPython's `if (argidx < arglen && !dict)`
        // so `"hello" % {"a": 1}` and `"%%(not_named)s" % {"not_named": 1}`
        // succeed while `"%%(not_named)s %s" % {"not_named": 1}` formats the
        // dict as a single positional arg).
        if let Some(pos) = positional
            && pos_idx < pos.len()
            && !is_percent_format_mapping(args)
        {
            return Err(pyrust_core::type_err!(
                "not all arguments converted during string formatting"
            ));
        }

        // SAFETY: every byte appended to `out` came from a valid UTF-8 `&str`,
        // ASCII `'%'`, or ASCII decimal digits / `'-'`.
        let out_str = unsafe { std::str::from_utf8_unchecked(&out) };
        Ok(Value::string(out_str))
    }
}
