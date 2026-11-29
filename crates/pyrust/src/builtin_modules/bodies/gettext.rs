// `gettext` module — 100% native Rust port of CPython 3.12.3's
// `Lib/gettext.py` (issues #3226, #3538).
//
// The public surface is the source's: `NullTranslations`, `GNUTranslations`
// (the little- / big-endian GNU `.mo` reader), `Catalog`, `bindtextdomain`,
// `find`, `translation`, `install`, `textdomain` and the
// `[d][n][p]gettext` functions, plus the private helpers (`c2py`,
// `_tokenize`, `_parse`, `_error`, `_as_int`, `_expand_lang`, `_binary_ops`,
// `_c2py_ops`) and module state (`_default_localedir`, `_translations`,
// `_localedirs`, `_current_domain`), in the source's namespace order.  No
// Python source is injected.  `re` / `_token_pattern` are not bound: the
// tokenizer is native, and importing the pure-Python `re` would only slow
// the import down.
//
// The work is split under `bodies/gettext/`:
// - `plural`: `c2py` — the source's C-to-Python translation, a parser for
//   the generated Python expression (with the compiler's `SyntaxError`s) and
//   a native evaluator behind the hidden `function` class;
// - `translations`: `NullTranslations` / `GNUTranslations`, whose state is
//   their instance attributes, exactly as in the source;
// - `domain`: `_expand_lang`, `find`, `translation`, `install` and the global
//   domain API over the live module globals;
// - `support` (interpreter plumbing, per-interpreter state), `docs`.
//
// Reference: <https://docs.python.org/3.12/library/gettext.html>

#[path = "gettext/docs.rs"]
mod docs;
#[path = "gettext/domain.rs"]
mod domain;
#[path = "gettext/plural.rs"]
mod plural;
#[path = "gettext/support.rs"]
mod support;
#[path = "gettext/translations.rs"]
mod translations;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::json::args::Sig;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyDict, PyKey, PyModule, Value, ValueKind};

use self::support::{bind_args, call, frame, install_state, new_exception, sig, type_error};

/// `gettext.__all__`.
const ALL: [&str; 16] = [
    "NullTranslations",
    "GNUTranslations",
    "Catalog",
    "bindtextdomain",
    "find",
    "translation",
    "install",
    "textdomain",
    "dgettext",
    "dngettext",
    "gettext",
    "ngettext",
    "pgettext",
    "dpgettext",
    "npgettext",
    "dnpgettext",
];

/// The module namespace after the dunders, in CPython's order.
const NAMESPACE_ORDER: &[&str] = &[
    "__doc__",
    "operator",
    "os",
    "sys",
    "__all__",
    "_default_localedir",
    "_tokenize",
    "_error",
    "_binary_ops",
    "_c2py_ops",
    "_parse",
    "_as_int",
    "c2py",
    "_expand_lang",
    "NullTranslations",
    "GNUTranslations",
    "find",
    "_translations",
    "translation",
    "install",
    "_localedirs",
    "_current_domain",
    "textdomain",
    "bindtextdomain",
    "dgettext",
    "dngettext",
    "dpgettext",
    "dnpgettext",
    "gettext",
    "ngettext",
    "pgettext",
    "npgettext",
    "Catalog",
];

/// The class namespaces in CPython's order.
const CLASS_ORDERS: &[(&str, &[&str])] = &[
    (
        "NullTranslations",
        &[
            "__init__",
            "_parse",
            "add_fallback",
            "gettext",
            "ngettext",
            "pgettext",
            "npgettext",
            "info",
            "charset",
            "install",
            "__doc__",
        ],
    ),
    (
        "GNUTranslations",
        &[
            "LE_MAGIC",
            "BE_MAGIC",
            "CONTEXT",
            "VERSIONS",
            "_get_versions",
            "_parse",
            "gettext",
            "ngettext",
            "pgettext",
            "npgettext",
            "__doc__",
        ],
    ),
];

/// `_binary_ops`.
const BINARY_OPS: [(&str, i64); 13] = [
    ("||", 1),
    ("&&", 2),
    ("==", 3),
    ("!=", 3),
    ("<", 4),
    (">", 4),
    ("<=", 4),
    (">=", 4),
    ("+", 5),
    ("-", 5),
    ("*", 6),
    ("/", 6),
    ("%", 6),
];

/// `_c2py_ops`.
const C2PY_OPS: [(&str, &str); 3] = [("||", "or"), ("&&", "and"), ("/", "//")];

const TOKENIZE: Sig = sig("_tokenize", &["plural"], 0);
const ERROR: Sig = sig("_error", &["value"], 0);
const PARSE: Sig = sig("_parse", &["tokens", "priority"], 1);
const AS_INT: Sig = sig("_as_int", &["n"], 0);
const C2PY: Sig = sig("c2py", &["plural"], 0);

