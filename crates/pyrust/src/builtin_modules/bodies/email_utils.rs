// `email.utils` module — 100% native Rust port of CPython 3.12.3's
// `Lib/email/utils.py` (issues #3211, #3610); no Python source is injected.
//
// The surface is the source's: `__all__`, the imports (`os`, `re`, `time`,
// `random`, `socket`, `datetime`, `urllib`), the names imported from
// `email._parseaddr` (`quote`, `_AddressList`, `mktime_tz`, `parsedate`,
// `parsedate_tz`, `_parsedate_tz`) and `email.charset` (`Charset`), the
// constants (`COMMASPACE`, `EMPTYSTRING`, `UEMPTYSTRING`, `CRLF`, `TICK`),
// the compiled patterns (`specialsre`, `escapesre`, `rfc2231_continuation`)
// and the functions `_has_surrogates`, `_sanitize`, `formataddr`,
// `getaddresses`, `_format_timetuple_and_zone`, `formatdate`,
// `format_datetime`, `make_msgid`, `parsedate_to_datetime`, `parseaddr`,
// `unquote`, `decode_rfc2231`, `encode_rfc2231`, `decode_params`,
// `collapse_rfc2231_value` and `localtime`, with CPython's docstrings,
// signatures (`__text_signature__`) and namespace order.
//
// CPython 3.12.3 has no `strict` keyword on `parseaddr` / `getaddresses`
// (it arrived in a later 3.12 maintenance release with the CVE-2023-27043
// fix), so neither has one here.
//
// Layout of `bodies/email_utils/`: `api` (the functions and the module
// state), `docs` (CPython's docstrings), `tests` (Rust unit tests).  The
// address and date parsers live in `email._parseaddr`
// (`bodies/email_parseaddr.rs`).
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/utils.py>

#[path = "email_utils/api.rs"]
mod api;
#[path = "email_utils/docs.rs"]
mod docs;
#[cfg(test)]
#[path = "email_utils/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

/// `__all__`.
const ALL: [&str; 15] = [
    "collapse_rfc2231_value",
    "decode_params",
    "decode_rfc2231",
    "encode_rfc2231",
    "formataddr",
    "formatdate",
    "format_datetime",
    "getaddresses",
    "make_msgid",
    "mktime_tz",
    "parseaddr",
    "parsedate",
    "parsedate_tz",
    "parsedate_to_datetime",
    "unquote",
];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 40] = [
    "__doc__",
    "__all__",
    "os",
    "re",
    "time",
    "random",
    "socket",
    "datetime",
    "urllib",
    "quote",
    "_AddressList",
    "mktime_tz",
    "parsedate",
    "parsedate_tz",
    "_parsedate_tz",
    "Charset",
    "COMMASPACE",
    "EMPTYSTRING",
    "UEMPTYSTRING",
    "CRLF",
    "TICK",
    "specialsre",
    "escapesre",
    "_has_surrogates",
    "_sanitize",
    "formataddr",
    "getaddresses",
    "_format_timetuple_and_zone",
    "formatdate",
    "format_datetime",
    "make_msgid",
    "parsedate_to_datetime",
    "parseaddr",
    "unquote",
    "decode_rfc2231",
    "encode_rfc2231",
    "rfc2231_continuation",
    "decode_params",
    "collapse_rfc2231_value",
    "localtime",
];

/// The docstring of a native `email.utils` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// `__text_signature__` of the module functions (what `inspect.signature`
/// reports for the source's `def`s).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    if name != "__text_signature__" {
        return None;
    }
    let function = registry_key.strip_prefix("email.utils.")?;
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
    crate::builtin_modules::email_parseaddr::support::call(interp, compile, &args)
}

