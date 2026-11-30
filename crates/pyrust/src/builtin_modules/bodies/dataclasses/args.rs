//! CPython `initialize_locals` argument binding for the `def`s of
//! `Lib/dataclasses.py` and for the `__init__` methods `@dataclass`
//! generates.
//!
//! These are plain Python functions in CPython, so their `TypeError`s use the
//! interpreter's wording and check order: keyword arguments first
//! (positional-only names, unknown names, duplicates), then too many
//! positional arguments, then missing positional arguments, then missing
//! keyword-only arguments.

use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The signature of one Python `def`.
pub(super) struct Sig<'a, S: AsRef<str> = &'static str> {
    /// `__qualname__` of the function (`"dataclass"`, `"C.__init__"`).
    pub(super) qualname: &'a str,
    /// Positional parameters, `self` included.
    pub(super) params: &'a [S],
    /// How many leading `params` are positional-only (before `/`).
    pub(super) posonly: usize,
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// Keyword-only parameters.
    pub(super) kwonly: &'a [S],
    /// Which keyword-only parameters have a default (empty: all of them).
    pub(super) kwonly_required: &'a [bool],
    /// `**kwargs` present.
    pub(super) var_kw: bool,
}

/// `def qualname(params..., *, kwonly...)` where every keyword-only
/// parameter has a default.
pub(super) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    posonly: usize,
    defaults: usize,
    kwonly: &'static [&'static str],
) -> Sig<'static> {
    Sig {
        qualname,
        params,
        posonly,
        defaults,
        var_pos: false,
        kwonly,
        kwonly_required: &[],
        var_kw: false,
    }
}

/// Arguments bound to a [`Sig`].
pub(super) struct Bound {
    /// The positional-or-keyword slots followed by the keyword-only slots,
    /// `None` where the default applies.
    slots: Vec<Option<Value>>,
    /// Extra keyword arguments collected by `**kwargs`, in call order.
    pub(super) var_kw: Vec<(String, Value)>,
}

impl Bound {
    /// The bound value of slot `i`, or `None` when it was not passed.
    pub(super) fn take(&mut self, i: usize) -> Option<Value> {
        self.slots[i].take()
    }

    /// The bound value of slot `i`, or Python `None` when it was not passed.
    pub(super) fn or_none(&mut self, i: usize) -> Value {
        self.take(i).unwrap_or_else(Value::none)
    }