/// The docstring of a native `gettext` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// `_tokenize(plural)`.
fn tokenize_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let plural = bind_args(&TOKENIZE, args)?.take_or_none(0);
    plural::tokenize_generator(interp, &plural)
}

/// `_error(value)`.
fn error_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let value = bind_args(&ERROR, args)?.take_or_none(0);
    let _frame = frame(interp)?;
    let msg = plural::token_error_message(interp, &value)?;
    new_exception(interp, "ValueError", &[Value::string(msg)])
}

/// `_parse(tokens, priority=-1)`.
fn parse_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    use num_traits::Signed;
    let mut b = bind_args(&PARSE, args)?;
    let tokens = b.take_or_none(0);
    let priority = match b.take(1) {
        None => -1,
        Some(priority) => match priority.kind() {
            ValueKind::Int(p) => p,
            ValueKind::Bool(p) => i64::from(p),
            ValueKind::BigInt(p) if p.is_negative() => i64::MIN,
            ValueKind::BigInt(_) => i64::MAX,
            _ => {
                return Err(type_error(format!(
                    "'<' not supported between instances of 'int' and '{}'",
                    crate::interpreter::value_type_name_str(&priority)
                )));
            }
        },
    };
    plural::parse_tokens(interp, tokens, priority)
}

/// `_as_int(n)`.
fn as_int_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let n = bind_args(&AS_INT, args)?.take_or_none(0);
    plural::as_int(interp, &n)
}

/// `c2py(plural)`.
fn c2py_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let plural = bind_args(&C2PY, args)?.take_or_none(0);
    plural::c2py(interp, &plural)
}

fn class_of(value: Option<Value>) -> Option<Rc<RefCell<PyClass>>> {
    match value?.kind() {
        ValueKind::PyClass(class) => Some(Rc::clone(class)),
        _ => None,
    }
}

/// Move `order`'s names, in that order, behind every other entry.
fn reorder<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[&str],
) {
    for name in order {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.insert((*name).to_string(), value);
        }
    }
}

fn str_dict<V>(items: &[(&str, V)], value: impl Fn(&V) -> Value) -> Result<Value> {
    let dict = Value::dict(PyDict::default());
    for (key, item) in items {
        dict.dict_insert(PyKey::str_from(key), value(item))?;
    }
    Ok(dict)
}

