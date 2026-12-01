//! The functions of `Lib/email/utils.py`.
//!
//! As in the source, the imported modules (`os`, `time`, `random`,
//! `socket`, `datetime`, `urllib`) and the imported names `_AddressList` and
//! `Charset` are read from the module namespace at call time, so patched
//! globals behave as in CPython.  Calls between the module's own functions
//! (`quote`, `unquote`, `format_datetime`, `decode_rfc2231`, ...) run
//! natively.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::email_parseaddr::support::{
    Sig, bind, binop, call, call_builtin, call_kw, code_points, concat, getitem, item, iterate,
    join, length, list, method, module_attr, next_item, percent, quote_text, s, sig, slice, test,
    text_of, to_str, truthy, try_except, tuple, unpack, value_error,
};
use crate::builtin_modules::email_parseaddr::{parsedate_tz_list, quote_value};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

// ---------------------------------------------------------------------------
// Module state
// ---------------------------------------------------------------------------

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `os`, `time`, `random`, `socket`, `datetime`, `urllib`, `_AddressList`,
//     `Charset`, `specialsre`, `escapesre` and `rfc2231_continuation`
//     through its module namespace at call time.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module only, no user data.
pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

/// Remember the module whose globals the functions read.
pub(super) fn install(module: &Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(module)));
}

/// A global of the `email.utils` module, read when the source reads it.
fn global(name: &str) -> Result<Value> {
    let module = MODULE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("email.utils: module is not initialised".into()))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `<global module>.<name>`.
fn global_attr(interp: &mut Interpreter, module: &str, name: &str) -> Result<Value> {
    let module = global(module)?;
    interp.get_attr(&module, name)
}

/// The value of an exact `str` or `str` subclass instance, else `None`.
fn text(value: &Value) -> Option<String> {
    text_of(value).map(|text| text.into_owned())
}

// ---------------------------------------------------------------------------
// Signatures
// ---------------------------------------------------------------------------

const HAS_SURROGATES: Sig = sig("_has_surrogates", &["s"], 0);
const SANITIZE: Sig = sig("_sanitize", &["string"], 0);
const FORMATADDR: Sig = sig("formataddr", &["pair", "charset"], 1);
const GETADDRESSES: Sig = sig("getaddresses", &["fieldvalues"], 0);
const FORMAT_TIMETUPLE_AND_ZONE: Sig = sig("_format_timetuple_and_zone", &["timetuple", "zone"], 0);
const FORMATDATE: Sig = sig("formatdate", &["timeval", "localtime", "usegmt"], 3);
const FORMAT_DATETIME: Sig = sig("format_datetime", &["dt", "usegmt"], 1);
const MAKE_MSGID: Sig = sig("make_msgid", &["idstring", "domain"], 2);
const PARSEDATE_TO_DATETIME: Sig = sig("parsedate_to_datetime", &["data"], 0);
const PARSEADDR: Sig = sig("parseaddr", &["addr"], 0);
const UNQUOTE: Sig = sig("unquote", &["str"], 0);
const DECODE_RFC2231: Sig = sig("decode_rfc2231", &["s"], 0);
const ENCODE_RFC2231: Sig = sig("encode_rfc2231", &["s", "charset", "language"], 2);
const DECODE_PARAMS: Sig = sig("decode_params", &["params"], 0);
const COLLAPSE_RFC2231_VALUE: Sig = sig(
    "collapse_rfc2231_value",
    &["value", "errors", "fallback_charset"],
    2,
);
const LOCALTIME: Sig = sig("localtime", &["dt", "isdst"], 2);

