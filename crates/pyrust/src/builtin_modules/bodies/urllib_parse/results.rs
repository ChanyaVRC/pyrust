//! The result mixins of `Lib/urllib/parse.py`: `_ResultMixinStr.encode`,
//! `_ResultMixinBytes.decode`, the `_NetlocResultMixin*` properties
//! (`username`, `password`, `hostname`, `port`, `_userinfo`, `_hostinfo`)
//! and the `geturl` methods of the six result classes.

use crate::builtin_modules::json::args::Sig;
use crate::builtin_modules::operator::getitem_value;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::coerce::{decode, encode};
use super::support::{
    ClassRc, add, bind_args, call, call_builtin, generation, is_exactly, is_str, make_result,
    method, repr_of, sig, truthy, tuple_items, unpack, value_error,
};

const ENCODE: Sig = sig("_ResultMixinStr.encode", &["self", "encoding", "errors"], 2);
const DECODE: Sig = sig(
    "_ResultMixinBytes.decode",
    &["self", "encoding", "errors"],
    2,
);

/// Which flavour of result a mixin method works on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Flavour {
    Str,
    Bytes,
}

impl Flavour {
    /// A one-character separator of this flavour.
    fn sep(self, c: u8) -> Value {
        match self {
            Flavour::Str => Value::string((c as char).to_string()),
            Flavour::Bytes => Value::bytes(vec![c]),
        }
    }
}

/// The receiver of a property or method.
fn receiver(args: &[ExpandedCallArg]) -> Value {
    args.first()
        .map(|arg| arg.value.clone())
        .unwrap_or_else(Value::none)
}

// ---------------------------------------------------------------------------
// encode / decode
// ---------------------------------------------------------------------------

/// `obj.encode(encoding, errors)` for an instance of one of the module's own
/// `str` result classes, `None` for anything else.
pub(super) fn encode_own(
    interp: &mut Interpreter,
    obj: &Value,
    encoding: &Value,
    errors: &Value,
) -> Result<Option<Value>> {
    let generation = generation()?;
    let classes = &generation.classes;
    let own = [&classes.defrag, &classes.split, &classes.parse]
        .iter()
        .any(|class| is_exactly(obj, class));
    if !own {
        return Ok(None);
    }
    transcode(interp, obj, encoding, errors, Flavour::Str).map(Some)
}

/// `self._encoded_counterpart(*(x.encode(encoding, errors) for x in self))`
/// (or the `decode` / `_decoded_counterpart` mirror).
fn transcode(
    interp: &mut Interpreter,
    this: &Value,
    encoding: &Value,
    errors: &Value,
    from: Flavour,
) -> Result<Value> {
    let attr = match from {
        Flavour::Str => "_encoded_counterpart",
        Flavour::Bytes => "_decoded_counterpart",
    };
    let counterpart = interp.get_attr(this, attr)?;
    let items = match tuple_items(this) {
        Some(items) => items,
        None => interp.collect_iterable(this)?,
    };
    let mut converted = Vec::with_capacity(items.len());
    for item in &items {
        converted.push(match from {
            Flavour::Str => encode(interp, item, encoding, errors)?,
            Flavour::Bytes => decode(interp, item, encoding, errors)?,
        });
    }
    if let Some(class) = own_counterpart(&counterpart, converted.len())? {
        return Ok(make_result(&class, converted));
    }
    call(interp, counterpart, &converted)
}

/// The module's own result class `counterpart`, when it takes `n` fields.
fn own_counterpart(counterpart: &Value, n: usize) -> Result<Option<ClassRc>> {
    let ValueKind::PyClass(class) = counterpart.kind() else {
        return Ok(None);
    };
    let generation = generation()?;
    let classes = &generation.classes;
    let known = [
        (&classes.defrag, 2),
        (&classes.split, 5),
        (&classes.parse, 6),
        (&classes.defrag_bytes, 2),
        (&classes.split_bytes, 5),
        (&classes.parse_bytes, 6),
    ];
    Ok(known
        .iter()
        .find(|(known, fields)| std::rc::Rc::ptr_eq(known, class) && *fields == n)
        .map(|(known, _)| std::rc::Rc::clone(known)))
}