/// Bind what `Lib/gettext.py` gets from its imports and module-level
/// assignments (`operator`, `os`, `sys`, `_default_localedir`, the operator
/// tables, the domain state, `Catalog`), hide the `function` class, put the
/// namespaces in CPython's order and record the module state.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // import operator, os, re, sys
    let operator = interp.load_module("operator")?;
    let os = interp.load_module("os")?;
    let sys = interp.load_module("sys")?;
    // _default_localedir = os.path.join(sys.base_prefix, 'share', 'locale')
    let path = interp.get_attr(&os, "path")?;
    let join = interp.get_attr(&path, "join")?;
    let base_prefix = interp.get_attr(&sys, "base_prefix")?;
    let default_localedir = call(
        interp,
        join,
        &[base_prefix, Value::string("share"), Value::string("locale")],
    )?;
    let binary_ops = str_dict(&BINARY_OPS, |prio| Value::int(*prio))?;
    let c2py_ops = str_dict(&C2PY_OPS, |op| Value::string(op))?;

    let function_class = class_of(module.borrow_mut().attrs.shift_remove("function"))
        .ok_or_else(|| PyError::runtime("gettext: missing function class".into()))?;
    {
        // `c2py` returns plain functions in CPython.
        let mut class = function_class.borrow_mut();
        class
            .attrs
            .insert("__module__".to_string(), Value::string("builtins"));
        class.bump_mutation_version();
    }
    for (name, order) in CLASS_ORDERS {
        let class = class_of(module.borrow().get_attr_value(name))
            .ok_or_else(|| PyError::runtime(format!("gettext: missing class {name}")))?;
        let mut class = class.borrow_mut();
        class.attrs.insert("__doc__".to_string(), Value::none());
        reorder(&mut class.attrs, order);
        class.bump_mutation_version();
    }

    let translation = module
        .borrow()
        .get_attr_value("translation")
        .ok_or_else(|| PyError::runtime("gettext: missing translation".into()))?;
    {
        let mut m = module.borrow_mut();
        m.insert_attr("operator".to_string(), operator);
        m.insert_attr("os".to_string(), os);
        m.insert_attr("sys".to_string(), sys);
        m.insert_attr(
            "__all__".to_string(),
            Value::list(ALL.into_iter().map(Value::string).collect()),
        );
        m.insert_attr("_default_localedir".to_string(), default_localedir);
        m.insert_attr("_binary_ops".to_string(), binary_ops);
        m.insert_attr("_c2py_ops".to_string(), c2py_ops);
        m.insert_attr("_translations".to_string(), Value::dict(PyDict::default()));
        m.insert_attr("_localedirs".to_string(), Value::dict(PyDict::default()));
        m.insert_attr("_current_domain".to_string(), Value::string("messages"));
        m.insert_attr("Catalog".to_string(), translation);
        reorder(&mut m.attrs, NAMESPACE_ORDER);
    }
    install_state(Rc::clone(module), function_class);
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
    }

    fn _tokenize(args) -> Result<Value> {
        tokenize_fn(_interp, args)
    }

    fn _error(args) -> Result<Value> {
        error_fn(_interp, args)
    }

    fn _parse(args) -> Result<Value> {
        parse_fn(_interp, args)
    }

    fn _as_int(args) -> Result<Value> {
        as_int_fn(_interp, args)
    }

    fn c2py(args) -> Result<Value> {
        c2py_fn(_interp, args)
    }

    fn _expand_lang(args) -> Result<Value> {
        domain::expand_lang(_interp, args)
    }

    class NullTranslations {
        fn __init__(args) -> Result<Value> {
            translations::init(_interp, args)
        }

        fn _parse(args) -> Result<Value> {
            translations::null_parse(_interp, args)
        }

        fn add_fallback(args) -> Result<Value> {
            translations::add_fallback(_interp, args)
        }

        fn gettext(args) -> Result<Value> {
            translations::null_gettext(_interp, args)
        }

        fn ngettext(args) -> Result<Value> {
            translations::null_ngettext(_interp, args)
        }

        fn pgettext(args) -> Result<Value> {
            translations::null_pgettext(_interp, args)
        }

        fn npgettext(args) -> Result<Value> {
            translations::null_npgettext(_interp, args)
        }

        fn info(args) -> Result<Value> {
            translations::info(_interp, args)
        }

        fn charset(args) -> Result<Value> {
            translations::charset(_interp, args)
        }

        fn install(args) -> Result<Value> {
            translations::install(_interp, args)
        }
    }

    class GNUTranslations : "NullTranslations" {
        constants {
            "LE_MAGIC" => Value::int(0x9504_12de),
            "BE_MAGIC" => Value::int(0xde12_0495),
            "CONTEXT" => Value::string("%s\x04%s"),
            "VERSIONS" => Value::tuple(vec![Value::int(0), Value::int(1)]),
        }

        fn _get_versions(args) -> Result<Value> {
            translations::get_versions(_interp, args)
        }

        fn _parse(args) -> Result<Value> {
            translations::gnu_parse(_interp, args)
        }

        fn gettext(args) -> Result<Value> {
            translations::gnu_gettext(_interp, args)
        }

        fn ngettext(args) -> Result<Value> {
            translations::gnu_ngettext(_interp, args)
        }

        fn pgettext(args) -> Result<Value> {
            translations::gnu_pgettext(_interp, args)
        }

        fn npgettext(args) -> Result<Value> {
            translations::gnu_npgettext(_interp, args)
        }
    }

    fn find(args) -> Result<Value> {
        domain::find(_interp, args)
    }

    fn translation(args) -> Result<Value> {
        domain::translation(_interp, args)
    }

    fn install(args) -> Result<Value> {
        domain::install(_interp, args)
    }

    fn textdomain(args) -> Result<Value> {
        domain::textdomain(_interp, args)
    }

    fn bindtextdomain(args) -> Result<Value> {
        domain::bindtextdomain(_interp, args)
    }

    fn dgettext(args) -> Result<Value> {
        domain::dgettext(_interp, args)
    }

    fn dngettext(args) -> Result<Value> {
        domain::dngettext(_interp, args)
    }

    fn dpgettext(args) -> Result<Value> {
        domain::dpgettext(_interp, args)
    }

    fn dnpgettext(args) -> Result<Value> {
        domain::dnpgettext(_interp, args)
    }

    fn gettext(args) -> Result<Value> {
        domain::gettext(_interp, args)
    }

    fn ngettext(args) -> Result<Value> {
        domain::ngettext(_interp, args)
    }

    fn pgettext(args) -> Result<Value> {
        domain::pgettext(_interp, args)
    }

    fn npgettext(args) -> Result<Value> {
        domain::npgettext(_interp, args)
    }

    // The functions `c2py` returns (hidden).
    class function {
        fn __call__(args) -> Result<Value> {
            plural::function_call(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            plural::function_repr(_interp, args)
        }

        // `copy` treats functions as atomic.
        fn __copy__(args) -> Result<Value> {
            plural::function_self(args)
        }

        fn __deepcopy__(args) -> Result<Value> {
            plural::function_self(args)
        }
    }
}
