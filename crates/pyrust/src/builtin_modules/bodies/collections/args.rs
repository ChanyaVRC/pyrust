//! CPython `initialize_locals` argument binding for the pure-Python `def`s of
//! `Lib/collections/__init__.py` (`namedtuple`'s generated methods, `ChainMap`,
//! `UserDict`, `UserList`, `UserString`).
//!
//! These are plain Python functions in CPython, so their `TypeError`s use the
//! interpreter's wording and check order: keyword arguments first (duplicates,
//! positional-only names, unknown names), then too many positional arguments,
//! then missing positional arguments.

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
    /// `co_qualname` (`"UserList.append"`).
    pub(super) qualname: &'a str,
    /// Positional parameters, `self` included.
    pub(super) params: &'a [S],
    /// How many leading `params` are positional-only (before `/`).
    pub(super) posonly: usize,
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// Keyword-only parameters; every one here has a default.
    pub(super) kwonly: &'a [&'a str],
    /// `**kwargs` present.
    pub(super) var_kw: bool,
}

impl<'a> Sig<'a> {
    /// `def qualname(*params)` with no defaults.
    pub(super) const fn plain(qualname: &'a str, params: &'a [&'static str]) -> Self {
        Sig {
            qualname,
            params,
            posonly: 0,
            defaults: 0,
            var_pos: false,
            kwonly: &[],
            var_kw: false,
        }
    }

    /// `def qualname(*params)` whose last `defaults` parameters are optional.
    pub(super) const fn with_defaults(
        qualname: &'a str,
        params: &'a [&'static str],
        defaults: usize,
    ) -> Self {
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

    /// `def qualname(*params, *args)`.
    pub(super) const fn var_args(qualname: &'a str, params: &'a [&'static str]) -> Self {
        Sig {
            qualname,
            params,
            posonly: 0,
            defaults: 0,
            var_pos: true,
            kwonly: &[],
            var_kw: false,
        }
    }
}

/// Arguments bound to a [`Sig`].
pub(super) struct Bound {
    /// The positional-or-keyword slots followed by the keyword-only slots,
    /// `None` where the default applies.
    slots: Vec<Option<Value>>,
    /// Extra positional arguments collected by `*args`.
    pub(super) var_pos: Vec<Value>,
    /// Extra keyword arguments collected by `**kwargs`, in call order.
    pub(super) var_kw: Vec<(String, Value)>,
}

impl Bound {
    /// The bound value of slot `i`, or `None` when it was not passed.
    pub(super) fn take(&mut self, i: usize) -> Option<Value> {
        self.slots[i].take()
    }

    /// The bound value of a required slot `i`.
    pub(super) fn req(&mut self, i: usize) -> Value {
        self.slots[i].take().unwrap_or_else(Value::none)
    }

    /// The bound value of slot `i`, or Python `None` when it was not passed.
    pub(super) fn or_none(&mut self, i: usize) -> Value {
        self.take(i).unwrap_or_else(Value::none)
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
    for arg in args {
        let Some(name) = arg.name.as_deref() else {
            continue;
        };
        let position = sig
            .params
            .iter()
            .map(AsRef::as_ref)
            .chain(sig.kwonly.iter().copied())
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
    Ok(Bound {
        slots,
        var_pos,
        var_kw,
    })
}

/// Raw call arguments from positional values and `(name, value)` pairs.
pub(super) fn expand(positional: &[Value], keywords: &[(String, Value)]) -> Vec<ExpandedCallArg> {
    let mut expanded: Vec<ExpandedCallArg> = positional
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    expanded.extend(keywords.iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name.clone()),
        value: value.clone(),
    }));
    expanded
}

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
    fn positional_only_names_go_to_var_kw_or_are_rejected() {
        let user_dict_init = Sig {
            qualname: "UserDict.__init__",
            params: &["self", "dict"],
            posonly: 2,
            defaults: 1,
            var_pos: false,
            kwonly: &[],
            var_kw: true,
        };
        let mut bound = bind(
            &user_dict_init,
            &[pos(Value::none()), kw("dict", Value::int(1))],
        )
        .unwrap_or_else(|_| panic!("binds"));
        assert!(bound.take(1).is_none());
        assert_eq!(bound.var_kw.len(), 1);
        assert_eq!(bound.var_kw[0].0, "dict");

        let replace = Sig {
            qualname: "P._replace",
            params: &["self"],
            posonly: 1,
            defaults: 0,
            var_pos: false,
            kwonly: &[],
            var_kw: false,
        };
        assert!(
            message(bind(&replace, &[kw("self", Value::none())])).contains(
                "P._replace() got some positional-only arguments passed as keyword arguments: 'self'"
            )
        );
    }

    #[test]
    fn arity_messages_match_initialize_locals() {
        let new = Sig::with_defaults("P.__new__", &["_cls", "x", "y"], 1);
        let args = [
            pos(Value::none()),
            pos(Value::int(1)),
            pos(Value::int(2)),
            pos(Value::int(3)),
        ];
        assert!(
            message(bind(&new, &args))
                .contains("P.__new__() takes from 2 to 3 positional arguments but 4 were given")
        );
        assert!(
            message(bind(&new, &[pos(Value::none())]))
                .contains("P.__new__() missing 1 required positional argument: 'x'")
        );
        assert!(
            message(bind(
                &new,
                &[
                    pos(Value::none()),
                    pos(Value::int(1)),
                    kw("x", Value::int(2))
                ]
            ))
            .contains("P.__new__() got multiple values for argument 'x'")
        );
        let three = Sig::plain("T.__new__", &["_cls", "a", "b", "c"]);
        assert!(
            message(bind(&three, &[pos(Value::none())]))
                .contains("missing 3 required positional arguments: 'a', 'b', and 'c'")
        );
    }
}
