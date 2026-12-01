//! Argument Clinic style argument handling for the `_sqlite3` C entry points.
//!
//! `_sqlite3` is a C extension, so wrong-arity and wrong-type diagnostics use
//! the `getargs.c` / Argument Clinic wordings (`"execute expected at least 1
//! argument, got 0"`, `"Connection() missing required argument 'database'
//! (pos 1)"`, `"execute() argument 1 must be str, not int"`, ...) rather than
//! the Python-function wording the macro signatures produce.

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// One Argument Clinic signature.
pub(super) struct Clinic {
    /// The `fname` used in messages (`"execute"`, `"Connection"`, ...).
    pub(super) fname: &'static str,
    /// Positional parameters (positional-only first), then keyword-only ones.
    pub(super) params: &'static [&'static str],
    /// How many leading `params` are positional-only (`/`).
    pub(super) posonly: usize,
    /// How many leading `params` are required.
    pub(super) required: usize,
    /// How many `params` may be passed by position (the rest are `*`-only).
    pub(super) maxpos: usize,
}

/// Arguments bound to a [`Clinic`] signature; unset optional slots stay `None`.
pub(super) struct Bound(Vec<Option<Value>>);

impl Bound {
    /// The bound value of required slot `i`.
    pub(super) fn req(&mut self, i: usize) -> Value {
        self.0[i].take().unwrap_or_else(Value::none)
    }

    /// The bound value of slot `i`, if passed.
    pub(super) fn opt(&mut self, i: usize) -> Option<Value> {
        self.0[i].take()
    }
}

/// Split raw call arguments into positional values and `(name, value)` pairs.
pub(super) fn split(args: &[ExpandedCallArg]) -> (Vec<Value>, Vec<(&str, Value)>) {
    let mut positional = Vec::with_capacity(args.len());
    let mut keywords = Vec::new();
    for arg in args {
        match &arg.name {
            Some(name) => keywords.push((name.as_str(), arg.value.clone())),
            None => positional.push(arg.value.clone()),
        }
    }
    (positional, keywords)
}

impl Clinic {
    /// Bind `args` (the bound `self`, if any, already stripped).
    pub(super) fn bind(&self, args: &[ExpandedCallArg]) -> Result<Bound> {
        let (positional, keywords) = split(args);
        let nargs = positional.len();
        // `_PyArg_CheckPositional` for an all-positional-only signature.
        if self.posonly == self.params.len() {
            if !keywords.is_empty() {
                return Err(type_error(format!(
                    "{}() takes no keyword arguments",
                    self.fname
                )));
            }
            let (min, max) = (self.required, self.params.len());
            if nargs < min || nargs > max {
                let (bound, word) = if nargs < min {
                    (min, if min == max { "" } else { "at least " })
                } else {
                    (max, if min == max { "" } else { "at most " })
                };
                return Err(type_error(format!(
                    "{} expected {word}{bound} argument{}, got {nargs}",
                    self.fname,
                    plural(bound)
                )));
            }
            let mut slots: Vec<Option<Value>> = positional.into_iter().map(Some).collect();
            slots.resize(max, None);
            return Ok(Bound(slots));
        }
        // `_PyArg_UnpackKeywords`.
        let maxargs = self.params.len();
        let nkw = keywords.len();
        if nargs + nkw > maxargs {
            return Err(type_error(format!(
                "{}() takes at most {maxargs} {}argument{} ({} given)",
                self.fname,
                if nargs == 0 { "keyword " } else { "" },
                plural(maxargs),
                nargs + nkw
            )));
        }
        if nargs > self.maxpos {
            if self.maxpos == 0 {
                return Err(type_error(format!(
                    "{}() takes no positional arguments",
                    self.fname
                )));
            }
            return Err(type_error(format!(
                "{}() takes {} {} positional argument{} ({nargs} given)",
                self.fname,
                if self.required < self.maxpos {
                    "at most"
                } else {
                    "exactly"
                },
                self.maxpos,
                plural(self.maxpos)
            )));
        }
        let minposonly = self.posonly.min(self.required);
        if nargs < minposonly {
            return Err(type_error(format!(
                "{}() takes {} {minposonly} positional argument{} ({nargs} given)",
                self.fname,
                if minposonly < self.maxpos {
                    "at least"
                } else {
                    "exactly"
                },
                plural(minposonly)
            )));
        }
        let mut slots: Vec<Option<Value>> = vec![None; maxargs];
        for (i, value) in positional.into_iter().enumerate() {
            slots[i] = Some(value);
        }
        let mut used = vec![false; nkw];
        for i in nargs.max(self.posonly)..maxargs {
            let name = self.params[i];
            if let Some(k) = keywords.iter().position(|(kw, _)| *kw == name) {
                used[k] = true;
                slots[i] = Some(keywords[k].1.clone());
            } else if i < self.required {
                return Err(type_error(format!(
                    "{}() missing required argument '{name}' (pos {})",
                    self.fname,
                    i + 1
                )));
            }
        }
        if used.iter().any(|u| !u) {
            for i in self.posonly..nargs {
                if keywords.iter().any(|(kw, _)| *kw == self.params[i]) {
                    return Err(type_error(format!(
                        "argument for {}() given by name ('{}') and position ({})",
                        self.fname,
                        self.params[i],
                        i + 1
                    )));
                }
            }
            if let Some(k) = used.iter().position(|u| !u) {
                return Err(type_error(format!(
                    "'{}' is an invalid keyword argument for {}()",
                    keywords[k].0, self.fname
                )));
            }
        }
        Ok(Bound(slots))
    }
}

