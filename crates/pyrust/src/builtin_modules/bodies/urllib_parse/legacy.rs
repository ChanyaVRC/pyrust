//! The legacy helpers of `Lib/urllib/parse.py`: `unwrap`, `to_bytes` /
//! `_to_bytes`, the `split*` functions (deprecated public wrappers plus the
//! private `_split*` implementations `urllib.request` imports),
//! `clear_cache` and the module `__getattr__`.

use crate::builtin_modules::json::args::Sig;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::coerce::encode_text;
use super::support::{
    bind_args, bytes_like_of, call, call_builtin, deprecation, global, lower, method,
    raise_in_except, repr_of, sig, str_of, str_value, text, text_of, truthy, type_error, type_name,
    unpack,
};

const UNWRAP: Sig = sig("unwrap", &["url"], 0);
const CLEAR_CACHE: Sig = sig("clear_cache", &[], 0);
const GETATTR: Sig = sig("__getattr__", &["name"], 0);

// ---------------------------------------------------------------------------
// unwrap / to_bytes
// ---------------------------------------------------------------------------

/// `unwrap(url)`.
pub(super) fn unwrap_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&UNWRAP, args)?;
    let url = b.take_or_none(0);
    let url = Value::string(str_of(interp, &url)?);
    let mut url = strip(interp, &url)?;
    if url.starts_with('<') && url.ends_with('>') && url.len() >= 2 {
        url = strip(interp, &Value::string(&url[1..url.len() - 1]))?;
    }
    if let Some(rest) = url.strip_prefix("URL:") {
        url = strip(interp, &Value::string(rest))?;
    }
    Ok(Value::string(url))
}

/// `text.strip()` with `str.strip`'s whitespace rules.
fn strip(interp: &mut Interpreter, text: &Value) -> Result<String> {
    if let Some(s) = text.as_str()
        && s.is_ascii()
    {
        let is_space = |b: &u8| matches!(b, b' ' | b'\t'..=b'\r' | 0x1c..=0x1f);
        let bytes = s.as_bytes();
        let start = bytes
            .iter()
            .position(|b| !is_space(b))
            .unwrap_or(bytes.len());
        let end = bytes
            .iter()
            .rposition(|b| !is_space(b))
            .map_or(start, |at| at + 1);
        return Ok(s[start..end.max(start)].to_string());
    }
    let stripped = method(interp, text, "strip", &[])?;
    Ok(text_of(&stripped).unwrap_or_default())
}

/// `to_bytes(url)` (deprecated).
pub(super) fn to_bytes_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&sig("to_bytes", &["url"], 0), args)?;
    let url = b.take_or_none(0);
    deprecation(interp, "urllib.parse.to_bytes() is deprecated as of 3.8")?;
    to_bytes(interp, &url)
}

/// `_to_bytes(url)`.
pub(super) fn private_to_bytes_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&sig("_to_bytes", &["url"], 0), args)?;
    let url = b.take_or_none(0);
    to_bytes(interp, &url)
}

fn to_bytes(interp: &mut Interpreter, url: &Value) -> Result<Value> {
    let Some(text) = text_of(url) else {
        return Ok(url.clone());
    };
    // Most URL schemes require ASCII. If that changes, the conversion can be
    // relaxed.
    match encode_text(&text, "ASCII", "strict") {
        Ok(_) => Ok(Value::string(text)),
        Err(error) => {
            let shown = repr_of(interp, url)?;
            let raised = PyError::named(
                "UnicodeError",
                format!("URL {shown} contains non-ASCII characters"),
            );
            Err(raise_in_except(interp, raised, error))
        }
    }
}

// ---------------------------------------------------------------------------
// split helpers
// ---------------------------------------------------------------------------

/// The `TypeError` `re` raises for a subject a `str` pattern cannot match.
fn regex_subject_error(value: &Value) -> PyError {
    if bytes_like_of(value).is_some() {
        return type_error("cannot use a string pattern on a bytes-like object");
    }
    type_error(format!(
        "expected string or bytes-like object, got '{}'",
        type_name(value)
    ))
}

/// The `str` subject of one of the module's regular expressions.
fn regex_subject(value: &Value) -> Result<String> {
    text_of(value).ok_or_else(|| regex_subject_error(value))
}