/// Bind what `Lib/email/utils.py` gets from its imports and module-level
/// statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    api::install(module);
    // import os, re, time, random, socket, datetime, urllib.parse
    let os = interp.load_module("os")?;
    let re = interp.load_module("re")?;
    let time = interp.load_module("time")?;
    let random = interp.load_module("random")?;
    let socket = interp.load_module("socket")?;
    let datetime = interp.load_module("datetime")?;
    interp.load_module("urllib.parse")?;
    let urllib = interp.load_module("urllib")?;

    // from email._parseaddr import quote, AddressList as _AddressList,
    //     mktime_tz, parsedate, parsedate_tz, _parsedate_tz
    let parseaddr = interp.load_module("email._parseaddr")?;
    let mut imported = Vec::new();
    for (name, source) in [
        ("quote", "quote"),
        ("_AddressList", "AddressList"),
        ("mktime_tz", "mktime_tz"),
        ("parsedate", "parsedate"),
        ("parsedate_tz", "parsedate_tz"),
        ("_parsedate_tz", "_parsedate_tz"),
    ] {
        imported.push((name, interp.get_attr(&parseaddr, source)?));
    }
    // from email.charset import Charset
    let charset = interp.load_module("email.charset")?;
    let charset_class = interp.get_attr(&charset, "Charset")?;

    let specialsre = compile(interp, &re, r#"[][\\()<>@,:;".]"#, None)?;
    let escapesre = compile(interp, &re, r#"[\\"]"#, None)?;
    let ascii = interp.get_attr(&re, "ASCII")?;
    let rfc2231_continuation = compile(
        interp,
        &re,
        r"^(?P<name>\w+)\*((?P<num>[0-9]+)\*?)?$",
        Some(ascii),
    )?;

    let mut m = module.borrow_mut();
    let all = Value::list(ALL.iter().map(|name| Value::string(*name)).collect());
    for (name, value) in [
        ("__doc__", Value::string(docs::MODULE_DOC)),
        ("__all__", all),
        ("os", os),
        ("re", re),
        ("time", time),
        ("random", random),
        ("socket", socket),
        ("datetime", datetime),
        ("urllib", urllib),
    ] {
        m.insert_attr(name.to_string(), value);
    }
    for (name, value) in imported {
        m.insert_attr(name.to_string(), value);
    }
    for (name, value) in [
        ("Charset", charset_class),
        ("COMMASPACE", Value::string(", ")),
        ("EMPTYSTRING", Value::string("")),
        ("UEMPTYSTRING", Value::string("")),
        ("CRLF", Value::string("\r\n")),
        ("TICK", Value::string("'")),
        ("specialsre", specialsre),
        ("escapesre", escapesre),
        ("rfc2231_continuation", rfc2231_continuation),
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
    fn _has_surrogates(args) -> Result<Value> {
        api::has_surrogates(_interp, args)
    }

    fn _sanitize(args) -> Result<Value> {
        api::sanitize(_interp, args)
    }

    fn formataddr(args) -> Result<Value> {
        api::formataddr(_interp, args)
    }

    fn getaddresses(args) -> Result<Value> {
        api::getaddresses(_interp, args)
    }

    fn _format_timetuple_and_zone(args) -> Result<Value> {
        api::format_timetuple_and_zone_entry(_interp, args)
    }

    fn formatdate(args) -> Result<Value> {
        api::formatdate(_interp, args)
    }

    fn format_datetime(args) -> Result<Value> {
        api::format_datetime_entry(_interp, args)
    }

    fn make_msgid(args) -> Result<Value> {
        api::make_msgid(_interp, args)
    }

    fn parsedate_to_datetime(args) -> Result<Value> {
        api::parsedate_to_datetime(_interp, args)
    }

    fn parseaddr(args) -> Result<Value> {
        api::parseaddr(_interp, args)
    }

    fn unquote(args) -> Result<Value> {
        api::unquote_entry(_interp, args)
    }

    fn decode_rfc2231(args) -> Result<Value> {
        api::decode_rfc2231_entry(_interp, args)
    }

    fn encode_rfc2231(args) -> Result<Value> {
        api::encode_rfc2231(_interp, args)
    }

    fn decode_params(args) -> Result<Value> {
        api::decode_params(_interp, args)
    }

    fn collapse_rfc2231_value(args) -> Result<Value> {
        api::collapse_rfc2231_value(_interp, args)
    }

    fn localtime(args) -> Result<Value> {
        api::localtime(_interp, args)
    }
}
