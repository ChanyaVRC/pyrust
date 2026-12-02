//! Argument binding for the native `weakref` port.
//!
//! Two families, as in CPython 3.12.3:
//! - the `def`s of `Lib/weakref.py` / `Lib/_weakrefset.py` bind like any
//!   Python function (`initialize_locals` wording and check order: keyword
//!   arguments first, then too many positional arguments, then missing ones);
//! - the C callables of `Modules/_weakref.c` / `Objects/weakrefobject.c` use
//!   `PyArg_UnpackTuple` / `_PyArg_NoKeywords` wording.

use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

/// The signature of one Python `def`.
pub(super) struct Sig {
    /// `co_qualname` (`"WeakSet.add"`).
    pub(super) qualname: &'static str,
    /// Positional parameters, `self` included.
    pub(super) params: &'static [&'static str],
    /// How many leading `params` are positional-only (`/`).
    pub(super) posonly: usize,
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// `**kwargs` present.
    pub(super) var_kw: bool,
}

/// Arguments bound to a [`Sig`].
pub(super) struct Bound {
    /// The positional slots, `None` where the default applies.
    slots: Vec<Option<Value>>,
    /// Extra positional arguments collected by `*args`.
    pub(super) var_pos: Vec<Value>,
    /// Extra keyword arguments collected by `**kwargs`, in call order.
    pub(super) var_kw: Vec<(String, Value)>,
}

impl Bound {
    /// The bound value of slot `i`, if it was passed.
    pub(super) fn opt(&mut self, i: usize) -> Option<Value> {
        self.slots[i].take()
    }

    /// The bound value of slot `i`, or Python `None`.
    pub(super) fn or_none(&mut self, i: usize) -> Value {
        self.slots[i].take().unwrap_or_else(Value::none)
    }

    /// The bound value of a required slot `i`.
    pub(super) fn req(&mut self, i: usize) -> Value {
        self.slots[i].take().unwrap_or_else(Value::none)
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// `'a'`, `'a' and 'b'`, `'a', 'b', and 'c'` (CPython's `format_missing`).
fn format_names(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
    match quoted.len() {
        0 => String::new(),
        1 => quoted[0].clone(),
        2 => format!("{} and {}", quoted[0], quoted[1]),
        n => format!("{}, and {}", quoted[..n - 1].join(", "), quoted[n - 1]),
    }
}

/// Bind call arguments the way CPython binds a Python function's.
pub(super) fn bind(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    let n = sig.params.len();
    let mut slots: Vec<Option<Value>> = vec![None; n];
    let mut var_pos = Vec::new();
    let mut given = 0usize;
    for arg in args.iter().filter(|a| a.name.is_none()) {
        if given < n {
            slots[given] = Some(arg.value.clone());
        } else if sig.var_pos {
            var_pos.push(arg.value.clone());
        }
        given += 1;
    }
    let mut var_kw: Vec<(String, Value)> = Vec::new();
    let mut posonly_as_kw: Vec<&str> = Vec::new();
    for arg in args {
        let Some(name) = arg.name.as_deref() else {
            continue;
        };
        match sig.params.iter().position(|param| *param == name) {
            Some(i) if i < sig.posonly => {
                if sig.var_kw {
                    var_kw.push((name.to_string(), arg.value.clone()));
                } else {
                    posonly_as_kw.push(sig.params[i]);
                }
            }
            Some(i) if slots[i].is_some() => {
                return Err(type_error(format!(
                    "{}() got multiple values for argument '{name}'",
                    sig.qualname
                )));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None if sig.var_kw => {
                if var_kw.iter().any(|(k, _)| k == name) {
                    return Err(type_error(format!(
                        "{}() got multiple values for keyword argument '{name}'",
                        sig.qualname
                    )));
                }
                var_kw.push((name.to_string(), arg.value.clone()));
            }
            None => {
                return Err(type_error(format!(
                    "{}() got an unexpected keyword argument '{name}'",
                    sig.qualname
                )));
            }
        }
    }
    if !posonly_as_kw.is_empty() {
        return Err(type_error(format!(
            "{}() got some positional-only arguments passed as keyword arguments: '{}'",
            sig.qualname,
            posonly_as_kw.join(", ")
        )));
    }
    if given > n && !sig.var_pos {
        let (takes, plural_s) = if sig.defaults > 0 {
            (format!("from {} to {n}", n - sig.defaults), "s")
        } else {
            (n.to_string(), plural(n))
        };
        return Err(type_error(format!(
            "{}() takes {takes} positional argument{plural_s} but {given} {} given",
            sig.qualname,
            if given == 1 { "was" } else { "were" }
        )));
    }
    let required = n - sig.defaults;
    let missing: Vec<&str> = (0..required)
        .filter(|&i| slots[i].is_none())
        .map(|i| sig.params[i])
        .collect();
    if !missing.is_empty() {
        return Err(type_error(format!(
            "{}() missing {} required positional argument{}: {}",
            sig.qualname,
            missing.len(),
            plural(missing.len()),
            format_names(&missing)
        )));
    }
    Ok(Bound {
        slots,
        var_pos,
        var_kw,
    })
}

/// The receiver of a native method (`args[0]`) and the remaining arguments.
pub(super) fn receiver<'a>(
    args: &'a [ExpandedCallArg],
    qualname: &str,
) -> Result<(&'a Value, &'a [ExpandedCallArg])> {
    match args.split_first() {
        Some((first, rest)) if first.name.is_none() => Ok((&first.value, rest)),
        _ => Err(type_error(format!(
            "descriptor '{qualname}' of object needs an argument"
        ))),
    }
}

/// `_PyArg_NoKeywords(name, kwargs)`: `"{name}() takes no keyword arguments"`.
pub(super) fn no_keywords(name: &str, args: &[ExpandedCallArg]) -> Result<()> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!("{name}() takes no keyword arguments")));
    }
    Ok(())
}

/// `PyArg_UnpackTuple(args, name, min, max, ...)` over the positional
/// arguments (keywords are the caller's business).
pub(super) fn unpack_tuple(
    name: &str,
    args: &[ExpandedCallArg],
    min: usize,
    max: usize,
) -> Result<Vec<Value>> {
    let positional: Vec<Value> = args
        .iter()
        .filter(|a| a.name.is_none())
        .map(|a| a.value.clone())
        .collect();
    let n = positional.len();
    if n < min {
        return Err(type_error(format!(
            "{name} expected {}{min} argument{}, got {n}",
            if min == max { "" } else { "at least " },
            plural(min)
        )));
    }
    if n > max {
        return Err(type_error(format!(
            "{name} expected {}{max} argument{}, got {n}",
            if min == max { "" } else { "at most " },
            plural(max)
        )));
    }
    Ok(positional)
}

/// The positional arguments of a C slot wrapper taking exactly `count`
/// (`"expected 1 argument, got 0"`), as `wrap_binaryfunc` & co. report.
pub(super) fn exact_positional(
    args: &[ExpandedCallArg],
    count: usize,
    name: &str,
) -> Result<Vec<Value>> {
    no_keywords(name, args)?;
    let values: Vec<Value> = args.iter().map(|a| a.value.clone()).collect();
    if values.len() != count {
        return Err(type_error(format!(
            "expected {count} argument{}, got {}",
            plural(count),
            values.len()
        )));
    }
    Ok(values)
}
