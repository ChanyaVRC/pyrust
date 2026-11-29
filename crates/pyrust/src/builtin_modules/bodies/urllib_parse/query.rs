//! Query strings: `parse_qs`, `parse_qsl` and `urlencode`.

use crate::builtin_modules::json::args::Sig;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value, ValueKind};

use super::coerce::{decode_data, encode_text};
use super::quote::{quote, quote_plus, unquote_plus, unquote_to_bytes};
use super::support::{
    add, bind_args, bytes_like_of, bytes_of, call, call_builtin, call_global, is_bytes, is_native,
    is_str, is_tuple, join, less, method, raise_from, repr_of, str_of, str_value, text_of, truthy,
    try_except, type_error, unpack, value_error,
};

const QS_PARAMS: &[&str] = &[
    "qs",
    "keep_blank_values",
    "strict_parsing",
    "encoding",
    "errors",
    "max_num_fields",
    "separator",
];
const PARSE_QS: Sig = Sig {
    qualname: "parse_qs",
    params: QS_PARAMS,
    defaults: 6,
    kwonly: &[],
    var_kw: false,
};
const PARSE_QSL: Sig = Sig {
    qualname: "parse_qsl",
    params: QS_PARAMS,
    defaults: 6,
    kwonly: &[],
    var_kw: false,
};
const URLENCODE: Sig = Sig {
    qualname: "urlencode",
    params: &["query", "doseq", "safe", "encoding", "errors", "quote_via"],
    defaults: 5,
    kwonly: &[],
    var_kw: false,
};

/// The bound arguments of `parse_qs` / `parse_qsl`.
struct QsArgs {
    qs: Value,
    keep_blank_values: Value,
    strict_parsing: Value,
    encoding: Value,
    errors: Value,
    max_num_fields: Value,
    separator: Value,
}

fn bind_qs(sig: &Sig, args: &[ExpandedCallArg]) -> Result<QsArgs> {
    let mut b = bind_args(sig, args)?;
    Ok(QsArgs {
        qs: b.take_or_none(0),
        keep_blank_values: b.take_or(1, || Value::bool_(false)),
        strict_parsing: b.take_or(2, || Value::bool_(false)),
        encoding: b.take_or(3, || Value::string("utf-8")),
        errors: b.take_or(4, || Value::string("replace")),
        max_num_fields: b.take_or_none(5),
        separator: b.take_or(6, || Value::string("&")),
    })
}

/// A truth value evaluated once, when the source first needs it.
struct LazyTruth {
    value: Value,
    known: Option<bool>,
}

impl LazyTruth {
    fn new(value: Value) -> Self {
        Self { value, known: None }
    }

    fn get(&mut self, interp: &mut Interpreter) -> Result<bool> {
        if let Some(known) = self.known {
            return Ok(known);
        }
        let known = truthy(interp, &self.value)?;
        self.known = Some(known);
        Ok(known)
    }
}

// ---------------------------------------------------------------------------
// parse_qs
// ---------------------------------------------------------------------------

/// `parse_qs(qs, keep_blank_values=False, strict_parsing=False,
/// encoding='utf-8', errors='replace', max_num_fields=None, separator='&')`.
pub(super) fn parse_qs_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let a = bind_qs(&PARSE_QS, args)?;
    let pos = [
        a.qs.clone(),
        a.keep_blank_values.clone(),
        a.strict_parsing.clone(),
    ];
    let kw = [
        ("encoding", a.encoding.clone()),
        ("errors", a.errors.clone()),
        ("max_num_fields", a.max_num_fields.clone()),
        ("separator", a.separator.clone()),
    ];
    let pairs = call_global(interp, "parse_qsl", &pos, &kw, |interp| {
        parse_qsl(interp, a)
    })?;
    let pairs = match pairs.kind() {
        ValueKind::List(items) => items.to_vec(),
        _ => interp.collect_iterable(&pairs)?,
    };
    let parsed = Value::dict(PyDict::default());
    for pair in pairs {
        let (name, value) = match pair.kind() {
            ValueKind::Tuple(items) if items.len() == 2 => (items[0].clone(), items[1].clone()),
            _ => {
                let items = unpack(interp, &pair, 2)?;
                (items[0].clone(), items[1].clone())
            }
        };
        match interp.dict_lookup_value(&parsed, &name)? {
            Some((_, values)) if matches!(values.kind(), ValueKind::List(_)) => {
                values.list_push(value)?;
            }
            Some((_, values)) => {
                method(interp, &values, "append", &[value])?;
            }
            None => interp.dict_set_value(&parsed, name, Value::list(vec![value]))?,
        }
    }
    Ok(parsed)
}