/// `__text_signature__` of each function, as `inspect.signature` reports the
/// source's `def`.
pub(super) fn text_signature(name: &str) -> Option<&'static str> {
    Some(match name {
        "_has_surrogates" => "(s)",
        "_sanitize" => "(string)",
        "formataddr" => "(pair, charset='utf-8')",
        "getaddresses" => "(fieldvalues)",
        "_format_timetuple_and_zone" => "(timetuple, zone)",
        "formatdate" => "(timeval=None, localtime=False, usegmt=False)",
        "format_datetime" => "(dt, usegmt=False)",
        "make_msgid" => "(idstring=None, domain=None)",
        "parsedate_to_datetime" => "(data)",
        "parseaddr" => "(addr)",
        "unquote" => "(str)",
        "decode_rfc2231" => "(s)",
        "encode_rfc2231" => "(s, charset=None, language=None)",
        "decode_params" => "(params)",
        "collapse_rfc2231_value" => "(value, errors='replace', fallback_charset='us-ascii')",
        "localtime" => "(dt=None, isdst=None)",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Surrogates
// ---------------------------------------------------------------------------

/// `_has_surrogates(s)`: return True if s may contain surrogate-escaped
/// binary data.
pub(super) fn has_surrogates(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&HAS_SURROGATES, args)?;
    let value = b.req(0);
    if let Some(text) = text_of(&value) {
        return Ok(Value::bool_(
            !text.is_ascii() && pyrust_core::str_has_surrogates(&text),
        ));
    }
    // try: s.encode(); return False  except UnicodeEncodeError: return True
    let encoded = try_except(interp, "UnicodeEncodeError", |interp| {
        method(interp, &value, "encode", &[])
    })?;
    Ok(Value::bool_(encoded.is_err()))
}

/// `_sanitize(string)`: turn any escaped bytes into unicode 'unknown' char.
pub(super) fn sanitize(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SANITIZE, args)?;
    let value = b.req(0);
    if let Some(text) = text_of(&value)
        && !pyrust_core::str_has_surrogates(&text)
    {
        return Ok(s(&text));
    }
    let original_bytes = method(
        interp,
        &value,
        "encode",
        &[s("utf-8"), s("surrogateescape")],
    )?;
    method(
        interp,
        &original_bytes,
        "decode",
        &[s("utf-8"), s("replace")],
    )
}

// ---------------------------------------------------------------------------
// Addresses
// ---------------------------------------------------------------------------

/// `specialsre.search(name)` for a `str`: `[][\\()<>@,:;".]`.
fn has_specials(name: &str) -> bool {
    name.bytes().any(|b| b"[]\\()<>@,:;\".".contains(&b))
}

/// `formataddr(pair, charset='utf-8')`.
pub(super) fn formataddr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&FORMATADDR, args)?;
    let pair = b.req(0);
    let charset = b.or(1, || s("utf-8"));

    let mut parts = unpack(interp, &pair, 2)?.into_iter();
    let (Some(name), Some(address)) = (parts.next(), parts.next()) else {
        return Err(PyError::runtime("formataddr: unpacking failed".into()));
    };
    // The address MUST (per RFC) be ascii, so raise a UnicodeError if it
    // isn't.
    if !text_of(&address).is_some_and(|text| text.is_ascii()) {
        method(interp, &address, "encode", &[s("ascii")])?;
    }
    if !truthy(interp, &name)? {
        return Ok(address);
    }
    let ascii = match text_of(&name) {
        Some(text) if text.is_ascii() => true,
        _ => try_except(interp, "UnicodeEncodeError", |interp| {
            method(interp, &name, "encode", &[s("ascii")])
        })?
        .is_ok(),
    };
    if !ascii {
        // if isinstance(charset, str): charset = Charset(charset)
        let charset = if text_of(&charset).is_some() {
            let class = global("Charset")?;
            call(interp, class, &[charset])?
        } else {
            charset
        };
        let encoded_name = method(
            interp,
            &charset,
            "header_encode",
            std::slice::from_ref(&name),
        )?;
        if let (Some(encoded), Some(addr)) = (encoded_name.as_str(), address.as_str()) {
            return Ok(s(&format!("{encoded} <{addr}>")));
        }
        return percent(interp, "%s <%s>", vec![encoded_name, address]);
    }
    let (quotes, name) = match text_of(&name) {
        Some(text) => {
            let quotes = if has_specials(&text) { "\"" } else { "" };
            (s(quotes), s(&quote_text(&text)))
        }
        None => {
            let specialsre = global("specialsre")?;
            let found = method(interp, &specialsre, "search", std::slice::from_ref(&name))?;
            let quotes = if truthy(interp, &found)? { "\"" } else { "" };
            let escapesre = global("escapesre")?;
            let escaped = method(interp, &escapesre, "sub", &[s("\\\\\\g<0>"), name])?;
            (s(quotes), escaped)
        }
    };
    if let (Some(q), Some(n), Some(a)) = (quotes.as_str(), name.as_str(), address.as_str()) {
        return Ok(s(&format!("{q}{n}{q} <{a}>")));
    }
    percent(
        interp,
        "%s%s%s <%s>",
        vec![quotes.clone(), name, quotes, address],
    )
}