/// `_ResultMixinStr.encode(self, encoding='ascii', errors='strict')`.
pub(super) fn encode_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&ENCODE, args)?;
    let this = b.take_or_none(0);
    let encoding = b.take_or(1, || Value::string("ascii"));
    let errors = b.take_or(2, || Value::string("strict"));
    transcode(interp, &this, &encoding, &errors, Flavour::Str)
}

/// `_ResultMixinBytes.decode(self, encoding='ascii', errors='strict')`.
pub(super) fn decode_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&DECODE, args)?;
    let this = b.take_or_none(0);
    let encoding = b.take_or(1, || Value::string("ascii"));
    let errors = b.take_or(2, || Value::string("strict"));
    transcode(interp, &this, &encoding, &errors, Flavour::Bytes)
}

// ---------------------------------------------------------------------------
// Field access
// ---------------------------------------------------------------------------

/// `self.<field>`, read from the tuple for the module's own classes.
fn field(interp: &mut Interpreter, this: &Value, name: &str, index: usize) -> Result<Value> {
    if own_netloc_class(this)?
        && let Some(items) = tuple_items(this)
        && let Some(item) = items.get(index)
    {
        return Ok(item.clone());
    }
    interp.get_attr(this, name)
}

/// Whether `this` is exactly one of the module's four netloc result classes.
fn own_netloc_class(this: &Value) -> Result<bool> {
    let generation = generation()?;
    let classes = &generation.classes;
    Ok([
        &classes.split,
        &classes.parse,
        &classes.split_bytes,
        &classes.parse_bytes,
    ]
    .iter()
    .any(|class| is_exactly(this, class)))
}

