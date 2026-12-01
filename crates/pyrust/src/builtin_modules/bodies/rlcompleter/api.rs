//! The `Completer` class and `get_class_members` of `Lib/rlcompleter.py`.
//!
//! As in the source, the module globals (`builtins`, `inspect`, `keyword`,
//! `re`, `__main__`, `readline`, `_readline_available`, `get_class_members`)
//! are read at call time, and every step goes back through `self`
//! (`self.attr_matches`, `self.global_matches`, `self._callable_postfix`,
//! `self.namespace`, `self.matches`), so subclasses and patched globals behave
//! exactly as in CPython.

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    Sig, add, add_assign, attr, bind, call, call_builtin, contains, equals, global, hasattr,
    items_of, length, method, prefix, s, set_attr, sig, str_text, truthy, try_except,
};

const INIT: Sig = sig("Completer.__init__", &["self", "namespace"], 1);
const COMPLETE: Sig = sig("Completer.complete", &["self", "text", "state"], 0);
const CALLABLE_POSTFIX: Sig = sig("Completer._callable_postfix", &["self", "val", "word"], 0);
const GLOBAL_MATCHES: Sig = sig("Completer.global_matches", &["self", "text"], 0);
const ATTR_MATCHES: Sig = sig("Completer.attr_matches", &["self", "text"], 0);
const GET_CLASS_MEMBERS: Sig = sig("get_class_members", &["klass"], 0);

/// The pattern `attr_matches` matches `text` against.
const ATTR_PATTERN: &str = r"(\w+(\.\w+)*)\.(\w*)";

// ---------------------------------------------------------------------------
// Completer
// ---------------------------------------------------------------------------

/// `Completer.__init__(self, namespace=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&INIT, args)?;
    let this = b.req(0);
    let namespace = b.or_none(1);

    // if namespace and not isinstance(namespace, dict):
    if truthy(interp, &namespace)? {
        let dict = interp.load_module("builtins")?;
        let dict = interp.get_attr(&dict, "dict")?;
        let is_dict = call_builtin(interp, "isinstance", &[namespace.clone(), dict])?;
        if !truthy(interp, &is_dict)? {
            return Err(crate::error::PyError::named(
                "TypeError",
                "namespace must be a dictionary",
            ));
        }
    }

    // Don't bind to namespace quite yet, but flag whether the user wants a
    // specific namespace or to use __main__.__dict__.
    if namespace.is_none() {
        set_attr(interp, &this, "use_main_ns", Value::int(1))?;
    } else {
        set_attr(interp, &this, "use_main_ns", Value::int(0))?;
        set_attr(interp, &this, "namespace", namespace)?;
    }
    Ok(Value::none())
}

/// `Completer.complete(self, text, state)`.
pub(super) fn complete(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&COMPLETE, args)?;
    let this = b.req(0);
    let text = b.req(1);
    let state = b.req(2);

    let use_main_ns = attr(interp, &this, "use_main_ns")?;
    if truthy(interp, &use_main_ns)? {
        let main = global("__main__")?;
        let namespace = attr(interp, &main, "__dict__")?;
        set_attr(interp, &this, "namespace", namespace)?;
    }

    let stripped = method(interp, &text, "strip", &[])?;
    if !truthy(interp, &stripped)? {
        if !equals(interp, &state, &Value::int(0))? {
            return Ok(Value::none());
        }
        let available = global("_readline_available")?;
        if truthy(interp, &available)? {
            let readline = global("readline")?;
            method(interp, &readline, "insert_text", &[s("\t")])?;
            method(interp, &readline, "redisplay", &[])?;
            return Ok(s(""));
        }
        return Ok(s("\t"));
    }

    if equals(interp, &state, &Value::int(0))? {
        let matches = if contains(interp, &s("."), &text)? {
            method(interp, &this, "attr_matches", std::slice::from_ref(&text))?
        } else {
            method(interp, &this, "global_matches", std::slice::from_ref(&text))?
        };
        set_attr(interp, &this, "matches", matches)?;
    }
    let matches = attr(interp, &this, "matches")?;
    // try: return self.matches[state] except IndexError: return None
    match try_except(interp, "IndexError", |interp| {
        super::support::getitem(interp, &matches, &state)
    })? {
        Ok(value) => Ok(value),
        Err(_) => Ok(Value::none()),
    }
}

