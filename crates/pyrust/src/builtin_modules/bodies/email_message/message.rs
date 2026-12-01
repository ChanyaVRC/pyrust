//! The `Message` class of `Lib/email/message.py` (everything but the payload
//! methods, which live in `payload`).
//!
//! As in the source, the instance state lives in the instance `__dict__`
//! (`policy`, `_headers`, `_unixfrom`, `_payload`, `_charset`, `preamble`,
//! `epilogue`, `defects`, `_default_type`) and every `self.<method>(...)`
//! of the source is a real attribute lookup, so subclasses (`HTTPMessage`,
//! the `email.mime` classes, user classes) can override any of them.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::params::{formatparam, parseparam, splitparam_head_lower, unquotevalue};
use super::payload::raise_email_error;
use super::support::{
    GenBody, PyIter, Sig, append, attr, bind, call, call_global_attr, call_kw, contains, delitem,
    drive, eq, format_strs, generation, generator, global, items_of, join, length, lower_value,
    method, name_matches, pair, py_rstrip, py_strip, raise_builtin, s, set_attr, setitem, sig,
    sig_general, test, truthy, tuple,
};

const SEMISPACE: &str = "; ";

const INIT: Sig = sig("Message.__init__", &["self", "policy"], 1);
const STR: Sig = sig("Message.__str__", &["self"], 0);
const AS_STRING: Sig = sig(
    "Message.as_string",
    &["self", "unixfrom", "maxheaderlen", "policy"],
    3,
);
const BYTES: Sig = sig("Message.__bytes__", &["self"], 0);
const AS_BYTES: Sig = sig("Message.as_bytes", &["self", "unixfrom", "policy"], 2);
const IS_MULTIPART: Sig = sig("Message.is_multipart", &["self"], 0);
const SET_UNIXFROM: Sig = sig("Message.set_unixfrom", &["self", "unixfrom"], 0);
const GET_UNIXFROM: Sig = sig("Message.get_unixfrom", &["self"], 0);
const ATTACH: Sig = sig("Message.attach", &["self", "payload"], 0);
const GET_CHARSET: Sig = sig("Message.get_charset", &["self"], 0);
const LEN: Sig = sig("Message.__len__", &["self"], 0);
const GETITEM: Sig = sig("Message.__getitem__", &["self", "name"], 0);
const SETITEM: Sig = sig("Message.__setitem__", &["self", "name", "val"], 0);
const DELITEM: Sig = sig("Message.__delitem__", &["self", "name"], 0);
const CONTAINS: Sig = sig("Message.__contains__", &["self", "name"], 0);
const ITER: Sig = sig("Message.__iter__", &["self"], 0);
const KEYS: Sig = sig("Message.keys", &["self"], 0);
const VALUES: Sig = sig("Message.values", &["self"], 0);
const ITEMS: Sig = sig("Message.items", &["self"], 0);
const GET: Sig = sig("Message.get", &["self", "name", "failobj"], 1);
const SET_RAW: Sig = sig("Message.set_raw", &["self", "name", "value"], 0);
const RAW_ITEMS: Sig = sig("Message.raw_items", &["self"], 0);
const GET_ALL: Sig = sig("Message.get_all", &["self", "name", "failobj"], 1);
const ADD_HEADER: Sig = sig_general(
    "Message.add_header",
    &["self", "_name", "_value"],
    0,
    false,
    &[],
    true,
);
const REPLACE_HEADER: Sig = sig("Message.replace_header", &["self", "_name", "_value"], 0);
const GET_CONTENT_TYPE: Sig = sig("Message.get_content_type", &["self"], 0);
const GET_CONTENT_MAINTYPE: Sig = sig("Message.get_content_maintype", &["self"], 0);
const GET_CONTENT_SUBTYPE: Sig = sig("Message.get_content_subtype", &["self"], 0);
const GET_DEFAULT_TYPE: Sig = sig("Message.get_default_type", &["self"], 0);
const SET_DEFAULT_TYPE: Sig = sig("Message.set_default_type", &["self", "ctype"], 0);
const GET_PARAMS_PRESERVE: Sig = sig(
    "Message._get_params_preserve",
    &["self", "failobj", "header"],
    0,
);
const GET_PARAMS: Sig = sig(
    "Message.get_params",
    &["self", "failobj", "header", "unquote"],
    3,
);
const GET_PARAM: Sig = sig(
    "Message.get_param",
    &["self", "param", "failobj", "header", "unquote"],
    3,
);
const SET_PARAM: Sig = sig(
    "Message.set_param",
    &[
        "self", "param", "value", "header", "requote", "charset", "language", "replace",
    ],
    5,
);
const DEL_PARAM: Sig = sig(
    "Message.del_param",
    &["self", "param", "header", "requote"],
    2,
);
const SET_TYPE: Sig = sig(
    "Message.set_type",
    &["self", "type", "header", "requote"],
    2,
);
const GET_FILENAME: Sig = sig("Message.get_filename", &["self", "failobj"], 1);
const GET_BOUNDARY: Sig = sig("Message.get_boundary", &["self", "failobj"], 1);
const SET_BOUNDARY: Sig = sig("Message.set_boundary", &["self", "boundary"], 0);
const GET_CONTENT_CHARSET: Sig = sig("Message.get_content_charset", &["self", "failobj"], 1);
const GET_CHARSETS: Sig = sig("Message.get_charsets", &["self", "failobj"], 1);
const GET_CONTENT_DISPOSITION: Sig = sig("Message.get_content_disposition", &["self"], 0);
const WALK: Sig = sig("Message.walk", &["self"], 0);

