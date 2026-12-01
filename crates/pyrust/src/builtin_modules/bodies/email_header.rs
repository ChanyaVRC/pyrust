// `email.header` module — 100% native Rust port of CPython 3.12.3's
// `Lib/email/header.py` (issues #3211, #3618); no Python source is injected.
//
// The surface is the source's: `__all__`, the imports (`re`, `binascii`,
// `email`, `HeaderParseError`, `_charset`, `Charset`), the constants (`NL`,
// `SPACE`, `BSPACE`, `SPACE8`, `EMPTYSTRING`, `MAXLINELEN`, `FWS`,
// `USASCII`, `UTF8`), the compiled patterns (`ecre`, `fcre`,
// `_embedded_header`), `_max_append` (from `email.quoprimime`) and the
// functions and classes `decode_header`, `make_header`, `Header`,
// `_ValueFormatter` and `_Accumulator`, with CPython's docstrings,
// signatures (`__text_signature__`) and namespace order.
//
// Layout of `bodies/email_header/`: `api` (the functions, the classes'
// methods and the module state), `formatter` (the RFC 2822 folding
// algorithm of `_ValueFormatter` / `_Accumulator`), `docs` (CPython's
// docstrings), `tests` (Rust unit tests).
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/header.py>

#[path = "email_header/api.rs"]
mod api;
#[path = "email_header/docs.rs"]
mod docs;
#[path = "email_header/formatter.rs"]
mod formatter;
#[cfg(test)]
#[path = "email_header/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::email_parseaddr::support::{binop, call, module_attr};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

/// `__all__`.
const ALL: [&str; 3] = ["Header", "decode_header", "make_header"];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 27] = [
    "__doc__",
    "__package__",
    "__all__",
    "re",
    "binascii",
    "email",
    "HeaderParseError",
    "_charset",
    "Charset",
    "NL",
    "SPACE",
    "BSPACE",
    "SPACE8",
    "EMPTYSTRING",
    "MAXLINELEN",
    "FWS",
    "USASCII",
    "UTF8",
    "ecre",
    "fcre",
    "_embedded_header",
    "_max_append",
    "decode_header",
    "make_header",
    "Header",
    "_ValueFormatter",
    "_Accumulator",
];

/// RFC 2047 encoded-word pattern (`ecre`), verbatim from the source.
const ECRE_PATTERN: &str = r#"
  =\?                   # literal =?
  (?P<charset>[^?]*?)   # non-greedy up to the next ? is the charset
  \?                    # literal ?
  (?P<encoding>[qQbB])  # either a "q" or a "b", case insensitive
  \?                    # literal ?
  (?P<encoded>.*?)      # non-greedy up to the next ?= is the encoded string
  \?=                   # literal ?=
  "#;

/// The docstring of a native `email.header` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// `__text_signature__` of the module functions and class methods (what
/// `inspect.signature` reports for the source's `def`s).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    if name != "__text_signature__" {
        return None;
    }
    let function = registry_key.strip_prefix("email.header.")?;
    api::text_signature(function).map(Value::string)
}

/// `re.compile(pattern, flags)`.
fn compile(
    interp: &mut Interpreter,
    re: &Value,
    pattern: &str,
    flags: Option<Value>,
) -> Result<Value> {
    let compile = interp.get_attr(re, "compile")?;
    let mut args = vec![Value::string(pattern)];
    args.extend(flags);
    call(interp, compile, &args)
}