/// `Completer._callable_postfix(self, val, word)`.
pub(super) fn callable_postfix(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&CALLABLE_POSTFIX, args)?;
    let _this = b.req(0);
    let val = b.req(1);
    let mut word = b.req(2);

    let callable = call_builtin(interp, "callable", std::slice::from_ref(&val))?;
    if truthy(interp, &callable)? {
        word = add_assign(interp, &word, &s("("))?;
        // try: if not inspect.signature(val).parameters: word += ")"
        // except ValueError: pass
        let no_parameters = try_except(interp, "ValueError", |interp| {
            let inspect = global("inspect")?;
            let signature = method(interp, &inspect, "signature", std::slice::from_ref(&val))?;
            let parameters = attr(interp, &signature, "parameters")?;
            Ok(!truthy(interp, &parameters)?)
        })?;
        if let Ok(true) = no_parameters {
            word = add_assign(interp, &word, &s(")"))?;
        }
    }
    Ok(word)
}

/// `Completer.global_matches(self, text)`.
pub(super) fn global_matches(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GLOBAL_MATCHES, args)?;
    let this = b.req(0);
    let text = b.req(1);

    let mut matches: Vec<Value> = Vec::new();
    let seen = call_builtin(interp, "set", &[Value::list(vec![s("__builtins__")])])?;
    let n = length(interp, &text)?;

    // for word in keyword.kwlist + keyword.softkwlist:
    let keyword = global("keyword")?;
    let kwlist = attr(interp, &keyword, "kwlist")?;
    let softkwlist = attr(interp, &keyword, "softkwlist")?;
    let keywords = add(interp, &kwlist, &softkwlist)?;
    for word in items_of(interp, &keywords)? {
        let head = prefix(interp, &word, n)?;
        if !equals(interp, &head, &text)? {
            continue;
        }
        method(interp, &seen, "add", std::slice::from_ref(&word))?;
        let name = str_text(&word);
        let word = match name.as_deref() {
            Some("finally" | "try") => add(interp, &word, &s(":"))?,
            Some("False" | "None" | "True" | "break" | "continue" | "pass" | "else" | "_") => word,
            _ => add(interp, &word, &s(" "))?,
        };
        matches.push(word);
    }

    // for nspace in [self.namespace, builtins.__dict__]:
    let namespace = attr(interp, &this, "namespace")?;
    let builtins = global("builtins")?;
    let builtins_dict = attr(interp, &builtins, "__dict__")?;
    for nspace in [namespace, builtins_dict] {
        let items = method(interp, &nspace, "items", &[])?;
        for item in items_of(interp, &items)? {
            let pair = items_of(interp, &item)?;
            let [word, val] = <[Value; 2]>::try_from(pair).map_err(|pair| {
                crate::error::PyError::named(
                    "ValueError",
                    format!(
                        "not enough values to unpack (expected 2, got {})",
                        pair.len()
                    ),
                )
            })?;
            let head = prefix(interp, &word, n)?;
            if !equals(interp, &head, &text)? || contains(interp, &word, &seen)? {
                continue;
            }
            method(interp, &seen, "add", std::slice::from_ref(&word))?;
            let postfixed = method(interp, &this, "_callable_postfix", &[val, word])?;
            matches.push(postfixed);
        }
    }
    Ok(Value::list(matches))
}

