//! CPython `initialize_locals` argument binding for the `def`s of
//! `Lib/typing.py`.
//!
//! They are plain Python functions in CPython, so their `TypeError`s use the
//! interpreter's wording and check order: keyword arguments first
//! (positional-only names, unknown names, duplicates), then too many
//! positional arguments, then missing positional arguments.

use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

/// The signature of one Python `def`.
pub(super) struct Sig {
    /// `co_qualname` (`"NewType.__init__"`).
    pub(super) qualname: &'static str,
    /// Positional parameters, `self` / `cls` included.
    pub(super) params: &'static [&'static str],
    /// How many leading `params` are positional-only (`/`).
    pub(super) posonly: usize,
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// Keyword-only parameters; every one in `typing` has a default.
    pub(super) kwonly: &'static [&'static str],
    /// `**kwargs` present.
    pub(super) var_kw: bool,
}

/// `def qualname(params...)` with `defaults` trailing defaults.
pub(super) const fn sig(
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

/// `def qualname(params..., /)`: every parameter positional-only.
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
pub(super) struct Bound {
    /// The positional slots followed by the keyword-only slots, `None` where
    /// the default applies.
    slots: Vec<Option<Value>>,
    /// Extra keyword arguments collected by `**kwargs`, in call order.
    pub(super) var_kw: Vec<(String, Value)>,
}

impl Bound {
    /// The bound value of slot `i`, or `None` when it was not passed.
    pub(super) fn take(&mut self, i: usize) -> Option<Value> {
        self.slots[i].take()
    }

    /// The bound value of slot `i`, or `dflt()` when it was not passed.
    pub(super) fn or(&mut self, i: usize, dflt: impl FnOnce() -> Value) -> Value {
        self.slots[i].take().unwrap_or_else(dflt)
    }

    /// The bound value of slot `i`, or Python `None`.
    pub(super) fn or_none(&mut self, i: usize) -> Value {
        self.or(i, Value::none)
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
        if let Some(i) = sig.params[..sig.posonly].iter().position(|p| *p == name) {
            if sig.var_kw {
                var_kw.push((name.to_string(), arg.value.clone()));
            } else {
                posonly_as_kw.push(sig.params[i]);
            }
            continue;
        }
        let position = sig
            .params
            .iter()
            .chain(sig.kwonly.iter())
            .position(|param| *param == name);
        match position {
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
                if !posonly_as_kw.is_empty() {
                    break;
                }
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
    let _ = var_pos;
    Ok(Bound { slots, var_kw })
}

// --- the `def`s of `Lib/typing.py` -----------------------------------------

pub(super) const GET_ORIGIN: Sig = sig("get_origin", &["tp"], 0);
pub(super) const GET_ARGS: Sig = sig("get_args", &["tp"], 0);
pub(super) const GET_TYPE_HINTS: Sig = sig(
    "get_type_hints",
    &["obj", "globalns", "localns", "include_extras"],
    3,
);
pub(super) const TYPE_CHECK: Sig = Sig {
    qualname: "_type_check",
    params: &["arg", "msg", "is_argument", "module"],
    posonly: 0,
    defaults: 2,
    var_pos: false,
    kwonly: &["allow_special_forms"],
    var_kw: false,
};
pub(super) const TP_CACHE: Sig = Sig {
    qualname: "_tp_cache",
    params: &["func"],
    posonly: 1,
    defaults: 1,
    var_pos: false,
    kwonly: &["typed"],
    var_kw: false,
};
pub(super) const TYPE_REPR: Sig = sig("_type_repr", &["obj"], 0);
pub(super) const RUNTIME_CHECKABLE: Sig = sig("runtime_checkable", &["cls"], 0);
pub(super) const CAST: Sig = sig("cast", &["typ", "val"], 0);
pub(super) const ASSERT_TYPE: Sig = sig_posonly("assert_type", &["val", "typ"], 0);
pub(super) const ASSERT_NEVER: Sig = sig_posonly("assert_never", &["arg"], 0);
pub(super) const REVEAL_TYPE: Sig = sig_posonly("reveal_type", &["obj"], 0);
pub(super) const FINAL: Sig = sig("final", &["f"], 0);
pub(super) const OVERRIDE: Sig = sig_posonly("override", &["method"], 0);
pub(super) const NO_TYPE_CHECK: Sig = sig("no_type_check", &["arg"], 0);
pub(super) const NO_TYPE_CHECK_DECORATOR: Sig = sig("no_type_check_decorator", &["decorator"], 0);
pub(super) const OVERLOAD: Sig = sig("overload", &["func"], 0);
pub(super) const GET_OVERLOADS: Sig = sig("get_overloads", &["func"], 0);
pub(super) const CLEAR_OVERLOADS: Sig = sig("clear_overloads", &[], 0);
pub(super) const IS_TYPEDDICT: Sig = sig("is_typeddict", &["tp"], 0);
pub(super) const DATACLASS_TRANSFORM: Sig = Sig {
    qualname: "dataclass_transform",
    params: &[],
    posonly: 0,
    defaults: 0,
    var_pos: false,
    kwonly: &[
        "eq_default",
        "order_default",
        "kw_only_default",
        "frozen_default",
        "field_specifiers",
    ],
    var_kw: true,
};
pub(super) const DATACLASS_TRANSFORM_DECORATOR: Sig =
    sig("dataclass_transform.<locals>.decorator", &["cls_or_fn"], 0);
pub(super) const NAMEDTUPLE: Sig = Sig {
    qualname: "NamedTuple",
    params: &["typename", "fields"],
    posonly: 2,
    defaults: 1,
    var_pos: false,
    kwonly: &[],
    var_kw: true,
};
pub(super) const TYPEDDICT: Sig = Sig {
    qualname: "TypedDict",
    params: &["typename", "fields"],
    posonly: 2,
    defaults: 1,
    var_pos: false,
    kwonly: &["total"],
    var_kw: true,
};
pub(super) const TYPEDDICT_META_NEW: Sig = sig(
    "_TypedDictMeta.__new__",
    &["cls", "name", "bases", "ns", "total"],
    1,
);
pub(super) const NEW_TYPE_INIT: Sig = sig("NewType.__init__", &["self", "name", "tp"], 0);
pub(super) const NEW_TYPE_MRO_ENTRIES: Sig = sig("NewType.__mro_entries__", &["self", "bases"], 0);
pub(super) const FORWARD_REF_INIT: Sig = Sig {
    qualname: "ForwardRef.__init__",
    params: &["self", "arg", "is_argument", "module"],
    posonly: 0,
    defaults: 2,
    var_pos: false,
    kwonly: &["is_class"],
    var_kw: false,
};
pub(super) const FORWARD_REF_EVALUATE: Sig = sig(
    "ForwardRef._evaluate",
    &["self", "globalns", "localns", "recursive_guard"],
    0,
);
pub(super) const SPECIAL_FORM_INIT: Sig = sig("_SpecialForm.__init__", &["self", "getitem"], 0);
pub(super) const ANNOTATED_CLASS_GETITEM: Sig =
    sig("Annotated.__class_getitem__", &["cls", "params"], 0);
pub(super) const COPY_WITH: Sig = sig("_GenericAlias.copy_with", &["self", "args"], 0);
pub(super) const UNION_COPY_WITH: Sig = sig("_UnionGenericAlias.copy_with", &["self", "params"], 0);