/// `value.partition(sep)` / `value.rpartition(sep)` for a `str` separator.
fn partition(
    interp: &mut Interpreter,
    value: &Value,
    sep: u8,
    reverse: bool,
) -> Result<(Value, bool, Value)> {
    if let Some(s) = value.as_str() {
        let (head, found, tail) = if reverse {
            super::support::rpartition(s.as_bytes(), &[sep])
        } else {
            super::support::partition(s.as_bytes(), &[sep])
        };
        return Ok((str_value(head), found, str_value(tail)));
    }
    let name = if reverse { "rpartition" } else { "partition" };
    let result = method(
        interp,
        value,
        name,
        &[Value::string((sep as char).to_string())],
    )?;
    let parts = unpack(interp, &result, 3)?;
    let found = truthy(interp, &parts[1])?;
    Ok((parts[0].clone(), found, parts[2].clone()))
}

/// `_splittype('type:opaquestring') --> 'type', 'opaquestring'`.
fn splittype(url: &Value) -> Result<Value> {
    let s = regex_subject(url)?;
    let bytes = s.as_bytes();
    // re.compile('([^/:]+):(.*)', re.DOTALL).match(url)
    let run = bytes
        .iter()
        .position(|&b| b == b'/' || b == b':')
        .unwrap_or(bytes.len());
    if run > 0 && bytes.get(run) == Some(&b':') {
        let scheme = lower(&text(&bytes[..run]));
        return Ok(Value::tuple(vec![
            Value::string(scheme),
            str_value(&bytes[run + 1..]),
        ]));
    }
    Ok(Value::tuple(vec![Value::none(), url.clone()]))
}

/// `_splithost('//host[:port]/path') --> 'host[:port]', '/path'`.
fn splithost(url: &Value) -> Result<Value> {
    let s = regex_subject(url)?;
    let bytes = s.as_bytes();
    // re.compile('//([^/#?]*)(.*)', re.DOTALL).match(url)
    if let Some(rest) = bytes.strip_prefix(b"//") {
        let end = rest
            .iter()
            .position(|&b| matches!(b, b'/' | b'#' | b'?'))
            .unwrap_or(rest.len());
        let host_port = str_value(&rest[..end]);
        let mut path = text(&rest[end..]);
        if !path.is_empty() && !path.starts_with('/') {
            path.insert(0, '/');
        }
        return Ok(Value::tuple(vec![host_port, Value::string(path)]));
    }
    Ok(Value::tuple(vec![Value::none(), url.clone()]))
}

/// `_splituser('user[:passwd]@host[:port]') --> 'user[:passwd]', 'host[:port]'`.
fn splituser(interp: &mut Interpreter, host: &Value) -> Result<Value> {
    let (user, delim, host) = partition(interp, host, b'@', true)?;
    let user = if delim { user } else { Value::none() };
    Ok(Value::tuple(vec![user, host]))
}

/// `_splitpasswd('user:passwd') -> 'user', 'passwd'`.
fn splitpasswd(interp: &mut Interpreter, user: &Value) -> Result<Value> {
    let (user, delim, passwd) = partition(interp, user, b':', false)?;
    let passwd = if delim { passwd } else { Value::none() };
    Ok(Value::tuple(vec![user, passwd]))
}

/// `_splitport('host:port') --> 'host', 'port'`.
fn splitport(host: &Value) -> Result<Value> {
    let s = regex_subject(host)?;
    let bytes = s.as_bytes();
    // re.compile('(.*):([0-9]*)', re.DOTALL).fullmatch(host)
    if let Some(colon) = super::support::rfind(bytes, b":") {
        let port = &bytes[colon + 1..];
        if port.iter().all(u8::is_ascii_digit) {
            let head = str_value(&bytes[..colon]);
            if !port.is_empty() {
                return Ok(Value::tuple(vec![head, str_value(port)]));
            }
            return Ok(Value::tuple(vec![head, Value::none()]));
        }
    }
    Ok(Value::tuple(vec![host.clone(), Value::none()]))
}