/// `Completer.attr_matches(self, text)`.
pub(super) fn attr_matches(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ATTR_MATCHES, args)?;
    let this = b.req(0);
    let text = b.req(1);

    let re = global("re")?;
    let m = method(interp, &re, "match", &[s(ATTR_PATTERN), text])?;
    if !truthy(interp, &m)? {
        return Ok(Value::list(Vec::new()));
    }
    let groups = method(interp, &m, "group", &[Value::int(1), Value::int(3)])?;
    let groups = items_of(interp, &groups)?;
    let (expr, attr_text) = match groups.as_slice() {
        [expr, attr_text] => (expr.clone(), attr_text.clone()),
        _ => return Ok(Value::list(Vec::new())),
    };

    // try: thisobject = eval(expr, self.namespace) except Exception: return []
    let thisobject = match try_except(interp, "Exception", |interp| {
        let namespace = attr(interp, &this, "namespace")?;
        call_builtin(interp, "eval", &[expr.clone(), namespace])
    })? {
        Ok(object) => object,
        Err(_) => return Ok(Value::list(Vec::new())),
    };

    // get the content of the object, except __builtins__
    let listing = call_builtin(interp, "dir", std::slice::from_ref(&thisobject))?;
    let words = call_builtin(interp, "set", &[listing])?;
    method(interp, &words, "discard", &[s("__builtins__")])?;

    if hasattr(interp, &thisobject, "__class__")? {
        method(interp, &words, "add", &[s("__class__")])?;
        let class = attr(interp, &thisobject, "__class__")?;
        let get_class_members = global("get_class_members")?;
        let members = call(interp, get_class_members, &[class])?;
        method(interp, &words, "update", &[members])?;
    }

    let mut matches: Vec<Value> = Vec::new();
    let n = length(interp, &attr_text)?;
    let mut noprefix: Option<&'static str> = if equals(interp, &attr_text, &s(""))? {
        Some("_")
    } else if equals(interp, &attr_text, &s("_"))? {
        Some("__")
    } else {
        None
    };
    let thistype = call_builtin(interp, "type", std::slice::from_ref(&thisobject))?;
    let property = interp.load_module("builtins")?;
    let property = interp.get_attr(&property, "property")?;
    loop {
        for word in items_of(interp, &words)? {
            let head = prefix(interp, &word, n)?;
            if !equals(interp, &head, &attr_text)? {
                continue;
            }
            if let Some(noprefix) = noprefix {
                let longer = prefix(interp, &word, n + 1)?;
                if equals(interp, &longer, &s(noprefix))? {
                    continue;
                }
            }
            // match = "%s.%s" % (expr, word)
            let matched = interp.eval_binary(
                s("%s.%s"),
                crate::ast::BinaryOp::Mod,
                Value::tuple(vec![expr.clone(), word.clone()]),
            )?;
            // bpo-44752: a property must not be evaluated by completion.
            let static_attr = call_builtin(
                interp,
                "getattr",
                &[thistype.clone(), word.clone(), Value::none()],
            )?;
            let is_property = call_builtin(interp, "isinstance", &[static_attr, property.clone()])?;
            if truthy(interp, &is_property)? {
                matches.push(matched);
                continue;
            }
            let value = call_builtin(
                interp,
                "getattr",
                &[thisobject.clone(), word.clone(), Value::none()],
            )?;
            if value.is_none() {
                matches.push(matched);
            } else {
                matches.push(method(
                    interp,
                    &this,
                    "_callable_postfix",
                    &[value, matched],
                )?);
            }
        }
        if !matches.is_empty() || noprefix.is_none() {
            break;
        }
        noprefix = if noprefix == Some("_") {
            Some("__")
        } else {
            None
        };
    }
    let matches = Value::list(matches);
    method(interp, &matches, "sort", &[])?;
    Ok(matches)
}

// ---------------------------------------------------------------------------
// get_class_members
// ---------------------------------------------------------------------------

/// `get_class_members(klass)`.
pub(super) fn get_class_members(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let klass = bind(&GET_CLASS_MEMBERS, args)?.req(0);
    let mut ret = call_builtin(interp, "dir", std::slice::from_ref(&klass))?;
    if hasattr(interp, &klass, "__bases__")? {
        let bases = attr(interp, &klass, "__bases__")?;
        for base in items_of(interp, &bases)? {
            let get_class_members = global("get_class_members")?;
            let members = call(interp, get_class_members, &[base])?;
            ret = add(interp, &ret, &members)?;
        }
    }
    Ok(ret)
}