/// The flavour of the module's own netloc result instance `this`.
fn own_flavour(this: &Value) -> Result<Option<Flavour>> {
    let generation = generation()?;
    let classes = &generation.classes;
    if is_exactly(this, &classes.split) || is_exactly(this, &classes.parse) {
        return Ok(Some(Flavour::Str));
    }
    if is_exactly(this, &classes.split_bytes) || is_exactly(this, &classes.parse_bytes) {
        return Ok(Some(Flavour::Bytes));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// partition helpers
// ---------------------------------------------------------------------------

/// `value.partition(sep)` / `value.rpartition(sep)`.
fn partition(
    interp: &mut Interpreter,
    value: &Value,
    sep: u8,
    flavour: Flavour,
    reverse: bool,
) -> Result<(Value, Value, Value)> {
    let native = match flavour {
        Flavour::Str => value.as_str().map(|text| text.as_bytes().to_vec()),
        Flavour::Bytes => match value.kind() {
            ValueKind::Bytes(data) => Some(data.as_ref().clone()),
            _ => None,
        },
    };
    if let Some(data) = native {
        let needle = [sep];
        let (head, found, tail) = if reverse {
            super::support::rpartition(&data, &needle)
        } else {
            super::support::partition(&data, &needle)
        };
        let make = |part: &[u8]| match flavour {
            Flavour::Str => super::support::str_value(part),
            Flavour::Bytes => Value::bytes(part.to_vec()),
        };
        let sep_value = if found { flavour.sep(sep) } else { make(&[]) };
        return Ok((make(head), sep_value, make(tail)));
    }
    let name = if reverse { "rpartition" } else { "partition" };
    let result = method(interp, value, name, &[flavour.sep(sep)])?;
    let parts = unpack(interp, &result, 3)?;
    Ok((parts[0].clone(), parts[1].clone(), parts[2].clone()))
}

/// `(username, password)` of a netloc, as `_userinfo` computes it.
fn userinfo(interp: &mut Interpreter, netloc: &Value, flavour: Flavour) -> Result<(Value, Value)> {
    let (userinfo, have_info, _hostinfo) = partition(interp, netloc, b'@', flavour, true)?;
    if truthy(interp, &have_info)? {
        let (username, have_password, password) =
            partition(interp, &userinfo, b':', flavour, false)?;
        let password = if truthy(interp, &have_password)? {
            password
        } else {
            Value::none()
        };
        Ok((username, password))
    } else {
        Ok((Value::none(), Value::none()))
    }
}

/// `(hostname, port)` of a netloc, as `_hostinfo` computes it.
fn hostinfo(interp: &mut Interpreter, netloc: &Value, flavour: Flavour) -> Result<(Value, Value)> {
    let (_, _, hostinfo) = partition(interp, netloc, b'@', flavour, true)?;
    let (_, have_open_br, bracketed) = partition(interp, &hostinfo, b'[', flavour, false)?;
    let (hostname, port) = if truthy(interp, &have_open_br)? {
        let (hostname, _, port) = partition(interp, &bracketed, b']', flavour, false)?;
        let (_, _, port) = partition(interp, &port, b':', flavour, false)?;
        (hostname, port)
    } else {
        let (hostname, _, port) = partition(interp, &hostinfo, b':', flavour, false)?;
        (hostname, port)
    };
    let port = if truthy(interp, &port)? {
        port
    } else {
        Value::none()
    };
    Ok((hostname, port))
}

/// `_userinfo` / `_hostinfo` of `this` (`self._userinfo`): computed natively
/// for the module's own classes, read through the attribute otherwise.
fn info(interp: &mut Interpreter, this: &Value, user: bool) -> Result<(Value, Value)> {
    if let Some(flavour) = own_flavour(this)? {
        let netloc = field(interp, this, "netloc", 1)?;
        return if user {
            userinfo(interp, &netloc, flavour)
        } else {
            hostinfo(interp, &netloc, flavour)
        };
    }
    let attr = if user { "_userinfo" } else { "_hostinfo" };
    let info = interp.get_attr(this, attr)?;
    let first = getitem_value(interp, info.clone(), Value::int(0))?;
    let second = getitem_value(interp, info, Value::int(1))?;
    Ok((first, second))
}

/// `info[index]` of `this._userinfo` / `this._hostinfo`.
fn info_item(interp: &mut Interpreter, this: &Value, user: bool, index: usize) -> Result<Value> {
    if own_flavour(this)?.is_some() {
        let (first, second) = info(interp, this, user)?;
        return Ok(if index == 0 { first } else { second });
    }
    let attr = if user { "_userinfo" } else { "_hostinfo" };
    let info = interp.get_attr(this, attr)?;
    getitem_value(interp, info, Value::int(index as i64))
}

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

/// `_NetlocResultMixinStr._userinfo` / `_NetlocResultMixinBytes._userinfo`.
pub(super) fn userinfo_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    flavour: Flavour,
) -> Result<Value> {
    let this = receiver(args);
    let netloc = field(interp, &this, "netloc", 1)?;
    let (username, password) = userinfo(interp, &netloc, flavour)?;
    Ok(Value::tuple(vec![username, password]))
}

/// `_NetlocResultMixinStr._hostinfo` / `_NetlocResultMixinBytes._hostinfo`.
pub(super) fn hostinfo_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    flavour: Flavour,
) -> Result<Value> {
    let this = receiver(args);
    let netloc = field(interp, &this, "netloc", 1)?;
    let (hostname, port) = hostinfo(interp, &netloc, flavour)?;
    Ok(Value::tuple(vec![hostname, port]))
}

/// `_NetlocResultMixinBase.username`.
pub(super) fn username_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args);
    info_item(interp, &this, true, 0)
}

/// `_NetlocResultMixinBase.password`.
pub(super) fn password_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args);
    info_item(interp, &this, true, 1)
}

/// `_NetlocResultMixinBase.hostname`.
pub(super) fn hostname_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args);
    let hostname = info_item(interp, &this, false, 0)?;
    if !truthy(interp, &hostname)? {
        return Ok(Value::none());
    }
    // Scoped IPv6 address may have zone info, which must not be lowercased
    // like http://[fe80::822a:a8ff:fe49:470c%tESt]:1234/keys
    if let Some(text) = hostname.as_str() {
        let (host, found, zone) = super::support::partition(text.as_bytes(), b"%");
        let mut out = super::support::lower(&super::support::text(host));
        if found {
            out.push('%');
            out.push_str(&super::support::text(zone));
        }
        return Ok(Value::string(out));
    }
    if let ValueKind::Bytes(data) = hostname.kind() {
        let (host, found, zone) = super::support::partition(data, b"%");
        let mut out = host.to_ascii_lowercase();
        if found {
            out.push(b'%');
            out.extend_from_slice(zone);
        }
        return Ok(Value::bytes(out));
    }
    let flavour = if is_str(&hostname) {
        Flavour::Str
    } else {
        Flavour::Bytes
    };
    let (host, percent, zone) = partition(interp, &hostname, b'%', flavour, false)?;
    let lowered = method(interp, &host, "lower", &[])?;
    let joined = add(interp, &lowered, &percent)?;
    add(interp, &joined, &zone)
}