/// `self` of a method that takes no other argument.
fn receiver(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(bind(sig, args)?.req(0))
}

// ---------------------------------------------------------------------------
// Header list helpers
// ---------------------------------------------------------------------------

/// The items of `self._headers` for a `for k, v in self._headers:` loop.
fn headers(interp: &mut Interpreter, this: &Value) -> Result<Vec<Value>> {
    let list = attr(interp, this, "_headers")?;
    items_of(interp, &list)
}

/// `self.policy.<name>(*args)`.
fn policy_call(
    interp: &mut Interpreter,
    this: &Value,
    name: &'static str,
    args: &[Value],
) -> Result<Value> {
    let policy = attr(interp, this, "policy")?;
    method(interp, &policy, name, args)
}

/// `name.lower() == 'content-type'`-style test of a header argument.
fn lower_is(interp: &mut Interpreter, value: &Value, expected: &str) -> Result<bool> {
    let lowered = lower_value(interp, value)?;
    eq(interp, &lowered, &s(expected))
}

// ---------------------------------------------------------------------------
// Construction and serialization
// ---------------------------------------------------------------------------

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&INIT, args)?;
    let this = b.req(0);
    // The default is the `compat32` object of the definition time.
    let generation = generation()?;
    let policy = b.or(1, || generation.compat32.clone());
    set_attr(interp, &this, "policy", policy)?;
    set_attr(interp, &this, "_headers", Value::list(Vec::new()))?;
    set_attr(interp, &this, "_unixfrom", Value::none())?;
    set_attr(interp, &this, "_payload", Value::none())?;
    set_attr(interp, &this, "_charset", Value::none())?;
    // Defaults for multipart messages
    set_attr(interp, &this, "preamble", Value::none())?;
    set_attr(interp, &this, "epilogue", Value::none())?;
    set_attr(interp, &this, "defects", Value::list(Vec::new()))?;
    // Default content type
    set_attr(interp, &this, "_default_type", s("text/plain"))?;
    Ok(Value::none())
}

pub(super) fn dunder_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&STR, args)?;
    method(interp, &this, "as_string", &[])
}

/// `Message.as_string(self, unixfrom=False, maxheaderlen=0, policy=None)`
/// once its arguments are bound.
pub(super) fn as_string_impl(
    interp: &mut Interpreter,
    this: &Value,
    unixfrom: Value,
    maxheaderlen: Value,
    policy: Value,
) -> Result<Value> {
    let generator_module = interp.load_module("email.generator")?;
    let generator_class = interp.get_attr(&generator_module, "Generator")?;
    let policy = if policy.is_none() {
        attr(interp, this, "policy")?
    } else {
        policy
    };
    let string_io = global("StringIO")?;
    let fp = call(interp, string_io, &[])?;
    let g = call_kw(
        interp,
        generator_class,
        std::slice::from_ref(&fp),
        &[
            ("mangle_from_", Value::bool_(false)),
            ("maxheaderlen", maxheaderlen),
            ("policy", policy),
        ],
    )?;
    let flatten = attr(interp, &g, "flatten")?;
    call_kw(
        interp,
        flatten,
        std::slice::from_ref(this),
        &[("unixfrom", unixfrom)],
    )?;
    method(interp, &fp, "getvalue", &[])
}

pub(super) fn as_string(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AS_STRING, args)?;
    let this = b.req(0);
    let unixfrom = b.or(1, || Value::bool_(false));
    let maxheaderlen = b.or(2, || Value::int(0));
    let policy = b.or_none(3);
    as_string_impl(interp, &this, unixfrom, maxheaderlen, policy)
}

pub(super) fn dunder_bytes(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&BYTES, args)?;
    method(interp, &this, "as_bytes", &[])
}

