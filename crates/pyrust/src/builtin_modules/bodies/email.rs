// `email` package module — 100% native Rust port of CPython 3.12.3's
// `Lib/email/__init__.py` (issues #3211, #3622); no Python source is injected.
//
// Exposes `__doc__`, `__package__`, `__path__`, `__all__`, and the four
// convenience helpers (`message_from_string`, `message_from_bytes`,
// `message_from_file`, `message_from_binary_file`).  Submodules (`utils`,
// `header`, `policy`, `message`, `parser`, `mime`, etc.) are loaded lazily on
// explicit import or on demand inside the helpers, matching CPython 3.12.3.
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/__init__.py>

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::{call_kw, method};
use crate::builtin_modules::threading::args::{Sig, bind, sig_star_kw};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

/// Module docstring (CPython 3.12.3 `Lib/email/__init__.py`).
const MODULE_DOC: &str = "A package for parsing, handling, and generating email messages.";

/// `__all__` in CPython 3.12.3's exact order and membership.
const ALL: [&str; 17] = [
    "base64mime",
    "charset",
    "encoders",
    "errors",
    "feedparser",
    "generator",
    "header",
    "iterators",
    "message",
    "message_from_file",
    "message_from_binary_file",
    "message_from_string",
    "message_from_bytes",
    "mime",
    "parser",
    "quoprimime",
    "utils",
];

const DOC_MESSAGE_FROM_STRING: &str = "Parse a string into a Message object model.\n\n    Optional _class and strict are passed to the Parser constructor.\n    ";
const DOC_MESSAGE_FROM_BYTES: &str = "Parse a bytes string into a Message object model.\n\n    Optional _class and strict are passed to the Parser constructor.\n    ";
const DOC_MESSAGE_FROM_FILE: &str = "Read a file and parse its contents into a Message object model.\n\n    Optional _class and strict are passed to the Parser constructor.\n    ";
const DOC_MESSAGE_FROM_BINARY_FILE: &str = "Read a binary file and parse its contents into a Message object model.\n\n    Optional _class and strict are passed to the Parser constructor.\n    ";

const SIG_MESSAGE_FROM_STRING: Sig = sig_star_kw("message_from_string", &["s"], 0);
const SIG_MESSAGE_FROM_BYTES: Sig = sig_star_kw("message_from_bytes", &["s"], 0);
const SIG_MESSAGE_FROM_FILE: Sig = sig_star_kw("message_from_file", &["fp"], 0);
const SIG_MESSAGE_FROM_BINARY_FILE: Sig = sig_star_kw("message_from_binary_file", &["fp"], 0);

/// The docstring of a native `email` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("email.")?;
    Some(Some(match name {
        "message_from_string" => DOC_MESSAGE_FROM_STRING,
        "message_from_bytes" => DOC_MESSAGE_FROM_BYTES,
        "message_from_file" => DOC_MESSAGE_FROM_FILE,
        "message_from_binary_file" => DOC_MESSAGE_FROM_BINARY_FILE,
        _ => return None,
    }))
}

/// `__text_signature__` of the `email` package functions (what
/// `inspect.signature` reports for the source's `def`s).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    if name != "__text_signature__" {
        return None;
    }
    let function = registry_key.strip_prefix("email.")?;
    let sig = match function {
        "message_from_string" | "message_from_bytes" => "(s, *args, **kws)",
        "message_from_file" | "message_from_binary_file" => "(fp, *args, **kws)",
        _ => return None,
    };
    Some(Value::string(sig))
}

/// Bind `(first, *args, **kws)`, lazily import `parser_cls_name` from
/// `email.parser`, construct `Parser(*args, **kws)`, and invoke
/// `.<parse_method_name>(first)`.
fn parse_via(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    sig: &Sig,
    parser_cls_name: &str,
    parse_method_name: &str,
) -> Result<Value> {
    let mut b = bind(sig, args)?;
    let first = b.req(0);
    let parser_mod = interp.load_module("email.parser")?;
    let parser_cls = match interp.get_attr(&parser_mod, parser_cls_name) {
        Ok(cls) => cls,
        Err(err) if err.class_name_is("AttributeError") => {
            return Err(PyError::import_error(
                "ImportError",
                format!("cannot import name '{parser_cls_name}' from 'email.parser'"),
                Some("email.parser".to_string()),
            ));
        }
        Err(err) => return Err(err),
    };
    let kw: Vec<(&str, Value)> = b
        .var_kw
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    let parser = call_kw(interp, parser_cls, &b.var_pos, &kw)?;
    method(interp, &parser, parse_method_name, &[first])
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(MODULE_DOC),
        "__package__" => Value::string("email"),
        "__path__" => Value::list(Vec::new()),
        "__all__" => Value::list(ALL.iter().map(|name| Value::string(*name)).collect()),
    }

    fn message_from_string(args) -> Result<Value> {
        parse_via(
            _interp,
            args,
            &SIG_MESSAGE_FROM_STRING,
            "Parser",
            "parsestr",
        )
    }

    fn message_from_bytes(args) -> Result<Value> {
        parse_via(
            _interp,
            args,
            &SIG_MESSAGE_FROM_BYTES,
            "BytesParser",
            "parsebytes",
        )
    }

    fn message_from_file(args) -> Result<Value> {
        parse_via(_interp, args, &SIG_MESSAGE_FROM_FILE, "Parser", "parse")
    }

    fn message_from_binary_file(args) -> Result<Value> {
        parse_via(
            _interp,
            args,
            &SIG_MESSAGE_FROM_BINARY_FILE,
            "BytesParser",
            "parse",
        )
    }
}