/// `_NetlocResultMixinBase.port`.
pub(super) fn port_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args);
    let port = info_item(interp, &this, false, 1)?;
    if port.is_none() {
        return Ok(port);
    }
    let digits = match port.kind() {
        ValueKind::Str(text) => Some(text.as_bytes().to_vec()),
        ValueKind::Bytes(data) => Some(data.as_ref().clone()),
        _ => None,
    };
    let number = match digits {
        Some(digits) => {
            if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
                return Err(cast_error(interp, &port)?);
            }
            let significant: Vec<u8> = digits.iter().copied().skip_while(|&d| d == b'0').collect();
            if significant.len() > 5 {
                return Err(value_error("Port out of range 0-65535"));
            }
            let mut n: i64 = 0;
            for d in significant {
                n = n * 10 + i64::from(d - b'0');
            }
            n
        }
        None => return generic_port(interp, &port),
    };
    if !(0..=65535).contains(&number) {
        return Err(value_error("Port out of range 0-65535"));
    }
    Ok(Value::int(number))
}

/// `ValueError(f"Port could not be cast to integer value as {port!r}")`.
fn cast_error(interp: &mut Interpreter, port: &Value) -> Result<crate::error::PyError> {
    let shown = repr_of(interp, port)?;
    Ok(value_error(format!(
        "Port could not be cast to integer value as {shown}"
    )))
}

/// The `port` property for a port that is neither `str` nor `bytes`.
fn generic_port(interp: &mut Interpreter, port: &Value) -> Result<Value> {
    let isdigit = method(interp, port, "isdigit", &[])?;
    let ok = truthy(interp, &isdigit)? && {
        let isascii = method(interp, port, "isascii", &[])?;
        truthy(interp, &isascii)?
    };
    if !ok {
        return Err(cast_error(interp, port)?);
    }
    let number = call_builtin(interp, "int", std::slice::from_ref(port))?;
    let low = super::support::less(interp, &number, &Value::int(0))?;
    let high = super::support::less(interp, &Value::int(65535), &number)?;
    if low || high {
        return Err(value_error("Port out of range 0-65535"));
    }
    Ok(number)
}

// ---------------------------------------------------------------------------
// geturl
// ---------------------------------------------------------------------------

/// `DefragResult.geturl` / `DefragResultBytes.geturl`.
pub(super) fn defrag_geturl(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    flavour: Flavour,
) -> Result<Value> {
    let qualname = match flavour {
        Flavour::Str => "DefragResult.geturl",
        Flavour::Bytes => "DefragResultBytes.geturl",
    };
    let mut b = bind_args(&sig(qualname, &["self"], 0), args)?;
    let this = b.take_or_none(0);
    let generation = generation()?;
    let own = is_exactly(&this, &generation.classes.defrag)
        || is_exactly(&this, &generation.classes.defrag_bytes);
    let (url, fragment) = match (own, tuple_items(&this)) {
        (true, Some(items)) if items.len() == 2 => (items[0].clone(), items[1].clone()),
        _ => (
            interp.get_attr(&this, "url")?,
            interp.get_attr(&this, "fragment")?,
        ),
    };
    if truthy(interp, &fragment)? {
        let joined = add(interp, &url, &flavour.sep(b'#'))?;
        add(interp, &joined, &fragment)
    } else {
        Ok(url)
    }
}

/// `SplitResult.geturl` / `ParseResult.geturl` (and the `*Bytes` classes):
/// `urlunsplit(self)` / `urlunparse(self)`.
pub(super) fn netloc_geturl(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    parse: bool,
) -> Result<Value> {
    let signature = Sig {
        qualname,
        params: &["self"],
        defaults: 0,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind_args(&signature, args)?;
    let this = b.take_or_none(0);
    if parse {
        super::split::call_urlunparse(interp, this)
    } else {
        super::split::call_urlunsplit(interp, this)
    }
}