pub(super) fn as_bytes(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AS_BYTES, args)?;
    let this = b.req(0);
    let unixfrom = b.or(1, || Value::bool_(false));
    let policy = b.or_none(2);
    let generator_module = interp.load_module("email.generator")?;
    let generator_class = interp.get_attr(&generator_module, "BytesGenerator")?;
    let policy = if policy.is_none() {
        attr(interp, &this, "policy")?
    } else {
        policy
    };
    let bytes_io = global("BytesIO")?;
    let fp = call(interp, bytes_io, &[])?;
    let g = call_kw(
        interp,
        generator_class,
        std::slice::from_ref(&fp),
        &[("mangle_from_", Value::bool_(false)), ("policy", policy)],
    )?;
    let flatten = attr(interp, &g, "flatten")?;
    call_kw(
        interp,
        flatten,
        std::slice::from_ref(&this),
        &[("unixfrom", unixfrom)],
    )?;
    method(interp, &fp, "getvalue", &[])
}

pub(super) fn is_multipart(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&IS_MULTIPART, args)?;
    let payload = attr(interp, &this, "_payload")?;
    Ok(Value::bool_(super::support::is_list(&payload)))
}

pub(super) fn set_unixfrom(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_UNIXFROM, args)?;
    let this = b.req(0);
    set_attr(interp, &this, "_unixfrom", b.req(1))?;
    Ok(Value::none())
}

pub(super) fn get_unixfrom(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&GET_UNIXFROM, args)?;
    attr(interp, &this, "_unixfrom")
}

pub(super) fn attach(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ATTACH, args)?;
    let this = b.req(0);
    let payload = b.req(1);
    let current = attr(interp, &this, "_payload")?;
    if current.is_none() {
        set_attr(interp, &this, "_payload", Value::list(vec![payload]))?;
        return Ok(Value::none());
    }
    let appended = super::support::try_except(interp, "AttributeError", |interp| {
        append(interp, &current, payload)
    })?;
    if appended.is_err() {
        return Err(raise_builtin(
            interp,
            "TypeError",
            &[s(
                "Attach is not valid on a message with a non-multipart payload",
            )],
        ));
    }
    Ok(Value::none())
}

pub(super) fn get_charset(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&GET_CHARSET, args)?;
    attr(interp, &this, "_charset")
}

// ---------------------------------------------------------------------------
// MAPPING INTERFACE (partial)
// ---------------------------------------------------------------------------

pub(super) fn dunder_len(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&LEN, args)?;
    let list = attr(interp, &this, "_headers")?;
    Ok(Value::int(length(interp, &list)?))
}

pub(super) fn dunder_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GETITEM, args)?;
    let this = b.req(0);
    let name = b.req(1);
    method(interp, &this, "get", &[name])
}

pub(super) fn dunder_setitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SETITEM, args)?;
    let this = b.req(0);
    let name = b.req(1);
    let val = b.req(2);
    let max_count = policy_call(
        interp,
        &this,
        "header_max_count",
        std::slice::from_ref(&name),
    )?;
    if truthy(interp, &max_count)? {
        let lname = lower_value(interp, &name)?;
        let mut found: i64 = 0;
        for item in headers(interp, &this)? {
            let (k, _v) = pair(interp, &item)?;
            if name_matches(interp, &k, &lname)? {
                found += 1;
                let reached = match max_count.as_int() {
                    Some(limit) => found >= limit,
                    None => test(interp, &Value::int(found), BinaryOp::Ge, &max_count)?,
                };
                if reached {
                    let message = method(
                        interp,
                        &s("There may be at most {} {} headers in a message"),
                        "format",
                        &[max_count.clone(), name.clone()],
                    )?;
                    return Err(raise_builtin(interp, "ValueError", &[message]));
                }
            }
        }
    }
    let stored = policy_call(interp, &this, "header_store_parse", &[name, val])?;
    let list = attr(interp, &this, "_headers")?;
    append(interp, &list, stored)?;
    Ok(Value::none())
}

pub(super) fn dunder_delitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&DELITEM, args)?;
    let this = b.req(0);
    let name = lower_value(interp, &b.req(1))?;
    let mut newheaders = Vec::new();
    for item in headers(interp, &this)? {
        let (k, v) = pair(interp, &item)?;
        if !name_matches(interp, &k, &name)? {
            newheaders.push(tuple(vec![k, v]));
        }
    }
    set_attr(interp, &this, "_headers", Value::list(newheaders))?;
    Ok(Value::none())
}

pub(super) fn dunder_contains(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&CONTAINS, args)?;
    let this = b.req(0);
    let name_lower = lower_value(interp, &b.req(1))?;
    for item in headers(interp, &this)? {
        let (k, _v) = pair(interp, &item)?;
        if name_matches(interp, &k, &name_lower)? {
            return Ok(Value::bool_(true));
        }
    }
    Ok(Value::bool_(false))
}

