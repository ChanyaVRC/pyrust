// `crypt` module — 100% native-Rust CPython 3.12.3 implementation (PEP 594, #4000).
//
// On Unix (`#[cfg(unix)]`): emits CPython 3.12.3's `DeprecationWarning` on import
// (`"'crypt' is deprecated and slated for removal in Python 3.13"`) and exposes
// `_Method`, `METHOD_SHA512`, `METHOD_SHA256`, `METHOD_BLOWFISH`, `METHOD_MD5`,
// `METHOD_CRYPT`, `methods`, `mksalt`, `crypt`, and `_saltchars`.
//
// On non-Unix (`#[cfg(not(unix))]`, Windows): raises
// `ImportError("The crypt module is not supported on Windows")` matching CPython 3.12.3's
// `Lib/crypt.py` without caching the module in `sys.modules`.
//
// Reference: <https://docs.python.org/3.12/library/crypt.html>

#[cfg(unix)]
pub(crate) use imp::*;

#[cfg(not(unix))]
use pyrust_derive::pyrust_module;

#[cfg(not(unix))]
pyrust_module! {}

#[cfg(not(unix))]
pub(crate) fn post_load_init(
    _interp: &mut crate::interpreter::Interpreter,
    _module: &std::rc::Rc<std::cell::RefCell<crate::value::PyModule>>,
) -> crate::error::Result<()> {
    Err(crate::error::PyError::named(
        "ImportError",
        "The crypt module is not supported on Windows",
    ))
}

#[cfg(unix)]
mod imp {
    use std::cell::RefCell;
    use std::rc::Rc;

    use num_traits::ToPrimitive;
    use pyrust_derive::pyrust_module;

    use super::{FN_PREFIX, MODULE_NAME};
    use crate::error::{PyError, Result};
    use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
    use crate::value::{PyModule, Value, ValueKind};

    const CRYPT_DOC: &str = "Wrapper to the POSIX crypt library call and associated functionality.";
    const METHOD_DOC: &str = "Class representing a salt method per the Modular Crypt Format or the\n    legacy 2-character crypt method.";
    const SALTCHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789./";
    const SALTCHARS_BYTES: &[u8; 64] =
        b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789./";

    fn call_kw(
        interp: &mut Interpreter,
        callee: Value,
        pos: &[Value],
        kw: &[(&str, Value)],
    ) -> Result<Value> {
        let mut expanded = Vec::with_capacity(pos.len() + kw.len());
        for v in pos {
            expanded.push(ExpandedCallArg {
                name: None,
                value: v.clone(),
            });
        }
        for (k, v) in kw {
            expanded.push(ExpandedCallArg {
                name: Some((*k).to_string()),
                value: v.clone(),
            });
        }
        interp.call_function_expanded(callee, &expanded)
    }

