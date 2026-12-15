//! CPython `getargs.c` argument handling for the `_datetime` C types.
//!
//! The datetime types are implemented in C in CPython 3.12, so their argument
//! errors use the `PyArg_ParseTupleAndKeywords` / `METH_O` / `METH_NOARGS`
//! wording (`function missing required argument 'year' (pos 1)`,
//! `'x' is an invalid keyword argument for replace()`, ...), and integer
//! arguments go through the `"i"` converter (`__index__`, C `int` range).

use smallvec::SmallVec;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, error_type_name_str};
use crate::value::{Value, ValueKind};

/// One `PyArg_ParseTupleAndKeywords` format.
pub(crate) struct Spec {
    /// The `:name` suffix of the format (`None` reports `function`).
    pub(crate) fname: Option<&'static str>,
    /// The keyword list (every parameter may be passed by keyword).
    pub(crate) kwlist: &'static [&'static str],
    /// Number of required parameters (the position of `|`).
    pub(crate) min: usize,
    /// Number of parameters that may be passed positionally (the position of
    /// `$`, or `kwlist.len()` without keyword-only parameters).
    pub(crate) max: usize,
}

fn type_error(msg: String) -> PyError {
    PyError::named("TypeError", msg)
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

impl Spec {
    fn subject(&self) -> String {
        match self.fname {
            Some(name) => format!("{name}()"),
            None => "function".to_string(),
        }
    }
}

/// `Py_TYPE(arg)->tp_name`, or `None` for `None` (`converterr`).
pub(crate) fn arg_type_name(value: &Value) -> String {
    if value.is_none() {
        "None".to_string()
    } else {
        error_type_name_str(value).into_owned()
    }
}

/// `"{fname}() argument {n} must be {expected}, not {type}"` (`seterror`).
pub(crate) fn conversion_error(
    spec: &Spec,
    index: usize,
    expected: &str,
    value: &Value,
) -> PyError {
    let prefix = spec.fname.map(|n| format!("{n}() ")).unwrap_or_default();
    type_error(format!(
        "{prefix}argument {} must be {expected}, not {}",
        index + 1,
        arg_type_name(value)
    ))
}

/// `vgetargskeywords`: bind `args` (without the receiver) to `spec`, calling
/// `convert(index, value)` for each supplied parameter in order (so a
/// conversion error wins over a later missing-argument error, like CPython).
pub(crate) fn parse(
    spec: &Spec,
    args: &[ExpandedCallArg],
    mut convert: impl FnMut(usize, &Value) -> Result<()>,
) -> Result<()> {
    let len = spec.kwlist.len();
    let nargs = args.iter().filter(|a| a.name.is_none()).count();
    let kwargs: SmallVec<[(&str, &Value); 8]> = args
        .iter()
        .filter_map(|a| a.name.as_deref().map(|n| (n, &a.value)))
        .collect();
    let mut nkwargs = kwargs.len();
    if nargs + nkwargs > len {
        return Err(type_error(format!(
            "{} takes at most {len} {}argument{} ({} given)",
            spec.subject(),
            if nargs == 0 { "keyword " } else { "" },
            plural(len),
            nargs + nkwargs
        )));
    }
    let positional: SmallVec<[&Value; 8]> = args
        .iter()
        .filter(|a| a.name.is_none())
        .map(|a| &a.value)
        .collect();
    let mut done = false;
    for i in 0..len {
        if i == spec.max && spec.max < len && spec.max < nargs {
            return Err(if spec.max == 0 {
                type_error(format!("{} takes no positional arguments", spec.subject()))
            } else {
                type_error(format!(
                    "{} takes {} {} positional argument{} ({nargs} given)",
                    spec.subject(),
                    if spec.min < spec.max {
                        "at most"
                    } else {
                        "exactly"
                    },
                    spec.max,
                    plural(spec.max)
                ))
            });
        }
        let current = if i < nargs {
            Some(positional[i])
        } else if nkwargs > 0 {
            let found = kwargs
                .iter()
                .find(|(name, _)| *name == spec.kwlist[i])
                .map(|(_, v)| *v);
            if found.is_some() {
                nkwargs -= 1;
            }
            found
        } else {
            None
        };
        if let Some(value) = current {
            convert(i, value)?;
            continue;
        }
        if i < spec.min {
            return Err(type_error(format!(
                "{} missing required argument '{}' (pos {})",
                spec.subject(),
                spec.kwlist[i],
                i + 1
            )));
        }
        if nkwargs == 0 {
            done = true;
            break;
        }
    }
    if done || kwargs.is_empty() {
        return Ok(());
    }
    // Arguments given by name and position.
    for i in 0..nargs.min(len) {
        if kwargs.iter().any(|(name, _)| *name == spec.kwlist[i]) {
            return Err(type_error(format!(
                "argument for {} given by name ('{}') and position ({})",
                spec.subject(),
                spec.kwlist[i],
                i + 1
            )));
        }
    }
    for (name, _) in &kwargs {
        if !spec.kwlist.contains(name) {
            let target = match spec.fname {
                Some(n) => format!("{n}()"),
                None => "this function".to_string(),
            };
            return Err(type_error(format!(
                "'{name}' is an invalid keyword argument for {target}"
            )));
        }
    }
    Ok(())
}

/// `METH_NOARGS`: `"{qualname}() takes no arguments (N given)"`.
pub(crate) fn no_args(qualname: &str, args: &[ExpandedCallArg]) -> Result<()> {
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

/// `METH_O`: `"{qualname}() takes exactly one argument (N given)"`.
pub(crate) fn one_arg<'a>(qualname: &str, args: &'a [ExpandedCallArg]) -> Result<&'a Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{qualname}() takes no keyword arguments"
        )));
    }
    if args.len() != 1 {
        return Err(type_error(format!(
            "{qualname}() takes exactly one argument ({} given)",
            args.len()
        )));
    }
    Ok(&args[0].value)
}