/// `_AddressList(field).addresslist`.
fn address_list(interp: &mut Interpreter, field: Value) -> Result<Value> {
    let class = global("_AddressList")?;
    let parsed = call(interp, class, &[field])?;
    interp.get_attr(&parsed, "addresslist")
}

/// `getaddresses(fieldvalues)`: return a list of (REALNAME, EMAIL) for each
/// fieldvalue.
pub(super) fn getaddresses(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GETADDRESSES, args)?;
    let fieldvalues = b.req(0);
    // all = COMMASPACE.join(str(v) for v in fieldvalues)
    let values = iterate(interp, &fieldvalues)?;
    let mut parts = Vec::new();
    while let Some(v) = next_item(interp, &values)? {
        parts.push(to_str(interp, &v)?);
    }
    let all = join(interp, ", ", &parts)?;
    address_list(interp, all)
}

/// `parseaddr(addr)`: parse addr into its constituent realname and email
/// address parts.
pub(super) fn parseaddr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PARSEADDR, args)?;
    let addr = b.req(0);
    let addrs = address_list(interp, addr)?;
    if !truthy(interp, &addrs)? {
        return Ok(tuple(vec![s(""), s("")]));
    }
    item(interp, &addrs, 0)
}

// ---------------------------------------------------------------------------
// Dates
// ---------------------------------------------------------------------------

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn str_list(items: &[&str]) -> Value {
    list(items.iter().map(|item| s(item)).collect())
}

/// `_format_timetuple_and_zone(timetuple, zone)`.
fn format_timetuple_and_zone(
    interp: &mut Interpreter,
    timetuple: &Value,
    zone: Value,
) -> Result<Value> {
    // The tuple of the source, evaluated left to right.
    let wday = item(interp, timetuple, 6)?;
    let day_name = getitem(interp, &str_list(&DAYS), &wday)?;
    let mday = item(interp, timetuple, 2)?;
    let mon = item(interp, timetuple, 1)?;
    let mon = binop(interp, &mon, BinaryOp::Sub, &Value::int(1))?;
    let month_name = getitem(interp, &str_list(&MONTHS), &mon)?;
    let year = item(interp, timetuple, 0)?;
    let hour = item(interp, timetuple, 3)?;
    let minute = item(interp, timetuple, 4)?;
    let second = item(interp, timetuple, 5)?;
    if let (Some(d), Some(md), Some(m), Some(y), Some(h), Some(mi), Some(sec), Some(z)) = (
        day_name.as_str(),
        mday.as_int(),
        month_name.as_str(),
        year.as_int(),
        hour.as_int(),
        minute.as_int(),
        second.as_int(),
        zone.as_str(),
    ) {
        return Ok(s(&format!(
            "{d}, {md:02} {m} {y:04} {h:02}:{mi:02}:{sec:02} {z}"
        )));
    }
    percent(
        interp,
        "%s, %02d %s %04d %02d:%02d:%02d %s",
        vec![day_name, mday, month_name, year, hour, minute, second, zone],
    )
}

/// `_format_timetuple_and_zone(timetuple, zone)` called from Python.
pub(super) fn format_timetuple_and_zone_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&FORMAT_TIMETUPLE_AND_ZONE, args)?;
    let timetuple = b.req(0);
    let zone = b.req(1);
    format_timetuple_and_zone(interp, &timetuple, zone)
}