    fn builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
        let builtins_mod = interp.load_module("builtins")?;
        let f = interp.get_attr(&builtins_mod, name)?;
        call_kw(interp, f, args, &[])
    }

    fn isinstance(interp: &mut Interpreter, obj: &Value, cls: Value) -> Result<bool> {
        let v = builtin(interp, "isinstance", &[obj.clone(), cls])?;
        interp.truthy_value(&v)
    }

    fn py_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
        if let Some(s) = val.as_str() {
            return Ok(s.to_string());
        }
        let s = builtin(interp, "str", std::slice::from_ref(val))?;
        Ok(s.as_str().unwrap_or_default().to_string())
    }

    fn random_salt_chars(count: usize) -> Result<String> {
        let mut raw = vec![0u8; count];
        getrandom::getrandom(&mut raw)
            .map_err(|e| PyError::named("OSError", format!("getrandom failed: {e}")))?;
        let mut s = String::with_capacity(count);
        for b in raw {
            s.push(SALTCHARS_BYTES[(b & 0x3f) as usize] as char);
        }
        Ok(s)
    }

    /// Check `isinstance(val, int)` (includes `bool` and `BigInt`, matching Python).
    fn is_python_int(val: &Value) -> bool {
        matches!(
            val.kind(),
            ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
        )
    }

    /// Extract a non-negative power-of-2 log_rounds for Blowfish (`2**4` ..= `2**31`),
    /// matching CPython's `Lib/crypt.py` validation and exact error messages.
    fn validate_blowfish_rounds(val: &Value) -> Result<u32> {
        match val.kind() {
            ValueKind::Int(n) => {
                if n <= 0 || (n & (n - 1)) != 0 {
                    return Err(PyError::named(
                        "ValueError",
                        "rounds must be a power of 2".to_string(),
                    ));
                }
                let log_rounds = n.trailing_zeros();
                if !(4..=31).contains(&log_rounds) {
                    return Err(PyError::named(
                        "ValueError",
                        "rounds out of the range 2**4 to 2**31".to_string(),
                    ));
                }
                Ok(log_rounds)
            }
            ValueKind::Bool(b) => {
                if !b {
                    return Err(PyError::named(
                        "ValueError",
                        "rounds must be a power of 2".to_string(),
                    ));
                }
                // True == 1 == 2**0 -> out of range 2**4 to 2**31
                Err(PyError::named(
                    "ValueError",
                    "rounds out of the range 2**4 to 2**31".to_string(),
                ))
            }
            ValueKind::BigInt(bi) => {
                if bi.sign() != num_bigint::Sign::Plus {
                    return Err(PyError::named(
                        "ValueError",
                        "rounds must be a power of 2".to_string(),
                    ));
                }
                let log_rounds = bi.bits().saturating_sub(1);
                if bi.trailing_zeros() != Some(log_rounds) {
                    return Err(PyError::named(
                        "ValueError",
                        "rounds must be a power of 2".to_string(),
                    ));
                }
                if !(4..=31).contains(&log_rounds) {
                    return Err(PyError::named(
                        "ValueError",
                        "rounds out of the range 2**4 to 2**31".to_string(),
                    ));
                }
                Ok(log_rounds as u32)
            }
            _ => unreachable!("caller verified is_python_int"),
        }
    }

    /// Validate SHA-2 rounds in `1000..=999_999_999`.
    fn validate_sha2_rounds(val: &Value) -> Result<u64> {
        let out_of_range = || {
            PyError::named(
                "ValueError",
                "rounds out of the range 1000 to 999_999_999".to_string(),
            )
        };
        match val.kind() {
            ValueKind::Int(n) => {
                if (1_000..=999_999_999).contains(&n) {
                    Ok(n as u64)
                } else {
                    Err(out_of_range())
                }
            }
            ValueKind::Bool(_) => Err(out_of_range()),
            ValueKind::BigInt(bi) => match bi.to_i64() {
                Some(n) if (1_000..=999_999_999).contains(&n) => Ok(n as u64),
                _ => Err(out_of_range()),
            },
            _ => unreachable!("caller verified is_python_int"),
        }
    }

    fn mksalt_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
        let mut method: Option<Value> = None;
        let mut rounds: Option<Value> = None;
        let mut pos_count = 0usize;

        for arg in args {
            match arg.name.as_deref() {
                None => {
                    if pos_count == 0 {
                        method = Some(arg.value.clone());
                    } else {
                        return Err(PyError::named(
                            "TypeError",
                            format!(
                                "mksalt() takes from 0 to 1 positional arguments but {} were given",
                                pos_count + 1
                            ),
                        ));
                    }
                    pos_count += 1;
                }
                Some("method") => {
                    if method.is_some() {
                        return Err(PyError::named(
                            "TypeError",
                            "mksalt() got multiple values for argument 'method'".to_string(),
                        ));
                    }
                    method = Some(arg.value.clone());
                }
                Some("rounds") => {
                    if rounds.is_some() {
                        return Err(PyError::named(
                            "TypeError",
                            "mksalt() got multiple values for argument 'rounds'".to_string(),
                        ));
                    }
                    rounds = Some(arg.value.clone());
                }
                Some(other) => {
                    return Err(PyError::named(
                        "TypeError",
                        format!("mksalt() got an unexpected keyword argument '{other}'"),
                    ));
                }
            }
        }

        let method_val = match method {
            Some(v) if !v.is_none() => v,
            _ => {
                let crypt_mod = interp.load_module("crypt")?;
                let methods_val = interp.get_attr(&crypt_mod, "methods")?;
                interp.eval_index(&methods_val, Value::int(0))?
            }
        };

        let rounds_val = rounds.filter(|v| !v.is_none());
        if let Some(ref rv) = rounds_val
            && !is_python_int(rv)
        {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "{} object cannot be interpreted as an integer",
                    value_type_name_str(rv)
                ),
            ));
        }

        let ident_val = interp.get_attr(&method_val, "ident")?;
        let ident_str: Option<String> = match ident_val.kind() {
            ValueKind::None => None,
            ValueKind::Str(s) if s.is_empty() => None,
            ValueKind::Str(s) => Some(s.to_string()),
            _ => {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "method.ident must be str or None, not {}",
                        value_type_name_str(&ident_val)
                    ),
                ));
            }
        };

        let mut s = match &ident_str {
            None => String::new(),
            Some(ident) => format!("${ident}$"),
        };

        if let Some(ref ident) = ident_str
            && ident.starts_with('2')
        {
            let log_rounds = match &rounds_val {
                None => 12u32,
                Some(rv) => validate_blowfish_rounds(rv)?,
            };
            s.push_str(&format!("{log_rounds:02}$"));
        } else if matches!(ident_str.as_deref(), Some("5" | "6")) {
            if let Some(ref rv) = rounds_val {
                let n = validate_sha2_rounds(rv)?;
                s.push_str(&format!("rounds={n}$"));
            }
        } else if rounds_val.is_some() {
            let method_str = py_str(interp, &method_val)?;
            return Err(PyError::named(
                "ValueError",
                format!("{method_str} doesn't support the rounds argument"),
            ));
        }

        let salt_chars_val = interp.get_attr(&method_val, "salt_chars")?;
        let salt_chars: usize = match salt_chars_val.kind() {
            ValueKind::Int(n) if n >= 0 => n as usize,
            ValueKind::Bool(b) => usize::from(b),
            _ => {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "'{}' object cannot be interpreted as an integer",
                        value_type_name_str(&salt_chars_val)
                    ),
                ));
            }
        };

        s.push_str(&random_salt_chars(salt_chars)?);
        Ok(Value::string(s))
    }

    fn crypt_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
        let mut word: Option<Value> = None;
        let mut salt: Option<Value> = None;
        let mut pos_count = 0usize;

        for arg in args {
            match arg.name.as_deref() {
                None => {
                    match pos_count {
                        0 => word = Some(arg.value.clone()),
                        1 => salt = Some(arg.value.clone()),
                        _ => {
                            return Err(PyError::named(
                                "TypeError",
                                format!(
                                    "crypt() takes from 1 to 2 positional arguments but {} were given",
                                    pos_count + 1
                                ),
                            ));
                        }
                    }
                    pos_count += 1;
                }
                Some("word") => {
                    if word.is_some() {
                        return Err(PyError::named(
                            "TypeError",
                            "crypt() got multiple values for argument 'word'".to_string(),
                        ));
                    }
                    word = Some(arg.value.clone());
                }
                Some("salt") => {
                    if salt.is_some() {
                        return Err(PyError::named(
                            "TypeError",
                            "crypt() got multiple values for argument 'salt'".to_string(),
                        ));
                    }
                    salt = Some(arg.value.clone());
                }
                Some(other) => {
                    return Err(PyError::named(
                        "TypeError",
                        format!("crypt() got an unexpected keyword argument '{other}'"),
                    ));
                }
            }
        }

        let word_val = word.ok_or_else(|| {
            PyError::named(
                "TypeError",
                "crypt() missing 1 required positional argument: 'word'".to_string(),
            )
        })?;

        let crypt_mod = interp.load_module("crypt")?;
        let method_cls = interp.get_attr(&crypt_mod, "_Method")?;

        let salt_val = match salt {
            None => mksalt_impl(interp, &[])?,
            Some(v) if v.is_none() => mksalt_impl(interp, &[])?,
            Some(v) => {
                let is_method = isinstance(interp, &v, method_cls)?;
                if is_method {
                    let arg = ExpandedCallArg {
                        name: None,
                        value: v,
                    };
                    mksalt_impl(interp, &[arg])?
                } else {
                    v
                }
            }
        };

        let c_mod = interp.load_module("_crypt")?;
        let c_crypt = interp.get_attr(&c_mod, "crypt")?;
        call_kw(interp, c_crypt, &[word_val, salt_val], &[])
    }

    fn method_repr_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
        if args.len() != 1 || args[0].name.is_some() {
            return Err(PyError::named(
                "TypeError",
                "_Method.__repr__() takes 1 positional argument".to_string(),
            ));
        }
        let name_val = interp.get_attr(&args[0].value, "name")?;
        let name_str = py_str(interp, &name_val)?;
        Ok(Value::string(format!("<crypt.METHOD_{name_str}>")))
    }

    pub(crate) fn post_load_init(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        // Emit PEP 594 DeprecationWarning matching CPython 3.12.3
        let warnings_mod = interp.load_module("warnings")?;
        let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
        let dep_warn = lookup_exc_class("DeprecationWarning")
            .map(Value::py_class)
            .unwrap_or_else(Value::none);
        call_kw(
            interp,
            warn_fn,
            &[
                Value::string("'crypt' is deprecated and slated for removal in Python 3.13"),
                dep_warn,
            ],
            &[("stacklevel", Value::int(1))],
        )?;

        let c_crypt_mod = interp.load_module("_crypt")?;
        let errno_mod = interp.load_module("errno")?;
        let collections_mod = interp.load_module("collections")?;
        let namedtuple_fn = interp.get_attr(&collections_mod, "namedtuple")?;

        let nt_base_val = call_kw(
            interp,
            namedtuple_fn,
            &[
                Value::string("_Method"),
                Value::string("name ident salt_chars total_size"),
            ],
            &[("module", Value::string("crypt"))],
        )?;
        let nt_base_rc = match nt_base_val.kind() {
            ValueKind::PyClass(rc) => Rc::clone(rc),
            _ => {
                return Err(PyError::runtime(
                    "collections.namedtuple did not return a class".to_string(),
                ));
            }
        };

        let method_cls_rc = {
            let m = module.borrow();
            match m.attrs.get("_Method").map(|v| v.kind()) {
                Some(ValueKind::PyClass(rc)) => Rc::clone(rc),
                _ => {
                    return Err(PyError::runtime("crypt._Method missing".to_string()));
                }
            }
        };
        crate::builtin_modules::macros::link_class_bases(&method_cls_rc, vec![nt_base_rc]);
        method_cls_rc
            .borrow_mut()
            .attrs
            .insert("__doc__".to_string(), Value::string(METHOD_DOC));

        let method_cls_val = Value::py_class(method_cls_rc);
        let mk_method = |interp: &mut Interpreter,
                         name: &str,
                         ident: Option<&str>,
                         salt_chars: i64,
                         total_size: i64|
         -> Result<Value> {
            let ident_val = ident.map(Value::string).unwrap_or_else(Value::none);
            call_kw(
                interp,
                method_cls_val.clone(),
                &[
                    Value::string(name),
                    ident_val,
                    Value::int(salt_chars),
                    Value::int(total_size),
                ],
                &[],
            )
        };

        let m_sha512 = mk_method(interp, "SHA512", Some("6"), 16, 106)?;
        let m_sha256 = mk_method(interp, "SHA256", Some("5"), 16, 63)?;
        let m_blowfish = mk_method(interp, "BLOWFISH", Some("2b"), 22, 60)?;
        let m_md5 = mk_method(interp, "MD5", Some("1"), 8, 34)?;
        let m_crypt = mk_method(interp, "CRYPT", None, 2, 13)?;

        let methods_list = Value::list(vec![
            m_sha512.clone(),
            m_sha256.clone(),
            m_blowfish.clone(),
            m_md5.clone(),
            m_crypt.clone(),
        ]);

        let mut m = module.borrow_mut();
        m.attrs.insert("_crypt".to_string(), c_crypt_mod);
        m.attrs.insert("errno".to_string(), errno_mod);
        m.attrs.insert("warnings".to_string(), warnings_mod);
        m.attrs.insert("METHOD_SHA512".to_string(), m_sha512);
        m.attrs.insert("METHOD_SHA256".to_string(), m_sha256);
        m.attrs.insert("METHOD_BLOWFISH".to_string(), m_blowfish);
        m.attrs.insert("METHOD_MD5".to_string(), m_md5);
        m.attrs.insert("METHOD_CRYPT".to_string(), m_crypt);
        m.attrs.insert("methods".to_string(), methods_list);
        Ok(())
    }

    pyrust_module! {
        constants {
            "__doc__" => Value::string(CRYPT_DOC),
            "_saltchars" => Value::string(SALTCHARS),
        }

        /// Generate a salt for the specified method.
        fn mksalt(args) -> Result<Value> {
            mksalt_impl(_interp, args)
        }

        /// Return a string representing the one-way hash of a password, with a salt prepended.
        fn crypt(args) -> Result<Value> {
            crypt_impl(_interp, args)
        }

        class _Method {
            fn __repr__(args) -> Result<Value> {
                method_repr_impl(_interp, args)
            }
        }
    }
}
