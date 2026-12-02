//! CPython `getargs.c` argument handling for the `_decimal` C types.
//!
//! CPython 3.12's `decimal` is the C extension `_decimal`, so a bad call
//! reports the `PyArg_ParseTupleAndKeywords` / `METH_O` / `METH_NOARGS`
//! wordings (`function takes at most 1 argument (2 given)`, `'foo' is an
//! invalid keyword argument for this function`, ...).

use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Split the receiver (`self` / `cls`) off a method's arguments.
pub(super) fn receiver(args: &[ExpandedCallArg]) -> Result<(&Value, &[ExpandedCallArg])> {
    match args.split_first() {
        Some((first, rest)) if first.name.is_none() => Ok((&first.value, rest)),
        _ => Err(type_error("descriptor needs an argument")),
    }
}

/// `PyArg_ParseTupleAndKeywords` with a nameless format (`"O|OO"`): bind
/// `args` (without the receiver) to `kwlist`, of which the first `min` are
/// required.
pub(super) fn parse<'a, const N: usize>(
    kwlist: [&str; N],
    min: usize,
    args: &'a [ExpandedCallArg],
) -> Result<[Option<&'a Value>; N]> {
    let mut slots: [Option<&'a Value>; N] = [None; N];
    let nargs = args.iter().filter(|a| a.name.is_none()).count();
    let nkwargs = args.len() - nargs;
    if args.len() > N {
        return Err(type_error(format!(
            "function takes at most {N} {}argument{} ({} given)",
            if nargs == 0 { "keyword " } else { "" },
            plural(N),
            args.len()
        )));
    }
    for (position, arg) in args.iter().filter(|a| a.name.is_none()).enumerate() {
        slots[position] = Some(&arg.value);
    }
    let mut remaining = nkwargs;
    for (i, name) in kwlist.iter().enumerate() {
        if slots[i].is_some() {
            continue;
        }
        if remaining > 0
            && let Some(arg) = args.iter().find(|a| a.name.as_deref() == Some(*name))
        {
            slots[i] = Some(&arg.value);
            remaining -= 1;
            continue;
        }
        if i < min {
            return Err(type_error(format!(
                "function missing required argument '{name}' (pos {})",
                i + 1
            )));
        }
    }
    if remaining > 0 {
        // Arguments given by name and position, then unknown keywords.
        for (i, name) in kwlist.iter().enumerate().take(nargs) {
            if args.iter().any(|a| a.name.as_deref() == Some(*name)) {
                return Err(type_error(format!(
                    "argument for function given by name ('{name}') and position ({})",
                    i + 1
                )));
            }
        }
        for arg in args {
            if let Some(name) = arg.name.as_deref()
                && !kwlist.contains(&name)
            {
                return Err(type_error(format!(
                    "'{name}' is an invalid keyword argument for this function"
                )));
            }
        }
    }
    Ok(slots)
}

/// `METH_NOARGS`: `"{qualname}() takes no arguments (N given)"`.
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

/// `METH_O`: `"{qualname}() takes exactly one argument (N given)"`.
pub(super) fn one_arg<'a>(qualname: &str, args: &'a [ExpandedCallArg]) -> Result<&'a Value> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{qualname}() takes no keyword arguments"
        )));
    }
    match args {
        [only] => Ok(&only.value),
        _ => Err(type_error(format!(
            "{qualname}() takes exactly one argument ({} given)",
            args.len()
        ))),
    }
}

/// `METH_VARARGS` + `PyArg_ParseTuple(args, "OO")`: exactly `N` positional
/// arguments.
pub(super) fn exact<'a, const N: usize>(
    name: &str,
    args: &'a [ExpandedCallArg],
) -> Result<[&'a Value; N]> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!("{name}() takes no keyword arguments")));
    }
    if args.len() != N {
        return Err(type_error(format!(
            "function takes exactly {N} argument{} ({} given)",
            plural(N),
            args.len()
        )));
    }
    Ok(std::array::from_fn(|i| &args[i].value))
}

/// The two operands of a binary operator slot (`self` and `other`).
pub(super) fn operands<'a>(
    name: &str,
    args: &'a [ExpandedCallArg],
) -> Result<(&'a Value, &'a Value)> {
    match args {
        [a, b] if a.name.is_none() && b.name.is_none() => Ok((&a.value, &b.value)),
        _ => Err(type_error(format!(
            "expected 1 argument, got {} ({name})",
            args.len().saturating_sub(1)
        ))),
    }
}