// ---------------------------------------------------------------------------
// parse_qsl
// ---------------------------------------------------------------------------

/// `parse_qsl(...)`, same signature as `parse_qs`.
pub(super) fn parse_qsl_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let a = bind_qs(&PARSE_QSL, args)?;
    parse_qsl(interp, a)
}

fn parse_qsl(interp: &mut Interpreter, a: QsArgs) -> Result<Value> {
    let separator_ok =
        truthy(interp, &a.separator)? && (is_str(&a.separator) || is_bytes(&a.separator));
    if !separator_ok {
        return Err(value_error("Separator must be of type string or bytes."));
    }
    if let Some(qs) = text_of(&a.qs) {
        let separator = match text_of(&a.separator) {
            Some(sep) => sep,
            // str(separator, 'ascii')
            None => {
                let data = bytes_of(&a.separator).unwrap_or_default();
                let decoded = decode_data(&data, "ascii", "strict")?;
                text_of(&decoded).unwrap_or_default()
            }
        };
        return parse_text(interp, &qs, &separator, a);
    }
    if !truthy(interp, &a.qs)? {
        return Ok(Value::list(Vec::new()));
    }
    // Use memoryview() to reject integers and iterables, acceptable by the
    // bytes constructor.
    let qs = match bytes_like_of(&a.qs) {
        Some(data) => data,
        None => {
            let view = call_builtin(interp, "memoryview", std::slice::from_ref(&a.qs))?;
            let data = call_builtin(interp, "bytes", &[view])?;
            bytes_of(&data).unwrap_or_default()
        }
    };
    let separator = match text_of(&a.separator) {
        // bytes(separator, 'ascii')
        Some(sep) => {
            let encoded = encode_text(&sep, "ascii", "strict")?;
            bytes_of(&encoded).unwrap_or_default()
        }
        None => bytes_of(&a.separator).unwrap_or_default(),
    };
    parse_bytes(interp, &qs, &separator, a)
}

/// The `max_num_fields` check.
fn check_max_fields(
    interp: &mut Interpreter,
    max_num_fields: &Value,
    separators: usize,
) -> Result<()> {
    if max_num_fields.is_none() {
        return Ok(());
    }
    let num_fields = Value::int(1 + separators as i64);
    if less(interp, max_num_fields, &num_fields)? {
        return Err(value_error("Max number of fields exceeded"));
    }
    Ok(())
}

/// `parse_qsl` for a `str` query.
fn parse_text(interp: &mut Interpreter, qs: &str, separator: &str, a: QsArgs) -> Result<Value> {
    if qs.is_empty() {
        return Ok(Value::list(Vec::new()));
    }
    let data = qs.as_bytes();
    let sep = separator.as_bytes();
    check_max_fields(interp, &a.max_num_fields, super::support::count(data, sep))?;
    let mut strict = LazyTruth::new(a.strict_parsing);
    let mut keep_blank = LazyTruth::new(a.keep_blank_values);
    let mut out = Vec::new();
    for name_value in super::support::split_all(data, sep) {
        if !name_value.is_empty() || strict.get(interp)? {
            let (name, has_eq, value) = super::support::partition(name_value, b"=");
            if !has_eq && strict.get(interp)? {
                let shown = repr_of(interp, &str_value(name_value))?;
                return Err(value_error(format!("bad query field: {shown}")));
            }
            if !value.is_empty() || keep_blank.get(interp)? {
                let name = unquote_text(interp, str_value(name), &a.encoding, &a.errors)?;
                let value = unquote_text(interp, str_value(value), &a.encoding, &a.errors)?;
                out.push(Value::tuple(vec![name, value]));
            }
        }
    }
    Ok(Value::list(out))
}