    /// The bound value of slot `i`, or `default()` when it was not passed.
    pub(super) fn or(&mut self, i: usize, default: impl FnOnce() -> Value) -> Value {
        self.take(i).unwrap_or_else(default)
    }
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

/// Bind call arguments the way CPython's `initialize_locals` binds a Python
/// function's, with its exact `TypeError` wordings and check order.
pub(super) fn bind<S: AsRef<str>>(sig: &Sig<'_, S>, args: &[ExpandedCallArg]) -> Result<Bound> {
    let n = sig.params.len();
    let total = n + sig.kwonly.len();
    let mut slots: Vec<Option<Value>> = vec![None; total];
    let mut given = 0usize;
    for arg in args.iter().filter(|a| a.name.is_none()) {
        if given < n {
            slots[given] = Some(arg.value.clone());
        }
        given += 1;
    }
    let mut var_kw = Vec::new();
    for arg in args {
        let Some(name) = arg.name.as_deref() else {
            continue;
        };
        let position = sig
            .params
            .iter()
            .chain(sig.kwonly.iter())
            .map(AsRef::as_ref)
            .enumerate()
            .skip(sig.posonly)
            .find(|(_, param)| *param == name)
            .map(|(i, _)| i);
        match position {
            Some(i) if slots[i].is_some() => {
                return Err(type_error(format!(
                    "{}() got multiple values for argument '{name}'",
                    sig.qualname
                )));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None if sig.var_kw => var_kw.push((name.to_string(), arg.value.clone())),
            None => {
                // CPython reports every positional-only name passed by
                // keyword before blaming the first unknown keyword.
                let posonly_as_kw: Vec<&str> = args
                    .iter()
                    .filter_map(|a| a.name.as_deref())
                    .filter(|kw| {
                        sig.params[..sig.posonly]
                            .iter()
                            .any(|param| param.as_ref() == *kw)
                    })
                    .collect();
                if !posonly_as_kw.is_empty() {
                    return Err(type_error(format!(
                        "{}() got some positional-only arguments passed as keyword arguments: '{}'",
                        sig.qualname,
                        posonly_as_kw.join(", ")
                    )));
                }
                return Err(type_error(format!(
                    "{}() got an unexpected keyword argument '{name}'",
                    sig.qualname
                )));
            }
        }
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
        .map(|i| sig.params[i].as_ref())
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
    if !sig.kwonly_required.is_empty() {
        let missing: Vec<&str> = sig
            .kwonly
            .iter()
            .enumerate()
            .filter(|&(i, _)| sig.kwonly_required[i] && slots[n + i].is_none())
            .map(|(_, name)| name.as_ref())
            .collect();
        if !missing.is_empty() {
            return Err(type_error(format!(
                "{}() missing {} required keyword-only argument{}: {}",
                sig.qualname,
                missing.len(),
                plural(missing.len()),
                format_names(&missing)
            )));
        }
    }
    Ok(Bound { slots, var_kw })
}

// ---------------------------------------------------------------------------
// The module's `def` signatures
// ---------------------------------------------------------------------------

/// `def dataclass(cls=None, /, *, init=True, repr=True, eq=True, order=False,
/// unsafe_hash=False, frozen=False, match_args=True, kw_only=False,
/// slots=False, weakref_slot=False)`.
pub(super) const DATACLASS: Sig<'static> = sig(
    "dataclass",
    &["cls"],
    1,
    1,
    &[
        "init",
        "repr",
        "eq",
        "order",
        "unsafe_hash",
        "frozen",
        "match_args",
        "kw_only",
        "slots",
        "weakref_slot",
    ],
);

/// `def wrap(cls)` (the closure `dataclass(...)` returns).
pub(super) const WRAP: Sig<'static> = sig("dataclass.<locals>.wrap", &["cls"], 0, 0, &[]);

/// `def field(*, default=MISSING, default_factory=MISSING, init=True,
/// repr=True, hash=None, compare=True, metadata=None, kw_only=MISSING)`.
pub(super) const FIELD: Sig<'static> = sig(
    "field",
    &[],
    0,
    0,
    &[
        "default",
        "default_factory",
        "init",
        "repr",
        "hash",
        "compare",
        "metadata",
        "kw_only",
    ],
);

/// `Field.__init__(self, default, default_factory, init, repr, hash, compare,
/// metadata, kw_only)`.
pub(super) const FIELD_INIT: Sig<'static> = sig(
    "Field.__init__",
    &[
        "self",
        "default",
        "default_factory",
        "init",
        "repr",
        "hash",
        "compare",
        "metadata",
        "kw_only",
    ],
    0,
    0,
    &[],
);

pub(super) const FIELD_REPR: Sig<'static> = sig("Field.__repr__", &["self"], 0, 0, &[]);

pub(super) const FIELD_SET_NAME: Sig<'static> =
    sig("Field.__set_name__", &["self", "owner", "name"], 0, 0, &[]);

pub(super) const FIELD_BASE_INIT: Sig<'static> =
    sig("_FIELD_BASE.__init__", &["self", "name"], 0, 0, &[]);

pub(super) const FIELD_BASE_REPR: Sig<'static> = sig("_FIELD_BASE.__repr__", &["self"], 0, 0, &[]);

pub(super) const HAS_DEFAULT_FACTORY_REPR: Sig<'static> =
    sig("_HAS_DEFAULT_FACTORY_CLASS.__repr__", &["self"], 0, 0, &[]);

pub(super) const INITVAR_INIT: Sig<'static> = sig("InitVar.__init__", &["self", "type"], 0, 0, &[]);

pub(super) const INITVAR_REPR: Sig<'static> = sig("InitVar.__repr__", &["self"], 0, 0, &[]);