/// `for field, value in self._headers: yield field`.
enum HeaderNames {
    Start(Value),
    Running(PyIter),
}

impl GenBody for HeaderNames {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Self::Start(this) = self {
            let list = attr(interp, this, "_headers")?;
            *self = Self::Running(PyIter::new(interp, &list)?);
        }
        let Self::Running(iter) = self else {
            return Ok(None);
        };
        match iter.next(interp)? {
            Some(item) => Ok(Some(pair(interp, &item)?.0)),
            None => Ok(None),
        }
    }
}

pub(super) fn dunder_iter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&ITER, args)?;
    Ok(generator(HeaderNames::Start(this)))
}

pub(super) fn keys(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&KEYS, args)?;
    let mut out = Vec::new();
    for item in headers(interp, &this)? {
        out.push(pair(interp, &item)?.0);
    }
    Ok(Value::list(out))
}

pub(super) fn values(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&VALUES, args)?;
    let mut out = Vec::new();
    for item in headers(interp, &this)? {
        let (k, v) = pair(interp, &item)?;
        out.push(policy_call(interp, &this, "header_fetch_parse", &[k, v])?);
    }
    Ok(Value::list(out))
}

pub(super) fn items(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&ITEMS, args)?;
    let mut out = Vec::new();
    for item in headers(interp, &this)? {
        let (k, v) = pair(interp, &item)?;
        let fetched = policy_call(interp, &this, "header_fetch_parse", &[k.clone(), v])?;
        out.push(tuple(vec![k, fetched]));
    }
    Ok(Value::list(out))
}

/// `Message.get(self, name, failobj)` once its arguments are bound.
fn get_impl(interp: &mut Interpreter, this: &Value, name: &Value, failobj: Value) -> Result<Value> {
    let name = lower_value(interp, name)?;
    for item in headers(interp, this)? {
        let (k, v) = pair(interp, &item)?;
        if name_matches(interp, &k, &name)? {
            return policy_call(interp, this, "header_fetch_parse", &[k, v]);
        }
    }
    Ok(failobj)
}

pub(super) fn get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET, args)?;
    let this = b.req(0);
    let name = b.req(1);
    let failobj = b.or_none(2);
    get_impl(interp, &this, &name, failobj)
}

pub(super) fn set_raw(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_RAW, args)?;
    let this = b.req(0);
    let name = b.req(1);
    let value = b.req(2);
    let list = attr(interp, &this, "_headers")?;
    append(interp, &list, tuple(vec![name, value]))?;
    Ok(Value::none())
}

pub(super) fn raw_items(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&RAW_ITEMS, args)?;
    let list = attr(interp, &this, "_headers")?;
    let copy = method(interp, &list, "copy", &[])?;
    crate::interpreter::make_iterator(interp, &copy)
}

pub(super) fn get_all(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_ALL, args)?;
    let this = b.req(0);
    let name = b.req(1);
    let failobj = b.or_none(2);
    let name = lower_value(interp, &name)?;
    let mut values = Vec::new();
    for item in headers(interp, &this)? {
        let (k, v) = pair(interp, &item)?;
        if name_matches(interp, &k, &name)? {
            values.push(policy_call(interp, &this, "header_fetch_parse", &[k, v])?);
        }
    }
    if values.is_empty() {
        return Ok(failobj);
    }
    Ok(Value::list(values))
}

pub(super) fn add_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ADD_HEADER, args)?;
    let this = b.req(0);
    let name = b.req(1);
    let value = b.req(2);
    let params = std::mem::take(&mut b.var_kw);
    let mut parts = Vec::with_capacity(params.len() + 1);
    for (k, v) in params {
        let key = Value::string(k.replace('_', "-"));
        if v.is_none() {
            parts.push(key);
        } else {
            parts.push(formatparam(interp, &key, &v, &Value::bool_(true))?);
        }
    }
    if !value.is_none() {
        parts.insert(0, value);
    }
    let joined = join(interp, SEMISPACE, &parts)?;
    setitem(interp, &this, &name, joined)?;
    Ok(Value::none())
}

pub(super) fn replace_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&REPLACE_HEADER, args)?;
    let this = b.req(0);
    let name = lower_value(interp, &b.req(1))?;
    let value = b.req(2);
    let list = attr(interp, &this, "_headers")?;
    for (i, item) in items_of(interp, &list)?.into_iter().enumerate() {
        let (k, _v) = pair(interp, &item)?;
        if name_matches(interp, &k, &name)? {
            let stored = policy_call(interp, &this, "header_store_parse", &[k, value])?;
            let index = Value::int(i64::try_from(i).unwrap_or(i64::MAX));
            setitem(interp, &list, &index, stored)?;
            return Ok(Value::none());
        }
    }
    Err(raise_builtin(interp, "KeyError", &[name]))
}