/// `formatdate(timeval=None, localtime=False, usegmt=False)`.
pub(super) fn formatdate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&FORMATDATE, args)?;
    let mut timeval = b.or_none(0);
    let localtime = b.or(1, || Value::bool_(false));
    let mut usegmt = b.or(2, || Value::bool_(false));
    // Note: we cannot use strftime() because that honors the locale and RFC
    // 2822 requires that day and month names be the English abbreviations.
    if timeval.is_none() {
        let time = global_attr(interp, "time", "time")?;
        timeval = call(interp, time, &[])?;
    }
    let datetime = global_attr(interp, "datetime", "datetime")?;
    let timezone = global_attr(interp, "datetime", "timezone")?;
    let utc = interp.get_attr(&timezone, "utc")?;
    let fromtimestamp = interp.get_attr(&datetime, "fromtimestamp")?;
    let mut dt = call(interp, fromtimestamp, &[timeval, utc])?;

    if truthy(interp, &localtime)? {
        dt = method(interp, &dt, "astimezone", &[])?;
        usegmt = Value::bool_(false);
    } else if !truthy(interp, &usegmt)? {
        let replace = interp.get_attr(&dt, "replace")?;
        dt = call_kw(interp, replace, &[], &[("tzinfo", Value::none())])?;
    }
    format_datetime(interp, &dt, &usegmt)
}

/// `format_datetime(dt, usegmt=False)`.
fn format_datetime(interp: &mut Interpreter, dt: &Value, usegmt: &Value) -> Result<Value> {
    let now = method(interp, dt, "timetuple", &[])?;
    let zone = if truthy(interp, usegmt)? {
        let tzinfo = interp.get_attr(dt, "tzinfo")?;
        let utc = if tzinfo.is_none() {
            None
        } else {
            let timezone = global_attr(interp, "datetime", "timezone")?;
            Some(interp.get_attr(&timezone, "utc")?)
        };
        let rejected = match utc {
            None => true,
            Some(utc) => {
                let tzinfo = interp.get_attr(dt, "tzinfo")?;
                test(interp, &tzinfo, BinaryOp::Ne, &utc)?
            }
        };
        if rejected {
            return Err(value_error("usegmt option requires a UTC datetime"));
        }
        s("GMT")
    } else if interp.get_attr(dt, "tzinfo")?.is_none() {
        s("-0000")
    } else {
        method(interp, dt, "strftime", &[s("%z")])?
    };
    format_timetuple_and_zone(interp, &now, zone)
}

/// `format_datetime(dt, usegmt=False)` called from Python.
pub(super) fn format_datetime_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&FORMAT_DATETIME, args)?;
    let dt = b.req(0);
    let usegmt = b.or(1, || Value::bool_(false));
    format_datetime(interp, &dt, &usegmt)
}

/// `make_msgid(idstring=None, domain=None)`.
pub(super) fn make_msgid(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&MAKE_MSGID, args)?;
    let idstring = b.or_none(0);
    let domain = b.or_none(1);

    // timeval = int(time.time()*100)
    let time = global_attr(interp, "time", "time")?;
    let now = call(interp, time, &[])?;
    let now = binop(interp, &now, BinaryOp::Mul, &Value::int(100))?;
    let timeval = call_builtin(interp, "int", &[now])?;
    let getpid = global_attr(interp, "os", "getpid")?;
    let pid = call(interp, getpid, &[])?;
    let getrandbits = global_attr(interp, "random", "getrandbits")?;
    let randint = call(interp, getrandbits, &[Value::int(64)])?;
    let idstring = if idstring.is_none() {
        s("")
    } else {
        concat(interp, &s("."), &idstring)?
    };
    let domain = if domain.is_none() {
        let getfqdn = global_attr(interp, "socket", "getfqdn")?;
        call(interp, getfqdn, &[])?
    } else {
        domain
    };
    percent(
        interp,
        "<%d.%d.%d%s@%s>",
        vec![timeval, pid, randint, idstring, domain],
    )
}

/// `parsedate_to_datetime(data)`.
pub(super) fn parsedate_to_datetime(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&PARSEDATE_TO_DATETIME, args)?;
    let data = b.req(0);
    let Some(parsed_date_tz) = parsedate_tz_list(interp, &data)? else {
        let shown = to_str(interp, &data)?;
        let shown = text(&shown).unwrap_or_default();
        return Err(value_error(format!(
            "Invalid date value or format \"{shown}\""
        )));
    };
    // *dtuple, tz = parsed_date_tz
    let mut dtuple = parsed_date_tz
        .as_list()
        .map(|items| items.clone())
        .unwrap_or_default();
    let tz = dtuple.pop().unwrap_or_else(Value::none);
    dtuple.truncate(6);
    let datetime = global_attr(interp, "datetime", "datetime")?;
    if tz.is_none() {
        return call(interp, datetime, &dtuple);
    }
    let timedelta = global_attr(interp, "datetime", "timedelta")?;
    let delta = call_kw(interp, timedelta, &[], &[("seconds", tz)])?;
    let timezone = global_attr(interp, "datetime", "timezone")?;
    let tzinfo = call(interp, timezone, &[delta])?;
    call_kw(interp, datetime, &dtuple, &[("tzinfo", tzinfo)])
}