/// A `METH_NOARGS` method (bound `self` already stripped).
pub(super) fn no_args(qualname: &str, args: &[ExpandedCallArg]) -> Result<()> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{qualname}() takes no keyword arguments"
        )));
    }
    if !args.is_empty() {
        return Err(type_error(format!(
            "{qualname}() takes no arguments ({} given)",
            args.len()
        )));
    }
    Ok(())
}

/// The receiver of a raw `fn m(args)` method and the remaining arguments.
pub(super) fn receiver<'a>(
    qualname: &str,
    args: &'a [ExpandedCallArg],
) -> Result<(&'a Value, &'a [ExpandedCallArg])> {
    match args.split_first() {
        Some((first, rest)) if first.name.is_none() => Ok((&first.value, rest)),
        _ => Err(type_error(format!(
            "descriptor '{qualname}' of object needs an argument"
        ))),
    }
}

/// The Clinic message for a mistyped argument: `"{fname}() argument {n} must
/// be {expected}, not {type}"` (`n` is `'name'` for keyword-capable params).
pub(super) fn arg_type_error(fname: &str, arg: &str, expected: &str, got: &Value) -> PyError {
    type_error(format!(
        "{fname}() argument {arg} must be {expected}, not {}",
        value_type_name_str(got)
    ))
}

/// The text of an exact `str` or a `str` subclass instance (`PyUnicode_Check`).
pub(super) fn str_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    let backing = crate::interpreter::builtin_data_backing(value)?;
    backing.as_str().map(str::to_owned)
}

/// Clinic `str` converter (`const char *`): `str` without embedded NULs.
pub(super) fn c_str(fname: &str, arg: &str, value: &Value) -> Result<String> {
    let Some(text) = str_text(value) else {
        return Err(arg_type_error(fname, arg, "str", value));
    };
    if text.contains('\0') {
        return Err(value_error("embedded null character"));
    }
    Ok(text)
}

/// `true` for an `int` (or `int` subclass) that is not a `bool`-only check:
/// CPython's `PyLong_Check` (which includes `bool`).
pub(super) fn is_int(value: &Value) -> bool {
    match value.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => true,
        ValueKind::PyInstance(_) => {
            crate::interpreter::builtin_data_backing(value).is_some_and(|b| {
                matches!(
                    b.kind(),
                    ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
                )
            })
        }
        _ => false,
    }
}

/// The integer behind `value` through the `__index__` protocol, as an
/// `i64` (`None` when it does not fit).
fn index_i64(interp: &mut Interpreter, value: &Value) -> Result<Option<i64>> {
    let index = interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            value_type_name_str(v)
        ))
    })?;
    Ok(match index.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => None,
    })
}

/// Clinic `int` converter (C `int`, via `__index__`).
pub(super) fn c_int(interp: &mut Interpreter, value: &Value) -> Result<i32> {
    match index_i64(interp, value)? {
        Some(n) => i32::try_from(n).map_err(|_| int_overflow()),
        None => Err(int_overflow()),
    }
}

fn int_overflow() -> PyError {
    PyError::named(
        "OverflowError",
        "Python int too large to convert to C int".to_string(),
    )
}

/// Clinic `sqlite3_int64` converter.
pub(super) fn c_int64(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    match index_i64(interp, value)? {
        Some(n) => Ok(n),
        None => Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C long".to_string(),
        )),
    }
}

/// Clinic `double` converter (`PyFloat_AsDouble`).
pub(super) fn c_double(interp: &mut Interpreter, value: &Value) -> Result<f64> {
    match value.kind() {
        ValueKind::Float(f) => return Ok(f),
        ValueKind::Int(n) => return Ok(n as f64),
        ValueKind::Bool(b) => return Ok(f64::from(u8::from(b))),
        _ => {}
    }
    let has_float = matches!(value.kind(), ValueKind::BigInt(_))
        || crate::interpreter::lookup_value_special_method(value, "__float__").is_some()
        || crate::interpreter::lookup_value_special_method(value, "__index__").is_some();
    if has_float {
        let builtins = interp.load_module("builtins")?;
        let float_cls = interp.get_attr(&builtins, "float")?;
        let converted = interp.call_function_expanded(
            float_cls,
            &[ExpandedCallArg {
                name: None,
                value: value.clone(),
            }],
        )?;
        if let ValueKind::Float(f) = converted.kind() {
            return Ok(f);
        }
    }
    Err(type_error(format!(
        "must be real number, not {}",
        value_type_name_str(value)
    )))
}

/// Clinic `bool` converter (`PyObject_IsTrue`).
pub(super) fn c_bool(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}