// ---------------------------------------------------------------------------
// Content-Type helpers
// ---------------------------------------------------------------------------

/// `self.get_content_type()` as text.
fn content_type_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    method(interp, this, "get_content_type", &[])
}

pub(super) fn get_content_type(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(&GET_CONTENT_TYPE, args)?;
    let missing = generation()?.missing.clone();
    let value = method(interp, &this, "get", &[s("content-type"), missing.clone()])?;
    if value.is_identical_to(&missing) {
        // This should have no parameters
        return method(interp, &this, "get_default_type", &[]);
    }
    let ctype = splitparam_head_lower(interp, &value)?;
    // RFC 2045, section 5.2 says if its invalid, use text/plain
    if ctype.matches('/').count() != 1 {
        return Ok(s("text/plain"));
    }
    Ok(Value::string(ctype))
}

/// `ctype.split('/')[index]`.
fn ctype_part(interp: &mut Interpreter, ctype: &Value, index: i64) -> Result<Value> {
    let parts = if let Some(text) = ctype.as_str() {
        Value::list(text.split('/').map(Value::string).collect())
    } else {
        method(interp, ctype, "split", &[s("/")])?
    };
    super::support::getitem(interp, &parts, &Value::int(index))
}

pub(super) fn get_content_maintype(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(&GET_CONTENT_MAINTYPE, args)?;
    let ctype = content_type_of(interp, &this)?;
    ctype_part(interp, &ctype, 0)
}

pub(super) fn get_content_subtype(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(&GET_CONTENT_SUBTYPE, args)?;
    let ctype = content_type_of(interp, &this)?;
    ctype_part(interp, &ctype, 1)
}

pub(super) fn get_default_type(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(&GET_DEFAULT_TYPE, args)?;
    attr(interp, &this, "_default_type")
}

pub(super) fn set_default_type(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SET_DEFAULT_TYPE, args)?;
    let this = b.req(0);
    set_attr(interp, &this, "_default_type", b.req(1))?;
    Ok(Value::none())
}

/// `Message._get_params_preserve(self, failobj, header)`.
pub(super) fn get_params_preserve(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&GET_PARAMS_PRESERVE, args)?;
    let this = b.req(0);
    let failobj = b.req(1);
    let header = b.req(2);
    // Like get_params() but preserves the quoting of values.  BAW:
    // should this be part of the public interface?
    let missing = generation()?.missing.clone();
    let value = method(interp, &this, "get", &[header, missing.clone()])?;
    if value.is_identical_to(&missing) {
        return Ok(failobj);
    }
    let mut params = Vec::new();
    for p in parseparam(interp, &value)? {
        let (name, val) = match p.split_once('=') {
            Some((name, val)) => (py_strip(name).to_string(), py_strip(val).to_string()),
            // Must have been a bare attribute
            None => (py_strip(&p).to_string(), String::new()),
        };
        params.push(tuple(vec![Value::string(name), Value::string(val)]));
    }
    call_global_attr(interp, "utils", "decode_params", &[Value::list(params)])
}

pub(super) fn get_params(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_PARAMS, args)?;
    let this = b.req(0);
    let failobj = b.or_none(1);
    let header = b.or(2, || s("content-type"));
    let unquote = b.or(3, || Value::bool_(true));
    let missing = generation()?.missing.clone();
    let params = method(
        interp,
        &this,
        "_get_params_preserve",
        &[missing.clone(), header],
    )?;
    if params.is_identical_to(&missing) {
        return Ok(failobj);
    }
    if truthy(interp, &unquote)? {
        let mut out = Vec::new();
        for item in items_of(interp, &params)? {
            let (k, v) = pair(interp, &item)?;
            out.push(tuple(vec![k, unquotevalue(interp, &v)?]));
        }
        return Ok(Value::list(out));
    }
    Ok(params)
}

/// `Message.get_param(self, param, failobj, header, unquote)` once its
/// arguments are bound.
fn get_param_impl(
    interp: &mut Interpreter,
    this: &Value,
    param: &Value,
    failobj: Value,
    header: Value,
    unquote: &Value,
) -> Result<Value> {
    if !contains(interp, this, &header)? {
        return Ok(failobj);
    }
    let params = method(
        interp,
        this,
        "_get_params_preserve",
        &[failobj.clone(), header],
    )?;
    let mut wanted: Option<Value> = None;
    for item in items_of(interp, &params)? {
        let (k, v) = pair(interp, &item)?;
        let k_lower = lower_value(interp, &k)?;
        let wanted = match &wanted {
            Some(value) => value.clone(),
            None => {
                let value = lower_value(interp, param)?;
                wanted = Some(value.clone());
                value
            }
        };
        if eq(interp, &k_lower, &wanted)? {
            if truthy(interp, unquote)? {
                return unquotevalue(interp, &v);
            }
            return Ok(v);
        }
    }
    Ok(failobj)
}