/// `localtime(dt=None, isdst=None)`.
pub(super) fn localtime(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&LOCALTIME, args)?;
    let mut dt = b.or_none(0);
    let isdst = b.or_none(1);
    if !isdst.is_none() {
        // warnings._deprecated("The 'isdst' parameter to 'localtime'",
        //     message='{name} is deprecated and slated for removal in Python {remove}',
        //     remove=(3, 14))
        // The VM publishes the calling line for this callable (see
        // `warns_natively`), so `stacklevel=1` names the caller, as the
        // source's `stacklevel=3` from inside `warnings._deprecated` does.
        let warn = module_attr(interp, "warnings", "warn")?;
        let category = module_attr(interp, "builtins", "DeprecationWarning")?;
        call_kw(
            interp,
            warn,
            &[s(ISDST_DEPRECATED), category],
            &[("stacklevel", Value::int(1))],
        )?;
    }
    if dt.is_none() {
        let datetime = global_attr(interp, "datetime", "datetime")?;
        dt = method(interp, &datetime, "now", &[])?;
    }
    method(interp, &dt, "astimezone", &[])
}

/// The message `warnings._deprecated` builds for `localtime(isdst=...)`.
const ISDST_DEPRECATED: &str =
    "The 'isdst' parameter to 'localtime' is deprecated and slated for removal in Python 3.14";

// ---------------------------------------------------------------------------
// Quoting
// ---------------------------------------------------------------------------

/// `unquote(str)`: remove quotes from a string.
fn unquote(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    if let Some(text) = text_of(value) {
        // len(str) > 1 counts code points; the delimiters are single ASCII
        // bytes, so the slices below cut at code point boundaries.
        if code_points(&text).nth(1).is_some() {
            if text.starts_with('"') && text.ends_with('"') {
                let inner = &text[1..text.len() - 1];
                return Ok(s(&inner.replace("\\\\", "\\").replace("\\\"", "\"")));
            }
            if text.starts_with('<') && text.ends_with('>') {
                return Ok(s(&text[1..text.len() - 1]));
            }
        }
        return Ok(value.clone());
    }
    // The same steps on whatever `str` is.
    if length(interp, value)? > 1 {
        let starts = method(interp, value, "startswith", &[s("\"")])?;
        if truthy(interp, &starts)? && {
            let ends = method(interp, value, "endswith", &[s("\"")])?;
            truthy(interp, &ends)?
        } {
            let inner = slice(interp, value, Some(1), Some(-1))?;
            let step = method(interp, &inner, "replace", &[s("\\\\"), s("\\")])?;
            return method(interp, &step, "replace", &[s("\\\""), s("\"")]);
        }
        let starts = method(interp, value, "startswith", &[s("<")])?;
        if truthy(interp, &starts)? && {
            let ends = method(interp, value, "endswith", &[s(">")])?;
            truthy(interp, &ends)?
        } {
            return slice(interp, value, Some(1), Some(-1));
        }
    }
    Ok(value.clone())
}

/// `unquote(str)` called from Python.
pub(super) fn unquote_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&UNQUOTE, args)?;
    let value = b.req(0);
    unquote(interp, &value)
}

// ---------------------------------------------------------------------------
// RFC 2231
// ---------------------------------------------------------------------------

/// `decode_rfc2231(s)`: decode string according to RFC 2231.
fn decode_rfc2231(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    let parts = match text_of(value) {
        Some(text) => list(text.splitn(3, '\'').map(s).collect()),
        None => method(interp, value, "split", &[s("'"), Value::int(2)])?,
    };
    if length(interp, &parts)? <= 2 {
        return Ok(tuple(vec![Value::none(), Value::none(), value.clone()]));
    }
    Ok(parts)
}

/// `decode_rfc2231(s)` called from Python.
pub(super) fn decode_rfc2231_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&DECODE_RFC2231, args)?;
    let value = b.req(0);
    decode_rfc2231(interp, &value)
}