/// `METH_VARARGS` + `PyArg_ParseTuple(args, "<n formats>:name")` with no
/// optional parameters.
pub(crate) fn exact_varargs<'a>(
    name: &str,
    count: usize,
    args: &'a [ExpandedCallArg],
) -> Result<Vec<&'a Value>> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!("{name}() takes no keyword arguments")));
    }
    if args.len() != count {
        return Err(type_error(format!(
            "{name}() takes exactly {count} argument{} ({} given)",
            plural(count),
            args.len()
        )));
    }
    Ok(args.iter().map(|a| &a.value).collect())
}

/// Split the receiver (`self` / `cls`) off a method's arguments.
pub(crate) fn receiver(args: &[ExpandedCallArg]) -> Result<(&Value, &[ExpandedCallArg])> {
    match args.split_first() {
        Some((first, rest)) => Ok((&first.value, rest)),
        None => Err(type_error("descriptor needs an argument".to_string())),
    }
}

/// `__index__`-converted integer value as `i128` (wide enough for every
/// check this module performs), or `None` when it does not fit.
fn index_value(interp: &mut Interpreter, value: &Value) -> Result<Option<i128>> {
    let resolved = match value.kind() {
        ValueKind::Int(n) => return Ok(Some(i128::from(n))),
        ValueKind::Bool(b) => return Ok(Some(i128::from(b))),
        ValueKind::Float(_) => {
            return Err(type_error(
                "'float' object cannot be interpreted as an integer".to_string(),
            ));
        }
        _ => interp.value_to_index(value, |v| {
            type_error(format!(
                "'{}' object cannot be interpreted as an integer",
                error_type_name_str(v)
            ))
        })?,
    };
    Ok(match resolved.kind() {
        ValueKind::Int(n) => Some(i128::from(n)),
        ValueKind::Bool(b) => Some(i128::from(b)),
        ValueKind::BigInt(b) => num_traits::ToPrimitive::to_i128(b),
        _ => None,
    })
}

/// The `"l"` (C `long`) converter's range: 32 bits on Windows, 64 elsewhere.
#[cfg(windows)]
fn fits_c_long(n: i128) -> bool {
    i32::try_from(n).is_ok()
}

#[cfg(not(windows))]
fn fits_c_long(n: i128) -> bool {
    i64::try_from(n).is_ok()
}

fn too_large_for_long() -> PyError {
    PyError::named("OverflowError", "Python int too large to convert to C long")
}

/// The `"i"` converter: `PyLong_AsLong` (via `__index__`) then a C `int`
/// range check.
pub(crate) fn c_int(interp: &mut Interpreter, value: &Value) -> Result<i32> {
    let n = index_value(interp, value)?.ok_or_else(too_large_for_long)?;
    if !fits_c_long(n) {
        return Err(too_large_for_long());
    }
    i32::try_from(n).map_err(|_| {
        PyError::named(
            "OverflowError",
            if n > 0 {
                "signed integer is greater than maximum"
            } else {
                "signed integer is less than minimum"
            },
        )
    })
}

/// The `"i"` converter used on a value already known to be an `int`
/// (`_PyLong_AsInt`): `"Python int too large to convert to C int"`.
pub(crate) fn as_c_int_strict(n: &num_bigint::BigInt) -> Result<i32> {
    num_traits::ToPrimitive::to_i32(n)
        .ok_or_else(|| PyError::named("OverflowError", "Python int too large to convert to C int"))
}

/// The text of `value` when it is a `str` (or subclass).
pub(crate) fn str_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    if !matches!(value.kind(), ValueKind::PyInstance(_)) {
        return None;
    }
    crate::interpreter::coerce_subclass_backing(value, &[])?
        .as_str()
        .map(str::to_string)
}