pub(super) fn get_param(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_PARAM, args)?;
    let this = b.req(0);
    let param = b.req(1);
    let failobj = b.or_none(2);
    let header = b.or(3, || s("content-type"));
    let unquote = b.or(4, || Value::bool_(true));
    get_param_impl(interp, &this, &param, failobj, header, &unquote)
}

/// `SEMISPACE.join([a, b])`.
fn semijoin(interp: &mut Interpreter, a: Value, b: Value) -> Result<Value> {
    join(interp, SEMISPACE, &[a, b])
}

pub(super) fn set_param(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_PARAM, args)?;
    let this = b.req(0);
    let param = b.req(1);
    let mut value = b.req(2);
    let header = b.or(3, || s("Content-Type"));
    let requote = b.or(4, || Value::bool_(true));
    let charset = b.or_none(5);
    let language = b.or(6, || s(""));
    let replace = b.or(7, || Value::bool_(false));
    if !super::support::is_tuple(&value) && truthy(interp, &charset)? {
        value = tuple(vec![charset, language, value]);
    }

    let mut ctype =
        if !contains(interp, &this, &header)? && lower_is(interp, &header, "content-type")? {
            s("text/plain")
        } else {
            method(interp, &this, "get", std::slice::from_ref(&header))?
        };
    let get_param = attr(interp, &this, "get_param")?;
    let existing = call_kw(
        interp,
        get_param,
        std::slice::from_ref(&param),
        &[("header", header.clone())],
    )?;
    if !truthy(interp, &existing)? {
        if !truthy(interp, &ctype)? {
            ctype = formatparam(interp, &param, &value, &requote)?;
        } else {
            let formatted = formatparam(interp, &param, &value, &requote)?;
            ctype = semijoin(interp, ctype, formatted)?;
        }
    } else {
        ctype = s("");
        let get_params = attr(interp, &this, "get_params")?;
        let params = call_kw(
            interp,
            get_params,
            &[],
            &[("header", header.clone()), ("unquote", requote.clone())],
        )?;
        let param_lower = lower_value(interp, &param)?;
        for item in items_of(interp, &params)? {
            let (old_param, old_value) = pair(interp, &item)?;
            let append_param = if name_matches(interp, &old_param, &param_lower)? {
                formatparam(interp, &param, &value, &requote)?
            } else {
                formatparam(interp, &old_param, &old_value, &requote)?
            };
            if !truthy(interp, &ctype)? {
                ctype = append_param;
            } else {
                ctype = semijoin(interp, ctype, append_param)?;
            }
        }
    }
    let current = method(interp, &this, "get", std::slice::from_ref(&header))?;
    if test(interp, &ctype, BinaryOp::Ne, &current)? {
        if truthy(interp, &replace)? {
            method(interp, &this, "replace_header", &[header, ctype])?;
        } else {
            delitem(interp, &this, &header)?;
            setitem(interp, &this, &header, ctype)?;
        }
    }
    Ok(Value::none())
}

pub(super) fn del_param(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&DEL_PARAM, args)?;
    let this = b.req(0);
    let param = b.req(1);
    let header = b.or(2, || s("content-type"));
    let requote = b.or(3, || Value::bool_(true));
    if !contains(interp, &this, &header)? {
        return Ok(Value::none());
    }
    let mut new_ctype = s("");
    let get_params = attr(interp, &this, "get_params")?;
    let params = call_kw(
        interp,
        get_params,
        &[],
        &[("header", header.clone()), ("unquote", requote.clone())],
    )?;
    let param_lower = lower_value(interp, &param)?;
    for item in items_of(interp, &params)? {
        let (p, v) = pair(interp, &item)?;
        if !name_matches(interp, &p, &param_lower)? {
            let formatted = formatparam(interp, &p, &v, &requote)?;
            if !truthy(interp, &new_ctype)? {
                new_ctype = formatted;
            } else {
                new_ctype = semijoin(interp, new_ctype, formatted)?;
            }
        }
    }
    let current = method(interp, &this, "get", std::slice::from_ref(&header))?;
    if test(interp, &new_ctype, BinaryOp::Ne, &current)? {
        delitem(interp, &this, &header)?;
        setitem(interp, &this, &header, new_ctype)?;
    }
    Ok(Value::none())
}

