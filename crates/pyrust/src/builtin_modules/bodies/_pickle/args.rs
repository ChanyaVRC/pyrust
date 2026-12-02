//! Argument binding for the Argument Clinic entry points of
//! `Modules/_pickle.c`: CPython 3.12's `_PyArg_UnpackKeywords` checks, in
//! its order and with its exact `TypeError` wordings.

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

use super::support::type_error;

/// One clinic signature.
pub(crate) struct Clinic {
    /// The `fname` of the parser (`"dumps"`, `"Pickler"`).
    pub(crate) fname: &'static str,
    /// Every parameter name, positional-only ones first.
    pub(crate) params: &'static [&'static str],
    /// How many leading parameters are positional-only.
    pub(crate) posonly: usize,
    /// How many leading parameters are required.
    pub(crate) minpos: usize,
    /// How many leading parameters may be passed by position.
    pub(crate) maxpos: usize,
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// Bind `args` to `sig`: one slot per parameter, `None` where omitted.
pub(crate) fn bind(sig: &Clinic, args: &[ExpandedCallArg]) -> Result<Vec<Option<Value>>> {
    let positional: Vec<&Value> = args
        .iter()
        .filter(|a| a.name.is_none())
        .map(|a| &a.value)
        .collect();
    let keywords: Vec<(&str, &Value)> = args
        .iter()
        .filter_map(|a| a.name.as_deref().map(|n| (n, &a.value)))
        .collect();
    let nargs = positional.len();
    let nkwargs = keywords.len();
    let maxargs = sig.params.len();
    let fname = sig.fname;
    let mut slots: Vec<Option<Value>> = vec![None; maxargs];

    if nkwargs == 0 && sig.minpos <= nargs && nargs <= sig.maxpos {
        for (slot, value) in slots.iter_mut().zip(positional) {
            *slot = Some(value.clone());
        }
        return Ok(slots);
    }
    let minposonly = sig.posonly.min(sig.minpos);
    if nargs + nkwargs > maxargs {
        return Err(type_error(format!(
            "{fname}() takes at most {maxargs} {}argument{} ({} given)",
            if nargs == 0 { "keyword " } else { "" },
            plural(maxargs),
            nargs + nkwargs
        )));
    }
    if nargs > sig.maxpos {
        if sig.maxpos == 0 {
            return Err(type_error(format!(
                "{fname}() takes no positional arguments"
            )));
        }
        return Err(type_error(format!(
            "{fname}() takes {} {} positional argument{} ({nargs} given)",
            if sig.minpos < sig.maxpos {
                "at most"
            } else {
                "exactly"
            },
            sig.maxpos,
            plural(sig.maxpos)
        )));
    }
    if nargs < minposonly {
        return Err(type_error(format!(
            "{fname}() takes {} {minposonly} positional argument{} ({nargs} given)",
            if minposonly < sig.maxpos {
                "at least"
            } else {
                "exactly"
            },
            plural(minposonly)
        )));
    }
    for (slot, value) in slots.iter_mut().zip(positional.iter()) {
        *slot = Some((*value).clone());
    }
    let mut remaining = nkwargs;
    let mut used = vec![false; nkwargs];
    for i in nargs.max(sig.posonly)..maxargs {
        let found = if remaining > 0 {
            keywords.iter().position(|(name, _)| *name == sig.params[i])
        } else if i >= sig.minpos {
            break;
        } else {
            None
        };
        match found {
            Some(k) => {
                slots[i] = Some(keywords[k].1.clone());
                used[k] = true;
                remaining -= 1;
            }
            None if i < sig.minpos => {
                return Err(type_error(format!(
                    "{fname}() missing required argument '{}' (pos {})",
                    sig.params[i],
                    i + 1
                )));
            }
            None => {}
        }
    }
    if remaining > 0 {
        for (i, param) in sig.params.iter().enumerate().take(nargs).skip(sig.posonly) {
            if keywords.iter().any(|(name, _)| name == param) {
                return Err(type_error(format!(
                    "argument for {fname}() given by name ('{param}') and position ({})",
                    i + 1
                )));
            }
        }
        for (k, (name, _)) in keywords.iter().enumerate() {
            if !used[k] && !sig.params[sig.posonly..].contains(name) {
                return Err(type_error(format!(
                    "'{name}' is an invalid keyword argument for {fname}()"
                )));
            }
        }
        return Err(type_error(format!(
            "invalid keyword argument for {fname}()"
        )));
    }
    Ok(slots)
}

/// The receiver and the positional arguments of a C method call
/// (`METH_NOARGS` / `METH_O`), rejecting keywords.
pub(crate) fn method_args<'a>(
    args: &'a [ExpandedCallArg],
    qualname: &str,
) -> Result<(&'a Value, Vec<&'a Value>)> {
    let mut positional = args.iter().filter(|a| a.name.is_none()).map(|a| &a.value);
    let Some(this) = positional.next() else {
        return Err(type_error(format!(
            "unbound method {qualname}() needs an argument"
        )));
    };
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{qualname}() takes no keyword arguments"
        )));
    }
    Ok((this, positional.collect()))
}

/// `METH_NOARGS`: the receiver of a call that takes no arguments.
pub(crate) fn no_args<'a>(args: &'a [ExpandedCallArg], qualname: &str) -> Result<&'a Value> {
    let (this, rest) = method_args(args, qualname)?;
    if !rest.is_empty() {
        return Err(type_error(format!(
            "{qualname}() takes no arguments ({} given)",
            rest.len()
        )));
    }
    Ok(this)
}

/// `METH_O`: the receiver and the single argument.
pub(crate) fn one_arg<'a>(
    args: &'a [ExpandedCallArg],
    qualname: &str,
) -> Result<(&'a Value, &'a Value)> {
    let (this, rest) = method_args(args, qualname)?;
    if rest.len() != 1 {
        return Err(type_error(format!(
            "{qualname}() takes exactly one argument ({} given)",
            rest.len()
        )));
    }
    Ok((this, rest[0]))
}