/// `encode_rfc2231(s, charset=None, language=None)`.
pub(super) fn encode_rfc2231(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ENCODE_RFC2231, args)?;
    let value = b.req(0);
    let charset = b.or_none(1);
    let mut language = b.or_none(2);
    // s = urllib.parse.quote(s, safe='', encoding=charset or 'ascii')
    let encoding = if truthy(interp, &charset)? {
        charset.clone()
    } else {
        s("ascii")
    };
    let urllib = global("urllib")?;
    let parse = interp.get_attr(&urllib, "parse")?;
    let quote = interp.get_attr(&parse, "quote")?;
    let quoted = call_kw(
        interp,
        quote,
        &[value],
        &[("safe", s("")), ("encoding", encoding)],
    )?;
    if charset.is_none() && language.is_none() {
        return Ok(quoted);
    }
    if language.is_none() {
        language = s("");
    }
    percent(interp, "%s'%s'%s", vec![charset, language, quoted])
}

/// `rfc2231_continuation.match(name)` for a `str`:
/// `^(?P<name>\w+)\*((?P<num>[0-9]+)\*?)?$` with `re.ASCII`.  Returns the
/// `name` and `num` groups.
pub(super) fn match_continuation(name: &str) -> Option<(&str, Option<&str>)> {
    // `$` also matches before a newline at the end of the string.
    let body = name.strip_suffix('\n').unwrap_or(name);
    let word_end = body
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || b == b'_'))
        .unwrap_or(body.len());
    if word_end == 0 || body.as_bytes().get(word_end) != Some(&b'*') {
        return None;
    }
    let rest = &body[word_end + 1..];
    if rest.is_empty() {
        return Some((&body[..word_end], None));
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let tail = &rest[digits..];
    if tail.is_empty() || tail == "*" {
        Some((&body[..word_end], Some(&rest[..digits])))
    } else {
        None
    }
}

/// One `name, value` parameter of `decode_params`.
struct Continuation {
    name: String,
    items: Value,
}

/// `decode_params(params)`: decode parameters list according to RFC 2231.
pub(super) fn decode_params(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&DECODE_PARAMS, args)?;
    let params = b.req(0);
    let new_params = list(vec![item(interp, &params, 0)?]);
    // Map parameter's name to a list of continuations.  The values are a
    // 3-tuple of the continuation number, the string value, and a flag
    // specifying whether a particular segment is %-encoded.
    let mut rfc2231_params: Vec<Continuation> = Vec::new();
    let rest = slice(interp, &params, Some(1), None)?;
    let rest = iterate(interp, &rest)?;
    while let Some(pair) = next_item(interp, &rest)? {
        let mut pair = unpack(interp, &pair, 2)?.into_iter();
        let (Some(name), Some(value)) = (pair.next(), pair.next()) else {
            return Err(PyError::runtime("decode_params: unpacking failed".into()));
        };
        let encoded = match text_of(&name) {
            Some(text) => Value::bool_(text.ends_with('*')),
            None => method(interp, &name, "endswith", &[s("*")])?,
        };
        let value = unquote(interp, &value)?;
        let groups = match text_of(&name) {
            Some(text) => match_continuation(&text)
                .map(|(word, num)| (s(word), num.map_or_else(Value::none, s))),
            None => {
                let pattern = global("rfc2231_continuation")?;
                let mo = method(interp, &pattern, "match", std::slice::from_ref(&name))?;
                if truthy(interp, &mo)? {
                    let groups = method(interp, &mo, "group", &[s("name"), s("num")])?;
                    let mut groups = unpack(interp, &groups, 2)?.into_iter();
                    groups.next().zip(groups.next())
                } else {
                    None
                }
            }
        };
        match groups {
            Some((word, num)) => {
                let num = if num.is_none() {
                    num
                } else {
                    call_builtin(interp, "int", &[num])?
                };
                let key = text(&word).unwrap_or_default();
                let entry = tuple(vec![num, value, encoded]);
                match rfc2231_params.iter().find(|c| c.name == key) {
                    Some(existing) => existing.items.list_push(entry)?,
                    None => rfc2231_params.push(Continuation {
                        name: key,
                        items: list(vec![entry]),
                    }),
                }
            }
            None => {
                let quoted = quote_value(interp, &value)?;
                let quoted = wrap_quotes(interp, quoted)?;
                new_params.list_push(tuple(vec![name, quoted]))?;
            }
        }
    }
    for Continuation { name, items } in rfc2231_params {
        let mut value = Vec::new();
        let mut extended = false;
        // Sort by number
        method(interp, &items, "sort", &[])?;
        // And now append all values in numerical order, converting
        // %-encodings for the encoded segments.  If any of the continuation
        // names ends in a *, then the entire string, after decoding segments
        // and concatenating, must have the charset and language specifiers at
        // the beginning of the string.
        let continuations = items.as_list().map(|v| v.clone()).unwrap_or_default();
        for continuation in continuations {
            let mut fields = unpack(interp, &continuation, 3)?.into_iter();
            let (Some(_num), Some(mut segment), Some(encoded)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(PyError::runtime("decode_params: unpacking failed".into()));
            };
            if truthy(interp, &encoded)? {
                // Decode as "latin-1", so the characters in s directly
                // represent the percent-encoded octet values.
                // collapse_rfc2231_value treats this as an octet sequence.
                let urllib = global("urllib")?;
                let parse = interp.get_attr(&urllib, "parse")?;
                let unquote = interp.get_attr(&parse, "unquote")?;
                segment = call_kw(interp, unquote, &[segment], &[("encoding", s("latin-1"))])?;
                extended = true;
            }
            value.push(segment);
        }
        let joined = join(interp, "", &value)?;
        let value = quote_value(interp, &joined)?;
        let name = s(&name);
        if extended {
            let decoded = decode_rfc2231(interp, &value)?;
            let mut fields = unpack(interp, &decoded, 3)?.into_iter();
            let (Some(charset), Some(language), Some(value)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(PyError::runtime("decode_params: unpacking failed".into()));
            };
            let value = wrap_quotes(interp, value)?;
            new_params.list_push(tuple(vec![name, tuple(vec![charset, language, value])]))?;
        } else {
            let value = wrap_quotes(interp, value)?;
            new_params.list_push(tuple(vec![name, value]))?;
        }
    }
    Ok(new_params)
}