pub(super) const INITVAR_CLASS_GETITEM: Sig<'static> =
    sig("InitVar.__class_getitem__", &["cls", "type"], 0, 0, &[]);

pub(super) const PARAMS_INIT: Sig<'static> = sig(
    "_DataclassParams.__init__",
    &[
        "self",
        "init",
        "repr",
        "eq",
        "order",
        "unsafe_hash",
        "frozen",
        "match_args",
        "kw_only",
        "slots",
        "weakref_slot",
    ],
    0,
    0,
    &[],
);

pub(super) const PARAMS_REPR: Sig<'static> = sig("_DataclassParams.__repr__", &["self"], 0, 0, &[]);

/// `def fields(class_or_instance)`.
pub(super) const FIELDS: Sig<'static> = sig("fields", &["class_or_instance"], 0, 0, &[]);

/// `def is_dataclass(obj)`.
pub(super) const IS_DATACLASS: Sig<'static> = sig("is_dataclass", &["obj"], 0, 0, &[]);

/// `def _is_dataclass_instance(obj)`.
pub(super) const IS_DATACLASS_INSTANCE: Sig<'static> =
    sig("_is_dataclass_instance", &["obj"], 0, 0, &[]);

/// `def asdict(obj, *, dict_factory=dict)`.
pub(super) const ASDICT: Sig<'static> = sig("asdict", &["obj"], 0, 0, &["dict_factory"]);

/// `def astuple(obj, *, tuple_factory=tuple)`.
pub(super) const ASTUPLE: Sig<'static> = sig("astuple", &["obj"], 0, 0, &["tuple_factory"]);

/// `def _asdict_inner(obj, dict_factory)`.
pub(super) const ASDICT_INNER: Sig<'static> =
    sig("_asdict_inner", &["obj", "dict_factory"], 0, 0, &[]);

/// `def _astuple_inner(obj, tuple_factory)`.
pub(super) const ASTUPLE_INNER: Sig<'static> =
    sig("_astuple_inner", &["obj", "tuple_factory"], 0, 0, &[]);

/// `def replace(obj, /, **changes)`.
pub(super) const REPLACE: Sig<'static> = Sig {
    qualname: "replace",
    params: &["obj"],
    posonly: 1,
    defaults: 0,
    var_pos: false,
    kwonly: &[],
    kwonly_required: &[],
    var_kw: true,
};

/// `def make_dataclass(cls_name, fields, *, bases=(), namespace=None,
/// init=True, repr=True, eq=True, order=False, unsafe_hash=False,
/// frozen=False, match_args=True, kw_only=False, slots=False,
/// weakref_slot=False, module=None)`.
pub(super) const MAKE_DATACLASS: Sig<'static> = sig(
    "make_dataclass",
    &["cls_name", "fields"],
    0,
    0,
    &[
        "bases",
        "namespace",
        "init",
        "repr",
        "eq",
        "order",
        "unsafe_hash",
        "frozen",
        "match_args",
        "kw_only",
        "slots",
        "weakref_slot",
        "module",
    ],
);

/// `def _process_class(cls, init, repr, eq, order, unsafe_hash, frozen,
/// match_args, kw_only, slots, weakref_slot)`.
pub(super) const PROCESS_CLASS: Sig<'static> = sig(
    "_process_class",
    &[
        "cls",
        "init",
        "repr",
        "eq",
        "order",
        "unsafe_hash",
        "frozen",
        "match_args",
        "kw_only",
        "slots",
        "weakref_slot",
    ],
    0,
    0,
    &[],
);

/// `def _get_field(cls, a_name, a_type, default_kw_only)`.
pub(super) const GET_FIELD: Sig<'static> = sig(
    "_get_field",
    &["cls", "a_name", "a_type", "default_kw_only"],
    0,
    0,
    &[],
);

/// `def _is_classvar(a_type, typing)`.
pub(super) const IS_CLASSVAR: Sig<'static> = sig("_is_classvar", &["a_type", "typing"], 0, 0, &[]);

/// `def _is_initvar(a_type, dataclasses)`.
pub(super) const IS_INITVAR: Sig<'static> =
    sig("_is_initvar", &["a_type", "dataclasses"], 0, 0, &[]);