/// `_splitnport(host, defport=-1)`: split host and port, returning a
/// numeric port.
fn splitnport(interp: &mut Interpreter, host: &Value, defport: Value) -> Result<Value> {
    let (head, delim, port) = partition(interp, host, b':', true)?;
    if !delim {
        return Ok(Value::tuple(vec![port, defport]));
    }
    if !truthy(interp, &port)? {
        return Ok(Value::tuple(vec![head, defport]));
    }
    let digits = match port.kind() {
        ValueKind::Str(text) => Some(text.bytes().all(|b| b.is_ascii_digit())),
        _ => None,
    };
    let numeric = match digits {
        Some(ok) => ok,
        None => {
            let isdigit = method(interp, &port, "isdigit", &[])?;
            truthy(interp, &isdigit)? && {
                let isascii = method(interp, &port, "isascii", &[])?;
                truthy(interp, &isascii)?
            }
        }
    };
    let nport = if numeric {
        call_builtin(interp, "int", std::slice::from_ref(&port))?
    } else {
        Value::none()
    };
    Ok(Value::tuple(vec![head, nport]))
}

/// `_splitquery('/path?query') --> '/path', 'query'`.
fn splitquery(interp: &mut Interpreter, url: &Value) -> Result<Value> {
    let (path, delim, query) = partition(interp, url, b'?', true)?;
    if delim {
        return Ok(Value::tuple(vec![path, query]));
    }
    Ok(Value::tuple(vec![url.clone(), Value::none()]))
}

/// `_splittag('/path#tag') --> '/path', 'tag'`.
fn splittag(interp: &mut Interpreter, url: &Value) -> Result<Value> {
    let (path, delim, tag) = partition(interp, url, b'#', true)?;
    if delim {
        return Ok(Value::tuple(vec![path, tag]));
    }
    Ok(Value::tuple(vec![url.clone(), Value::none()]))
}

/// `_splitattr('/path;attr1=value1;attr2=value2;...') ->
/// '/path', ['attr1=value1', 'attr2=value2', ...]`.
fn splitattr(interp: &mut Interpreter, url: &Value) -> Result<Value> {
    let words: Vec<Value> = match url.as_str() {
        Some(s) => super::support::split_all(s.as_bytes(), b";")
            .into_iter()
            .map(str_value)
            .collect(),
        None => {
            let words = method(interp, url, "split", &[Value::string(";")])?;
            interp.collect_iterable(&words)?
        }
    };
    let first = words.first().cloned().unwrap_or_else(Value::none);
    let rest = words.get(1..).map(<[Value]>::to_vec).unwrap_or_default();
    Ok(Value::tuple(vec![first, Value::list(rest)]))
}

/// `_splitvalue('attr=value') --> 'attr', 'value'`.
fn splitvalue(interp: &mut Interpreter, attr: &Value) -> Result<Value> {
    let (attr, delim, value) = partition(interp, attr, b'=', false)?;
    let value = if delim { value } else { Value::none() };
    Ok(Value::tuple(vec![attr, value]))
}

/// The `split*` helpers: `(public name, parameter, use instead)`.
#[derive(Clone, Copy)]
pub(super) enum Split {
    Type,
    Host,
    User,
    Passwd,
    Port,
    NPort,
    Query,
    Tag,
    Attr,
    Value,
}

impl Split {
    fn name(self) -> &'static str {
        match self {
            Split::Type => "splittype",
            Split::Host => "splithost",
            Split::User => "splituser",
            Split::Passwd => "splitpasswd",
            Split::Port => "splitport",
            Split::NPort => "splitnport",
            Split::Query => "splitquery",
            Split::Tag => "splittag",
            Split::Attr => "splitattr",
            Split::Value => "splitvalue",
        }
    }

    fn sig(self, private: bool) -> Sig {
        let (public, private_name, params, defaults): (_, _, &'static [&'static str], _) =
            match self {
                Split::Type => ("splittype", "_splittype", &["url"], 0),
                Split::Host => ("splithost", "_splithost", &["url"], 0),
                Split::User => ("splituser", "_splituser", &["host"], 0),
                Split::Passwd => ("splitpasswd", "_splitpasswd", &["user"], 0),
                Split::Port => ("splitport", "_splitport", &["host"], 0),
                Split::NPort => ("splitnport", "_splitnport", &["host", "defport"], 1),
                Split::Query => ("splitquery", "_splitquery", &["url"], 0),
                Split::Tag => ("splittag", "_splittag", &["url"], 0),
                Split::Attr => ("splitattr", "_splitattr", &["url"], 0),
                Split::Value => ("splitvalue", "_splitvalue", &["attr"], 0),
            };
        sig(
            if private { private_name } else { public },
            params,
            defaults,
        )
    }

    fn run(self, interp: &mut Interpreter, arg: &Value, defport: Value) -> Result<Value> {
        match self {
            Split::Type => splittype(arg),
            Split::Host => splithost(arg),
            Split::User => splituser(interp, arg),
            Split::Passwd => splitpasswd(interp, arg),
            Split::Port => splitport(arg),
            Split::NPort => splitnport(interp, arg, defport),
            Split::Query => splitquery(interp, arg),
            Split::Tag => splittag(interp, arg),
            Split::Attr => splitattr(interp, arg),
            Split::Value => splitvalue(interp, arg),
        }
    }
}