/// `'"%s"' % value`.
fn wrap_quotes(interp: &mut Interpreter, value: Value) -> Result<Value> {
    if let Some(text) = value.as_str() {
        return Ok(s(&format!("\"{text}\"")));
    }
    binop(interp, &s("\"%s\""), BinaryOp::Mod, &value)
}

/// `collapse_rfc2231_value(value, errors='replace', fallback_charset='us-ascii')`.
pub(super) fn collapse_rfc2231_value(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&COLLAPSE_RFC2231_VALUE, args)?;
    let value = b.req(0);
    let errors = b.or(1, || s("replace"));
    let fallback_charset = b.or(2, || s("us-ascii"));
    let is_tuple = if value.as_tuple().is_some() {
        true
    } else if value.as_str().is_some() {
        false
    } else {
        let tuple_type = module_attr(interp, "builtins", "tuple")?;
        let check = call_builtin(interp, "isinstance", &[value.clone(), tuple_type])?;
        truthy(interp, &check)?
    };
    if !is_tuple || length(interp, &value)? != 3 {
        return unquote(interp, &value);
    }
    // While value comes to us as a unicode string, we need it to be a bytes
    // object.  We do not want bytes() normal utf-8 decoder, we want a
    // straight interpretation of the string as character bytes.
    let mut fields = unpack(interp, &value, 3)?.into_iter();
    let (Some(mut charset), Some(_language), Some(text)) =
        (fields.next(), fields.next(), fields.next())
    else {
        return Err(PyError::runtime(
            "collapse_rfc2231_value: unpacking failed".into(),
        ));
    };
    if charset.is_none() {
        // Issue 17369: if charset/lang is None, decode_rfc2231 couldn't parse
        // the value, so use the fallback_charset.
        charset = fallback_charset;
    }
    let rawbytes = call_builtin(interp, "bytes", &[text.clone(), s("raw-unicode-escape")])?;
    match try_except(interp, "LookupError", |interp| {
        call_builtin(interp, "str", &[rawbytes, charset, errors])
    })? {
        Ok(decoded) => Ok(decoded),
        // charset is not a known codec.
        Err(_) => unquote(interp, &text),
    }
}