/// `def _is_kw_only(a_type, dataclasses)`.
pub(super) const IS_KW_ONLY: Sig<'static> =
    sig("_is_kw_only", &["a_type", "dataclasses"], 0, 0, &[]);

/// `def _set_qualname(cls, value)`.
pub(super) const SET_QUALNAME: Sig<'static> = sig("_set_qualname", &["cls", "value"], 0, 0, &[]);

/// `def _set_new_attribute(cls, name, value)`.
pub(super) const SET_NEW_ATTRIBUTE: Sig<'static> =
    sig("_set_new_attribute", &["cls", "name", "value"], 0, 0, &[]);

/// `def _add_slots(cls, is_frozen, weakref_slot)`.
pub(super) const ADD_SLOTS: Sig<'static> = sig(
    "_add_slots",
    &["cls", "is_frozen", "weakref_slot"],
    0,
    0,
    &[],
);

/// `def _dataclass_getstate(self)`.
pub(super) const GETSTATE: Sig<'static> = sig("_dataclass_getstate", &["self"], 0, 0, &[]);

/// `def _dataclass_setstate(self, state)`.
pub(super) const SETSTATE: Sig<'static> = sig("_dataclass_setstate", &["self", "state"], 0, 0, &[]);

pub(super) const DECORATOR_REPR: Sig<'static> = sig("wrap.__repr__", &["self"], 0, 0, &[]);

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(value: Value) -> ExpandedCallArg {
        ExpandedCallArg { name: None, value }
    }

    fn kw(name: &str, value: Value) -> ExpandedCallArg {
        ExpandedCallArg {
            name: Some(name.to_string()),
            value,
        }
    }

    fn message(result: Result<Bound>) -> String {
        match result {
            Ok(_) => "ok".to_string(),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn keyword_only_required_arguments_are_reported_after_positional_ones() {
        let names = ["self".to_string(), "x".to_string()];
        let kwonly = ["k".to_string(), "j".to_string()];
        let init = Sig {
            qualname: "C.__init__",
            params: &names,
            posonly: 0,
            defaults: 0,
            var_pos: false,
            kwonly: &kwonly,
            kwonly_required: &[true, false],
            var_kw: false,
        };
        assert!(
            message(bind(&init, &[pos(Value::none())]))
                .contains("C.__init__() missing 1 required positional argument: 'x'")
        );
        assert!(
            message(bind(&init, &[pos(Value::none()), pos(Value::int(1))]))
                .contains("C.__init__() missing 1 required keyword-only argument: 'k'")
        );
        assert_eq!(
            message(bind(
                &init,
                &[
                    pos(Value::none()),
                    pos(Value::int(1)),
                    kw("k", Value::int(2))
                ]
            )),
            "ok"
        );
        assert!(
            message(bind(
                &init,
                &[
                    pos(Value::none()),
                    pos(Value::int(1)),
                    pos(Value::int(2)),
                    kw("k", Value::int(2))
                ]
            ))
            .contains(
                "C.__init__() takes 2 positional arguments but 3 positional arguments (and 1 keyword-only argument) were given"
            )
        );
    }

    #[test]
    fn positional_only_names_are_collected_by_var_kw() {
        let mut bound = bind(&REPLACE, &[pos(Value::none()), kw("obj", Value::int(1))])
            .unwrap_or_else(|_| panic!("binds"));
        assert!(bound.take(0).is_some());
        assert_eq!(bound.var_kw.len(), 1);
        assert!(
            message(bind(&REPLACE, &[kw("obj", Value::int(1))]))
                .contains("replace() missing 1 required positional argument: 'obj'")
        );
        assert!(
            message(bind(&DATACLASS, &[pos(Value::none()), pos(Value::none())]))
                .contains("dataclass() takes from 0 to 1 positional arguments but 2 were given")
        );
        assert!(
            message(bind(&FIELD, &[pos(Value::none())]))
                .contains("field() takes 0 positional arguments but 1 was given")
        );
    }
}