/// `unquote_plus(s, encoding=encoding, errors=errors)` through the global.
fn unquote_text(
    interp: &mut Interpreter,
    s: Value,
    encoding: &Value,
    errors: &Value,
) -> Result<Value> {
    let pos = [s.clone()];
    let kw = [("encoding", encoding.clone()), ("errors", errors.clone())];
    call_global(interp, "unquote_plus", &pos, &kw, |interp| {
        unquote_plus(interp, &s, encoding.clone(), errors.clone())
    })
}

/// `parse_qsl` for a bytes query.
fn parse_bytes(interp: &mut Interpreter, qs: &[u8], sep: &[u8], a: QsArgs) -> Result<Value> {
    if qs.is_empty() {
        return Ok(Value::list(Vec::new()));
    }
    check_max_fields(interp, &a.max_num_fields, super::support::count(qs, sep))?;
    let mut strict = LazyTruth::new(a.strict_parsing);
    let mut keep_blank = LazyTruth::new(a.keep_blank_values);
    let mut out = Vec::new();
    for name_value in super::support::split_all(qs, sep) {
        if !name_value.is_empty() || strict.get(interp)? {
            let (name, has_eq, value) = super::support::partition(name_value, b"=");
            if !has_eq && strict.get(interp)? {
                let shown = repr_of(interp, &Value::bytes(name_value.to_vec()))?;
                return Err(value_error(format!("bad query field: {shown}")));
            }
            if !value.is_empty() || keep_blank.get(interp)? {
                let name = unquote_data(interp, name)?;
                let value = unquote_data(interp, value)?;
                out.push(Value::tuple(vec![name, value]));
            }
        }
    }
    Ok(Value::list(out))
}

/// `unquote_to_bytes(s.replace(b'+', b' '))` through the global.
fn unquote_data(interp: &mut Interpreter, s: &[u8]) -> Result<Value> {
    let replaced: Vec<u8> = s
        .iter()
        .map(|&b| if b == b'+' { b' ' } else { b })
        .collect();
    let value = Value::bytes(replaced);
    let pos = [value.clone()];
    call_global(interp, "unquote_to_bytes", &pos, &[], |interp| {
        unquote_to_bytes(interp, &value)
    })
}

// ---------------------------------------------------------------------------
// urlencode
// ---------------------------------------------------------------------------

/// `urlencode(query, doseq=False, safe='', encoding=None, errors=None,
/// quote_via=quote_plus)`.
pub(super) fn urlencode_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&URLENCODE, args)?;
    let query = b.take_or_none(0);
    let doseq = b.take_or(1, || Value::bool_(false));
    let safe = b.take_or(2, || Value::string(""));
    let encoding = b.take_or_none(3);
    let errors = b.take_or_none(4);
    let quote_via = b.take(5);
    let via = QuoteVia {
        callee: quote_via,
        safe,
        encoding,
        errors,
    };
    urlencode(interp, &query, &doseq, &via)
}

/// The `quote_via` callable with its `safe`, `encoding` and `errors`.
struct QuoteVia {
    /// `None` for the default (`quote_plus`, bound at definition time).
    callee: Option<Value>,
    safe: Value,
    encoding: Value,
    errors: Value,
}

impl QuoteVia {
    /// `quote_via(item, safe)` (`with_codec == false`) or
    /// `quote_via(item, safe, encoding, errors)`.
    fn call(&self, interp: &mut Interpreter, item: Value, with_codec: bool) -> Result<Value> {
        let (encoding, errors) = if with_codec {
            (self.encoding.clone(), self.errors.clone())
        } else {
            (Value::none(), Value::none())
        };
        let native_plus = match &self.callee {
            None => true,
            Some(callee) => is_native(callee, "urllib.parse.quote_plus"),
        };
        if native_plus {
            return quote_plus(interp, item, self.safe.clone(), encoding, errors);
        }
        let callee = self.callee.clone().unwrap_or_else(Value::none);
        if is_native(&callee, "urllib.parse.quote") {
            return quote(interp, item, self.safe.clone(), encoding, errors);
        }
        if with_codec {
            call(interp, callee, &[item, self.safe.clone(), encoding, errors])
        } else {
            call(interp, callee, &[item, self.safe.clone()])
        }
    }