/// Bind what `Lib/email/header.py` gets from its imports and module-level
/// statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    api::install(module);
    // import re, binascii
    let re = interp.load_module("re")?;
    let binascii = interp.load_module("binascii")?;
    // import email.quoprimime, email.base64mime (binds `email`)
    interp.load_module("email.quoprimime")?;
    interp.load_module("email.base64mime")?;
    let email = interp.load_module("email")?;
    // from email.errors import HeaderParseError
    let header_parse_error = module_attr(interp, "email.errors", "HeaderParseError")?;
    // from email import charset as _charset; Charset = _charset.Charset
    let charset_module = interp.load_module("email.charset")?;
    let charset_class = interp.get_attr(&charset_module, "Charset")?;

    let usascii = call(interp, charset_class.clone(), &[Value::string("us-ascii")])?;
    let utf8 = call(interp, charset_class.clone(), &[Value::string("utf-8")])?;

    let verbose = interp.get_attr(&re, "VERBOSE")?;
    let multiline = interp.get_attr(&re, "MULTILINE")?;
    let flags = binop(interp, &verbose, BinaryOp::BitOr, &multiline)?;
    let ecre = compile(interp, &re, ECRE_PATTERN, Some(flags))?;
    // Field name regexp, including trailing colon, but not separating
    // whitespace, according to RFC 2822.
    let fcre = compile(interp, &re, r"[\041-\176]+:$", None)?;
    // Find a header embedded in a putative header value.
    let embedded_header = compile(interp, &re, r"\n[^ \t]+:", None)?;
    let quoprimime = interp.load_module("email.quoprimime")?;
    let max_append = interp.get_attr(&quoprimime, "_max_append")?;

    let mut m = module.borrow_mut();
    let all = Value::list(ALL.iter().map(|name| Value::string(*name)).collect());
    for (name, value) in [
        ("__doc__", Value::string(docs::MODULE_DOC)),
        ("__all__", all),
        ("re", re),
        ("binascii", binascii),
        ("email", email),
        ("HeaderParseError", header_parse_error),
        ("_charset", charset_module),
        ("Charset", charset_class),
        ("NL", Value::string("\n")),
        ("SPACE", Value::string(" ")),
        ("BSPACE", Value::bytes(b" ".to_vec())),
        ("SPACE8", Value::string("        ")),
        ("EMPTYSTRING", Value::string("")),
        ("MAXLINELEN", Value::int(78)),
        ("FWS", Value::string(" \t")),
        ("USASCII", usascii),
        ("UTF8", utf8),
        ("ecre", ecre),
        ("fcre", fcre),
        ("_embedded_header", embedded_header),
        ("_max_append", max_append),
    ] {
        m.insert_attr(name.to_string(), value);
    }
    let attrs = &mut m.attrs;
    for name in MODULE_ORDER.iter().rev() {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.shift_insert(0, (*name).to_string(), value);
        }
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("email"),
    }

    fn decode_header(args) -> Result<Value> {
        api::decode_header(_interp, args)
    }

    fn make_header(args) -> Result<Value> {
        api::make_header(_interp, args)
    }

    class Header {
        constants {
            "__doc__" => Value::none(),
            "__hash__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            api::header_init(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            api::header_str(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            api::header_eq(_interp, args)
        }

        fn append(args) -> Result<Value> {
            api::header_append(_interp, args)
        }

        fn _nonctext(args) -> Result<Value> {
            api::header_nonctext(_interp, args)
        }

        fn encode(args) -> Result<Value> {
            api::header_encode(_interp, args)
        }

        fn _normalize(args) -> Result<Value> {
            api::header_normalize(_interp, args)
        }
    }

    class _ValueFormatter {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            api::vf_init(_interp, args)
        }

        fn _str(args) -> Result<Value> {
            api::vf_str(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            api::vf_dunder_str(_interp, args)
        }

        fn newline(args) -> Result<Value> {
            api::vf_newline(_interp, args)
        }

        fn add_transition(args) -> Result<Value> {
            api::vf_add_transition(_interp, args)
        }

        fn feed(args) -> Result<Value> {
            api::vf_feed(_interp, args)
        }

        fn _maxlengths(args) -> Result<Value> {
            api::vf_maxlengths(_interp, args)
        }

        fn _ascii_split(args) -> Result<Value> {
            api::vf_ascii_split(_interp, args)
        }

        fn _append_chunk(args) -> Result<Value> {
            api::vf_append_chunk(_interp, args)
        }
    }

    class _Accumulator {
        constants {
            "__doc__" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            api::acc_init(_interp, args)
        }

        fn push(args) -> Result<Value> {
            api::acc_push(_interp, args)
        }

        fn pop_from(args) -> Result<Value> {
            api::acc_pop_from(_interp, args)
        }

        fn pop(args) -> Result<Value> {
            api::acc_pop(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            api::acc_len(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            api::acc_str(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            api::acc_reset(_interp, args)
        }

        fn is_onlyws(args) -> Result<Value> {
            api::acc_is_onlyws(_interp, args)
        }

        fn part_count(args) -> Result<Value> {
            api::acc_part_count(_interp, args)
        }
    }
}