pub(super) fn set_type(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_TYPE, args)?;
    let this = b.req(0);
    let ctype = b.req(1);
    let header = b.or(2, || s("Content-Type"));
    let requote = b.or(3, || Value::bool_(true));
    // BAW: should we be strict?
    let slashes = method(interp, &ctype, "count", &[s("/")])?;
    if !eq(interp, &slashes, &Value::int(1))? {
        return Err(raise_builtin(interp, "ValueError", &[]));
    }
    // Set the Content-Type, you get a MIME-Version
    if lower_is(interp, &header, "content-type")? {
        delitem(interp, &this, &s("mime-version"))?;
        setitem(interp, &this, &s("MIME-Version"), s("1.0"))?;
    }
    if !contains(interp, &this, &header)? {
        setitem(interp, &this, &header, ctype)?;
        return Ok(Value::none());
    }
    let get_params = attr(interp, &this, "get_params")?;
    let params = call_kw(
        interp,
        get_params,
        &[],
        &[("header", header.clone()), ("unquote", requote.clone())],
    )?;
    delitem(interp, &this, &header)?;
    setitem(interp, &this, &header, ctype)?;
    // Skip the first param; it's the old type.
    let rest =
        crate::builtin_modules::email_parseaddr::support::slice(interp, &params, Some(1), None)?;
    for item in items_of(interp, &rest)? {
        let (p, v) = pair(interp, &item)?;
        method(
            interp,
            &this,
            "set_param",
            &[p, v, header.clone(), requote.clone()],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn get_filename(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_FILENAME, args)?;
    let this = b.req(0);
    let failobj = b.or_none(1);
    let missing = generation()?.missing.clone();
    let mut filename = method(
        interp,
        &this,
        "get_param",
        &[s("filename"), missing.clone(), s("content-disposition")],
    )?;
    if filename.is_identical_to(&missing) {
        filename = method(
            interp,
            &this,
            "get_param",
            &[s("name"), missing.clone(), s("content-type")],
        )?;
    }
    if filename.is_identical_to(&missing) {
        return Ok(failobj);
    }
    let collapsed = call_global_attr(interp, "utils", "collapse_rfc2231_value", &[filename])?;
    if let Some(text) = collapsed.as_str() {
        return Ok(Value::string(py_strip(text)));
    }
    method(interp, &collapsed, "strip", &[])
}

pub(super) fn get_boundary(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_BOUNDARY, args)?;
    let this = b.req(0);
    let failobj = b.or_none(1);
    let missing = generation()?.missing.clone();
    let boundary = method(
        interp,
        &this,
        "get_param",
        &[s("boundary"), missing.clone()],
    )?;
    if boundary.is_identical_to(&missing) {
        return Ok(failobj);
    }
    // RFC 2046 says that boundaries may begin but not end in w/s
    let collapsed = call_global_attr(interp, "utils", "collapse_rfc2231_value", &[boundary])?;
    if let Some(text) = collapsed.as_str() {
        return Ok(Value::string(py_rstrip(text)));
    }
    method(interp, &collapsed, "rstrip", &[])
}

pub(super) fn set_boundary(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_BOUNDARY, args)?;
    let this = b.req(0);
    let boundary = b.req(1);
    let missing = generation()?.missing.clone();
    let params = method(
        interp,
        &this,
        "_get_params_preserve",
        &[missing.clone(), s("content-type")],
    )?;
    if params.is_identical_to(&missing) {
        // There was no Content-Type header, and we don't know what type
        // to set it to, so raise an exception.
        return Err(raise_email_error(
            interp,
            "HeaderParseError",
            &[s("No Content-Type header found")],
        ));
    }
    let quoted = format_strs(interp, "\"%s\"", vec![boundary])?;
    let mut newparams: Vec<(Value, Value)> = Vec::new();
    let mut foundp = false;
    for item in items_of(interp, &params)? {
        let (pk, pv) = pair(interp, &item)?;
        if lower_is(interp, &pk, "boundary")? {
            newparams.push((s("boundary"), quoted.clone()));
            foundp = true;
        } else {
            newparams.push((pk, pv));
        }
    }
    if !foundp {
        // The original Content-Type header had no boundary attribute.
        // Tack one on the end.  BAW: should we raise an exception
        // instead???
        newparams.push((s("boundary"), quoted.clone()));
    }
    // Replace the existing Content-Type header with the new value
    let mut newheaders = Vec::new();
    for item in headers(interp, &this)? {
        let (h, v) = pair(interp, &item)?;
        if lower_is(interp, &h, "content-type")? {
            let mut parts = Vec::with_capacity(newparams.len());
            for (k, v) in &newparams {
                if eq(interp, v, &s(""))? {
                    parts.push(k.clone());
                } else {
                    parts.push(format_strs(interp, "%s=%s", vec![k.clone(), v.clone()])?);
                }
            }
            let val = join(interp, SEMISPACE, &parts)?;
            newheaders.push(policy_call(interp, &this, "header_store_parse", &[h, val])?);
        } else {
            newheaders.push(tuple(vec![h, v]));
        }
    }
    set_attr(interp, &this, "_headers", Value::list(newheaders))?;
    Ok(Value::none())
}