    /// `quote_via(k, safe)` for bytes, `quote_via(str(k), safe, encoding,
    /// errors)` otherwise.
    fn call_str_or_bytes(&self, interp: &mut Interpreter, item: &Value) -> Result<Value> {
        if is_bytes(item) {
            self.call(interp, item.clone(), false)
        } else {
            let text = str_of(interp, item)?;
            self.call(interp, Value::string(text), true)
        }
    }
}

fn urlencode(
    interp: &mut Interpreter,
    query: &Value,
    doseq: &Value,
    via: &QuoteVia,
) -> Result<Value> {
    let items_method = try_except(interp, "AttributeError", |interp| {
        interp.get_attr(query, "items")
    })?;
    let query = match items_method {
        Ok(items) => call(interp, items, &[])?,
        Err(_) => {
            // It's a bother at times that strings and string-like objects
            // are sequences.
            let checked = try_except(interp, "TypeError", |interp| check_sequence(interp, query))?;
            if let Err(err) = checked {
                let error = type_error("not a valid non-string sequence or mapping object");
                return Err(raise_from(interp, error, err));
            }
            query.clone()
        }
    };
    let pairs = interp.collect_iterable(&query)?;
    let doseq = truthy(interp, doseq)?;
    let mut parts = Vec::new();
    let eq = Value::string("=");
    for pair in pairs {
        let kv = unpack(interp, &pair, 2)?;
        let (k, v) = (kv[0].clone(), kv[1].clone());
        let k = via.call_str_or_bytes(interp, &k)?;
        if !doseq {
            let v = via.call_str_or_bytes(interp, &v)?;
            parts.push(join_kv(interp, &k, &eq, &v)?);
            continue;
        }
        if is_bytes(&v) {
            let v = via.call(interp, v, false)?;
            parts.push(join_kv(interp, &k, &eq, &v)?);
        } else if is_str(&v) {
            let v = via.call(interp, v, true)?;
            parts.push(join_kv(interp, &k, &eq, &v)?);
        } else {
            let len = super::support::builtin(interp, "len")?;
            let sized = try_except(interp, "TypeError", |interp| {
                call(interp, len, std::slice::from_ref(&v))
            })?;
            match sized {
                // not a sequence
                Err(_) => {
                    let text = str_of(interp, &v)?;
                    let v = via.call(interp, Value::string(text), true)?;
                    parts.push(join_kv(interp, &k, &eq, &v)?);
                }
                // loop over the sequence
                Ok(_) => {
                    for elt in interp.collect_iterable(&v)? {
                        let elt = via.call_str_or_bytes(interp, &elt)?;
                        parts.push(join_kv(interp, &k, &eq, &elt)?);
                    }
                }
            }
        }
    }
    join(interp, "&", parts)
}

/// `if len(query) and not isinstance(query[0], tuple): raise TypeError`.
fn check_sequence(interp: &mut Interpreter, query: &Value) -> Result<()> {
    let length = call_builtin(interp, "len", std::slice::from_ref(query))?;
    if !truthy(interp, &length)? {
        return Ok(());
    }
    let first =
        crate::builtin_modules::operator::getitem_value(interp, query.clone(), Value::int(0))?;
    if !is_tuple(&first) {
        let error_class = super::support::builtin(interp, "TypeError")?;
        let error = call(interp, error_class, &[])?;
        return Err(crate::error::PyError::raised(error));
    }
    Ok(())
}

/// `k + '=' + v`.
fn join_kv(interp: &mut Interpreter, k: &Value, eq: &Value, v: &Value) -> Result<Value> {
    let head = add(interp, k, eq)?;
    add(interp, &head, v)
}
