//! CPython `initialize_locals` argument binding for the `def`s of
//! `Lib/threading.py`, plus the `PyArg_Parse*` checks of the `_thread`
//! C callables the module re-exports (`lock.acquire`, `stack_size`, ...).
//!
//! The `def`s are plain Python functions in CPython, so their `TypeError`s
//! use the interpreter's wording and check order: keyword arguments first
//! (positional-only names, unknown names, duplicates), then too many
//! positional arguments, then missing positional arguments.

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

use super::support::type_error;

/// The signature of one Python `def`.
pub(crate) struct Sig {
    /// `co_qualname` (`"Thread.join"`).
    pub(super) qualname: &'static str,
    /// Positional parameters, `self` included.
    pub(super) params: &'static [&'static str],
    /// How many leading `params` are positional-only (`/`).
    pub(super) posonly: usize,
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// Keyword-only parameters; every one in `threading` has a default.
    pub(super) kwonly: &'static [&'static str],
    /// `**kwargs` present.
    pub(super) var_kw: bool,
}

/// `def qualname(params...)` with `defaults` trailing defaults.
pub(crate) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos: false,
        kwonly: &[],
        var_kw: false,
    }
}

/// `def qualname(params..., *args)`.
pub(crate) const fn sig_star(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos: true,
        kwonly: &[],
        var_kw: false,
    }
}

/// `def qualname(params..., *args, **kwargs)`.
pub(crate) const fn sig_star_kw(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos: true,
        kwonly: &[],
        var_kw: true,
    }
}

/// `def qualname(params..., *args, kwonly..., **kwargs)`.
pub(crate) const fn sig_star_kwonly_kw(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    kwonly: &'static [&'static str],
) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos: true,
        kwonly,
        var_kw: true,
    }
}

/// `def qualname(params..., *, kwonly...)`.
pub(crate) const fn sig_kwonly(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    kwonly: &'static [&'static str],
) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos: false,
        kwonly,
        var_kw: false,
    }
}

/// `def qualname(params..., [*args,] kwonly..., [**kwargs])`; every
/// keyword-only parameter has a default.
pub(crate) const fn sig_general(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    var_pos: bool,
    kwonly: &'static [&'static str],
    var_kw: bool,
) -> Sig {
    Sig {
        qualname,
        params,
        posonly: 0,
        defaults,
        var_pos,
        kwonly,
        var_kw,
    }
}

/// `def qualname(params..., /)` (every parameter positional-only).
pub(super) const fn sig_posonly(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        posonly: params.len(),
        defaults,
        var_pos: false,
        kwonly: &[],
        var_kw: false,
    }
}

/// Arguments bound to a [`Sig`].
pub(crate) struct Bound {
    /// The positional slots followed by the keyword-only slots, `None` where
    /// the default applies.
    slots: Vec<Option<Value>>,
    /// Extra positional arguments collected by `*args`.
    pub(crate) var_pos: Vec<Value>,
    /// Extra keyword arguments collected by `**kwargs`, in call order.
    pub(crate) var_kw: Vec<(String, Value)>,
}

impl Bound {
    /// The bound value of slot `i`, or `dflt()` when it was not passed.
    pub(crate) fn or(&mut self, i: usize, dflt: impl FnOnce() -> Value) -> Value {
        self.slots[i].take().unwrap_or_else(dflt)
    }

    /// The bound value of slot `i`, or Python `None`.
    pub(crate) fn or_none(&mut self, i: usize) -> Value {
        self.or(i, Value::none)
    }

    /// The bound value of required slot `i`.
    pub(crate) fn req(&mut self, i: usize) -> Value {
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
pub(crate) fn bind(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    let n = sig.params.len();
    let mut slots: Vec<Option<Value>> = vec![None; n + sig.kwonly.len()];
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
    let mut var_kw = Vec::new();
    let mut posonly_as_kw: Vec<&str> = Vec::new();
    for arg in args {
        let Some(name) = arg.name.as_deref() else {
            continue;
        };
        let position = sig
            .params
            .iter()
            .chain(sig.kwonly.iter())
            .position(|param| *param == name);
        match position {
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
                if var_kw.iter().any(|(k, _): &(String, Value)| k == name) {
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
        let kwonly_given = slots[n..].iter().filter(|s| s.is_some()).count();
        let (takes, plural_s) = if sig.defaults > 0 {
            (format!("from {} to {n}", n - sig.defaults), "s")
        } else {
            (n.to_string(), plural(n))
        };
        let kwonly_sig = if kwonly_given > 0 {
            format!(
                " positional argument{} (and {kwonly_given} keyword-only argument{})",
                plural(given),
                plural(kwonly_given)
            )
        } else {
            String::new()
        };
        return Err(type_error(format!(
            "{}() takes {takes} positional argument{plural_s} but {given}{kwonly_sig} {} given",
            sig.qualname,
            if given == 1 && kwonly_given == 0 {
                "was"
            } else {
                "were"
            }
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

// --- C-level (`PyArg_Parse*`) argument checks --------------------------------

/// The receiver of a C method (`args[0]`).
pub(crate) fn receiver(args: &[ExpandedCallArg]) -> Result<(&Value, &[ExpandedCallArg])> {
    match args.split_first() {
        Some((first, rest)) if first.name.is_none() => Ok((&first.value, rest)),
        _ => Err(type_error("descriptor needs an argument")),
    }
}

/// `METH_NOARGS`: `"{name}() takes no arguments ({n} given)"`.
pub(crate) fn no_args(name: &str, rest: &[ExpandedCallArg]) -> Result<()> {
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!("{name}() takes no keyword arguments")));
    }
    if !rest.is_empty() {
        return Err(type_error(format!(
            "{name}() takes no arguments ({} given)",
            rest.len()
        )));
    }
    Ok(())
}

/// `METH_VARARGS` without keywords: any positional arguments.
pub(super) fn varargs_no_kw(name: &str, rest: &[ExpandedCallArg]) -> Result<Vec<Value>> {
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!("{name}() takes no keyword arguments")));
    }
    Ok(rest.iter().map(|a| a.value.clone()).collect())
}

/// `PyArg_ParseTupleAndKeywords(args, kw, "|...:fname", kwlist)`: up to
/// `kwlist.len()` optional arguments by position or keyword.
pub(crate) fn parse_optional(
    fname: &str,
    kwlist: &[&str],
    rest: &[ExpandedCallArg],
) -> Result<Vec<Option<Value>>> {
    let mut slots: Vec<Option<Value>> = vec![None; kwlist.len()];
    let positional: Vec<&Value> = rest
        .iter()
        .filter(|a| a.name.is_none())
        .map(|a| &a.value)
        .collect();
    let total = rest.len();
    if total > kwlist.len() {
        return Err(type_error(format!(
            "{fname}() takes at most {} argument{} ({total} given)",
            kwlist.len(),
            plural(kwlist.len())
        )));
    }
    for (i, value) in positional.iter().enumerate() {
        slots[i] = Some((*value).clone());
    }
    for arg in rest {
        let Some(name) = arg.name.as_deref() else {
            continue;
        };
        match kwlist.iter().position(|k| *k == name) {
            Some(i) if slots[i].is_some() => {
                return Err(type_error(format!(
                    "argument for {fname}() given by name ('{name}') and position ({})",
                    i + 1
                )));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None => {
                return Err(type_error(format!(
                    "'{name}' is an invalid keyword argument for {fname}()"
                )));
            }
        }
    }
    Ok(slots)
}