pub(super) fn get_content_charset(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&GET_CONTENT_CHARSET, args)?;
    let this = b.req(0);
    let failobj = b.or_none(1);
    let missing = generation()?.missing.clone();
    let mut charset = method(interp, &this, "get_param", &[s("charset"), missing.clone()])?;
    if charset.is_identical_to(&missing) {
        return Ok(failobj);
    }
    if super::support::is_tuple(&charset) {
        // RFC 2231 encoded, so decode it, and it better end up as ascii.
        let first = super::support::getitem(interp, &charset, &Value::int(0))?;
        let pcharset = if truthy(interp, &first)? {
            first
        } else {
            s("us-ascii")
        };
        let original = charset.clone();
        let decoded = super::support::try_except(interp, "LookupError", |interp| {
            super::support::try_except(interp, "UnicodeError", |interp| {
                // LookupError will be raised if the charset isn't known to
                // Python.  UnicodeError will be raised if the encoded text
                // contains a character not in the charset.
                let text = super::support::getitem(interp, &original, &Value::int(2))?;
                let as_bytes = method(interp, &text, "encode", &[s("raw-unicode-escape")])?;
                crate::builtin_modules::email_parseaddr::support::call_builtin(
                    interp,
                    "str",
                    &[as_bytes, pcharset.clone()],
                )
            })
        })?;
        charset = match decoded {
            Ok(Ok(text)) => text,
            _ => super::support::getitem(interp, &original, &Value::int(2))?,
        };
    }
    // charset characters must be in us-ascii range
    if let Some(text) = charset.as_str() {
        if !text.is_ascii() {
            return Ok(failobj);
        }
        return Ok(Value::string(text.to_ascii_lowercase()));
    }
    let encoded = super::support::try_except(interp, "UnicodeError", |interp| {
        method(interp, &charset, "encode", &[s("us-ascii")])
    })?;
    if encoded.is_err() {
        return Ok(failobj);
    }
    // RFC 2046, $4.1.2 says charsets are not case sensitive
    method(interp, &charset, "lower", &[])
}

pub(super) fn get_charsets(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_CHARSETS, args)?;
    let this = b.req(0);
    let failobj = b.or_none(1);
    let parts = method(interp, &this, "walk", &[])?;
    let iter = PyIter::new(interp, &parts)?;
    let mut out = Vec::new();
    while let Some(part) = iter.next(interp)? {
        out.push(method(
            interp,
            &part,
            "get_content_charset",
            std::slice::from_ref(&failobj),
        )?);
    }
    Ok(Value::list(out))
}

pub(super) fn get_content_disposition(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(&GET_CONTENT_DISPOSITION, args)?;
    let value = method(interp, &this, "get", &[s("content-disposition")])?;
    if value.is_none() {
        return Ok(Value::none());
    }
    let c_d = splitparam_head_lower(interp, &value)?;
    Ok(Value::string(c_d))
}

/// `walk()` (`email.iterators.walk`): `yield self`, then, for a multipart,
/// `yield from subpart.walk()` for every subpart.
enum Walk {
    /// Not started.
    Start(Value),
    /// Suspended at `yield self`.
    AfterSelf(Value),
    /// In the `for subpart in self.get_payload()` loop.
    Parts { parts: PyIter, sub: Option<PyIter> },
}

impl GenBody for Walk {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        loop {
            match self {
                Self::Start(this) => {
                    let this = this.clone();
                    *self = Self::AfterSelf(this.clone());
                    return Ok(Some(this));
                }
                Self::AfterSelf(this) => {
                    let this = this.clone();
                    let multipart = method(interp, &this, "is_multipart", &[])?;
                    if !truthy(interp, &multipart)? {
                        return Ok(None);
                    }
                    let payload = method(interp, &this, "get_payload", &[])?;
                    *self = Self::Parts {
                        parts: PyIter::new(interp, &payload)?,
                        sub: None,
                    };
                }
                Self::Parts { parts, sub } => {
                    if let Some(value) = drive(interp, sub)? {
                        return Ok(Some(value));
                    }
                    let Some(subpart) = parts.next(interp)? else {
                        return Ok(None);
                    };
                    let walker = method(interp, &subpart, "walk", &[])?;
                    *sub = Some(PyIter::new(interp, &walker)?);
                }
            }
        }
    }

    fn delegate(&mut self) -> Option<&mut Option<PyIter>> {
        match self {
            Self::Parts { sub, .. } => Some(sub),
            _ => None,
        }
    }
}

pub(super) fn walk(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(&WALK, args)?;
    Ok(generator(Walk::Start(this)))
}