/// `_split<kind>(...)`.
pub(super) fn private_split_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: Split,
) -> Result<Value> {
    let mut b = bind_args(&kind.sig(true), args)?;
    let arg = b.take_or_none(0);
    let defport = match kind {
        Split::NPort => b.take_or(1, || Value::int(-1)),
        _ => Value::int(-1),
    };
    kind.run(interp, &arg, defport)
}

/// `split<kind>(...)`: the deprecated public wrapper.
pub(super) fn public_split_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    kind: Split,
) -> Result<Value> {
    let mut b = bind_args(&kind.sig(false), args)?;
    let arg = b.take_or_none(0);
    let defport = match kind {
        Split::NPort => b.take_or(1, || Value::int(-1)),
        _ => Value::int(-1),
    };
    let instead = match kind {
        Split::Value => "urllib.parse.parse_qsl()",
        _ => "urllib.parse.urlparse()",
    };
    deprecation(
        interp,
        &format!(
            "urllib.parse.{}() is deprecated as of 3.8, use {instead} instead",
            kind.name()
        ),
    )?;
    kind.run(interp, &arg, defport)
}

// ---------------------------------------------------------------------------
// clear_cache / __getattr__
// ---------------------------------------------------------------------------

/// `clear_cache()`: clear internal performance caches.
pub(super) fn clear_cache_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind_args(&CLEAR_CACHE, args)?;
    for name in ["urlsplit", "_byte_quoter_factory"] {
        let cached = global(name)?;
        let clear = interp.get_attr(&cached, "cache_clear")?;
        call(interp, clear, &[])?;
    }
    Ok(Value::none())
}

/// Module attributes bound on first access instead of at import: the
/// `re` and `ipaddress` imports (only the `_check_bracketed_host` fallback
/// uses them) and the `_asciire` pattern.
const LAZY_NAMES: [&str; 3] = ["re", "ipaddress", "_asciire"];

/// `__getattr__(name)`.
pub(super) fn getattr_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&GETATTR, args)?;
    let name = b.take_or_none(0);
    if name.as_str() == Some("Quoter") {
        deprecation(
            interp,
            "Deprecated in 3.11. urllib.parse.Quoter will be removed in Python 3.14. \
             It was not intended to be a public API.",
        )?;
        return global("_Quoter");
    }
    if let Some(lazy) = name.as_str().filter(|n| LAZY_NAMES.contains(n)) {
        let value = match lazy {
            "_asciire" => {
                let re = interp.load_module("re")?;
                let compile = interp.get_attr(&re, "compile")?;
                call(interp, compile, &[Value::string("([\u{0}-\u{7f}]+)")])?
            }
            module => interp.load_module(module)?,
        };
        let module = super::support::generation()?.module.clone();
        module
            .borrow_mut()
            .insert_attr(lazy.to_string(), value.clone());
        return Ok(value);
    }
    // f'module {__name__!r} has no attribute {name!r}'
    let module = super::support::generation()?.module.clone();
    let stored = module.borrow().get_attr_value("__name__");
    let module_name = stored.unwrap_or_else(|| Value::string(module.borrow().name.clone()));
    let module_name = repr_of(interp, &module_name)?;
    let shown = repr_of(interp, &name)?;
    Err(PyError::named(
        "AttributeError",
        format!("module {module_name} has no attribute {shown}"),
    ))
}
