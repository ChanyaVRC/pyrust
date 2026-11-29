//! URL splitting and joining: `urlparse`, `urlsplit`, `urlunparse`,
//! `urlunsplit`, `urljoin`, `urldefrag` and their private helpers
//! (`_splitparams`, `_splitnetloc`, `_checknetloc`, `_check_bracketed_host`).

use crate::builtin_modules::json::args::Sig;
use crate::builtin_modules::operator::getitem_value;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, make_slice_value};
use crate::value::{Value, ValueKind};

use super::coerce::{Coerced, coerce_args, coerce_result};
use super::support::{
    add, bind_args, call, call_global, construct, contains, equals, generation, global, in_table,
    lower, method, repr_of, sig, str_of, str_value, text, text_of, truthy, tuple_items, type_error,
    unpack, value_error,
};

const URLPARSE: Sig = sig("urlparse", &["url", "scheme", "allow_fragments"], 2);
const URLSPLIT: Sig = sig("urlsplit", &["url", "scheme", "allow_fragments"], 2);
const URLUNPARSE: Sig = sig("urlunparse", &["components"], 0);
const URLUNSPLIT: Sig = sig("urlunsplit", &["components"], 0);
const URLJOIN: Sig = sig("urljoin", &["base", "url", "allow_fragments"], 1);
const URLDEFRAG: Sig = sig("urldefrag", &["url"], 0);
const SPLITPARAMS: Sig = sig("_splitparams", &["url"], 0);
const SPLITNETLOC: Sig = sig("_splitnetloc", &["url", "start"], 1);
const CHECKNETLOC: Sig = sig("_checknetloc", &["netloc"], 0);
const CHECK_BRACKETED_HOST: Sig = sig("_check_bracketed_host", &["hostname"], 0);

/// `_WHATWG_C0_CONTROL_OR_SPACE`: every byte up to and including the space.
fn is_c0_or_space(b: u8) -> bool {
    b <= 0x20
}

/// `_UNSAFE_URL_BYTES_TO_REMOVE`.
const UNSAFE_URL_BYTES: [u8; 3] = *b"\t\r\n";

// ---------------------------------------------------------------------------
// Calls through the module globals
// ---------------------------------------------------------------------------

/// `urlsplit(url, scheme, allow_fragments)` through the module global (the
/// `functools.lru_cache` wrapper).
fn call_urlsplit(
    interp: &mut Interpreter,
    url: Value,
    scheme: Value,
    allow_fragments: Value,
) -> Result<Value> {
    let callee = global("urlsplit")?;
    call(interp, callee, &[url, scheme, allow_fragments])
}

/// `urlparse(url, scheme, allow_fragments)` through the module global.
fn call_urlparse(
    interp: &mut Interpreter,
    url: Value,
    scheme: Value,
    allow_fragments: Value,
) -> Result<Value> {
    let pos = [url.clone(), scheme.clone(), allow_fragments.clone()];
    call_global(interp, "urlparse", &pos, &[], |interp| {
        urlparse(interp, url, scheme, allow_fragments)
    })
}

/// `urlunsplit(components)` through the module global.
pub(super) fn call_urlunsplit(interp: &mut Interpreter, components: Value) -> Result<Value> {
    let pos = [components.clone()];
    call_global(interp, "urlunsplit", &pos, &[], |interp| {
        urlunsplit(interp, &components)
    })
}

/// `urlunparse(components)` through the module global.
pub(super) fn call_urlunparse(interp: &mut Interpreter, components: Value) -> Result<Value> {
    let pos = [components.clone()];
    call_global(interp, "urlunparse", &pos, &[], |interp| {
        urlunparse(interp, &components)
    })
}

/// `_coerce_args(*components)` for a `components` iterable.
fn coerce_components(interp: &mut Interpreter, components: &Value) -> Result<Coerced> {
    let items = match tuple_items(components) {
        Some(items) => items,
        None => match super::support::try_except(interp, "TypeError", |interp| {
            interp.collect_iterable(components)
        })? {
            Ok(items) => items,
            Err(error) => {
                if is_iterable(interp, components)? {
                    return Err(error);
                }
                return Err(type_error(format!(
                    "urllib.parse._coerce_args() argument after * must be an iterable, not {}",
                    super::support::type_name(components)
                )));
            }
        },
    };
    coerce_args(interp, &items)
}

fn is_iterable(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let iter = super::support::builtin(interp, "iter")?;
    Ok(super::support::try_except(interp, "TypeError", |interp| {
        call(interp, iter, std::slice::from_ref(value))
    })?
    .is_ok())
}

/// The coerced `components` unpacked into `n` names plus `_coerce_result`.
fn unpack_coerced(coerced: &Coerced, n: usize) -> Result<Vec<Value>> {
    let got = coerced.args.len() + 1;
    if got < n + 1 {
        return Err(value_error(format!(
            "not enough values to unpack (expected {}, got {got})",
            n + 1
        )));
    }
    if got > n + 1 {
        return Err(value_error(format!(
            "too many values to unpack (expected {})",
            n + 1
        )));
    }
    Ok(coerced.args.clone())
}

// ---------------------------------------------------------------------------
// urlparse
// ---------------------------------------------------------------------------

/// `urlparse(url, scheme='', allow_fragments=True)`.
pub(super) fn urlparse_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&URLPARSE, args)?;
    let url = b.take_or_none(0);
    let scheme = b.take_or(1, || Value::string(""));
    let allow_fragments = b.take_or(2, || Value::bool_(true));
    urlparse(interp, url, scheme, allow_fragments)
}

fn urlparse(
    interp: &mut Interpreter,
    url: Value,
    scheme: Value,
    allow_fragments: Value,
) -> Result<Value> {
    let coerced = coerce_args(interp, &[url, scheme])?;
    let url = coerced.args[0].clone();
    let scheme = coerced.args[1].clone();
    let split = call_urlsplit(interp, url, scheme, allow_fragments)?;
    let parts = match tuple_items(&split) {
        Some(items) if items.len() == 5 => items,
        _ => unpack(interp, &split, 5)?,
    };
    let (scheme, netloc, url, query, fragment) = (
        parts[0].clone(),
        parts[1].clone(),
        parts[2].clone(),
        parts[3].clone(),
        parts[4].clone(),
    );
    let uses_params = global("uses_params")?;
    let has_params = if let Some(text) = scheme.as_str() {
        in_table(interp, &uses_params, text)?
    } else {
        contains(interp, &uses_params, &scheme)?
    };
    let (url, params) = if has_params && contains_char(interp, &url, ';')? {
        splitparams(interp, &url)?
    } else {
        (url, Value::string(""))
    };
    let parse_class = generation()?.classes.parse.clone();
    let result = construct(
        interp,
        "ParseResult",
        &parse_class,
        vec![scheme, netloc, url, params, query, fragment],
    )?;
    coerce_result(interp, coerced.encode_result, result)
}

/// `c in value`, natively for a `str`.
fn contains_char(interp: &mut Interpreter, value: &Value, c: char) -> Result<bool> {
    if let Some(text) = value.as_str() {
        return Ok(text.contains(c));
    }
    contains(interp, value, &Value::string(c.to_string()))
}

/// `_splitparams(url)`.
pub(super) fn splitparams_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&SPLITPARAMS, args)?;
    let url = b.take_or_none(0);
    let (head, tail) = splitparams(interp, &url)?;
    Ok(Value::tuple(vec![head, tail]))
}

fn splitparams(interp: &mut Interpreter, url: &Value) -> Result<(Value, Value)> {
    let Some(text) = text_of(url) else {
        return splitparams_generic(interp, url);
    };
    let bytes = text.as_bytes();
    let i = if bytes.contains(&b'/') {
        let slash = super::support::rfind(bytes, b"/").unwrap_or(0);
        match super::support::find_from(bytes, b";", slash) {
            Some(i) => i,
            None => return Ok((Value::string(text), Value::string(""))),
        }
    } else {
        match super::support::find_from(bytes, b";", 0) {
            Some(i) => i,
            // `url[:-1], url[0:]` for `i == -1`.
            None => return splitparams_generic(interp, &Value::string(text)),
        }
    };
    Ok((str_value(&bytes[..i]), str_value(&bytes[i + 1..])))
}

/// `_splitparams` through Python operations (non-`str` arguments and the
/// `i == -1` corner).
fn splitparams_generic(interp: &mut Interpreter, url: &Value) -> Result<(Value, Value)> {
    let slash = Value::string("/");
    let semi = Value::string(";");
    let i = if contains(interp, url, &slash)? {
        let last = method(interp, url, "rfind", &[slash])?;
        let i = method(interp, url, "find", &[semi, last])?;
        if super::support::less(interp, &i, &Value::int(0))? {
            return Ok((url.clone(), Value::string("")));
        }
        i
    } else {
        method(interp, url, "find", &[semi])?
    };
    let head = getitem_value(
        interp,
        url.clone(),
        make_slice_value(None, Some(i.clone()), None),
    )?;
    let one = Value::int(1);
    let next = interp.eval_binary(i, crate::ast::BinaryOp::Add, one)?;
    let tail = getitem_value(
        interp,
        url.clone(),
        make_slice_value(Some(next), None, None),
    )?;
    Ok((head, tail))
}

// ---------------------------------------------------------------------------
// urlsplit
// ---------------------------------------------------------------------------

/// `_splitnetloc(url, start=0)`.
pub(super) fn splitnetloc_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&SPLITNETLOC, args)?;
    let url = b.take_or_none(0);
    let start = b.take_or(1, || Value::int(0));
    if let (Some(text), ValueKind::Int(start)) = (url.as_str(), start.kind()) {
        let offset = char_offset(text, start);
        let (netloc, rest) = splitnetloc(text.as_bytes(), offset);
        return Ok(Value::tuple(vec![str_value(netloc), str_value(rest)]));
    }
    // delim = len(url); for c in '/?#': ...
    let mut delim = super::support::call_builtin(interp, "len", std::slice::from_ref(&url))?;
    for c in ["/", "?", "#"] {
        let found = method(interp, &url, "find", &[Value::string(c), start.clone()])?;
        if !super::support::less(interp, &found, &Value::int(0))?
            && super::support::less(interp, &found, &delim)?
        {
            delim = found;
        }
    }
    let netloc = getitem_value(
        interp,
        url.clone(),
        make_slice_value(Some(start), Some(delim.clone()), None),
    )?;
    let rest = getitem_value(interp, url, make_slice_value(Some(delim), None, None))?;
    Ok(Value::tuple(vec![netloc, rest]))
}

/// The byte offset of code point `index` of `text` (`str` slicing rules for
/// a start index: negative counts from the end, clamped to the bounds).
fn char_offset(text: &str, index: i64) -> usize {
    if text.is_ascii() {
        let len = text.len() as i64;
        let at = if index < 0 {
            (index + len).max(0)
        } else {
            index.min(len)
        };
        return at as usize;
    }
    let offsets: Vec<usize> = char_starts(text);
    let len = offsets.len() as i64;
    let at = if index < 0 {
        (index + len).max(0)
    } else {
        index.min(len)
    };
    if at == len {
        text.len()
    } else {
        offsets[at as usize]
    }
}

/// The byte offset of every code point of `text`.
fn char_starts(text: &str) -> Vec<usize> {
    let mut out = Vec::with_capacity(text.len());
    let mut offset = 0;
    while let Some((_, next)) = pyrust_core::cesu8_next_codepoint(text, offset) {
        out.push(offset);
        offset = next;
    }
    out
}

/// `url[start:delim], url[delim:]` with `delim` the first of `/?#`.
fn splitnetloc(url: &[u8], start: usize) -> (&[u8], &[u8]) {
    let delim = url[start..]
        .iter()
        .position(|b| matches!(b, b'/' | b'?' | b'#'))
        .map_or(url.len(), |at| at + start);
    (&url[start..delim], &url[delim..])
}

/// `urlsplit(url, scheme='', allow_fragments=True)` (the function that
/// `functools.lru_cache(typed=True)` wraps).
pub(super) fn urlsplit_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&URLSPLIT, args)?;
    let url = b.take_or_none(0);
    let scheme = b.take_or(1, || Value::string(""));
    let allow_fragments = b.take_or(2, || Value::bool_(true));
    urlsplit(interp, url, scheme, allow_fragments)
}

fn urlsplit(
    interp: &mut Interpreter,
    url: Value,
    scheme: Value,
    allow_fragments: Value,
) -> Result<Value> {
    let coerced = coerce_args(interp, &[url, scheme])?;
    // `url` is a `str` after the coercion.
    let url_text = text_of(&coerced.args[0]).unwrap_or_default();
    let mut scheme = coerced.args[1].clone();

    // Only lstrip url as some applications rely on preserving trailing space.
    let url_bytes = url_text.as_bytes();
    let lead = url_bytes
        .iter()
        .position(|&b| !is_c0_or_space(b))
        .unwrap_or(url_bytes.len());
    let mut url: Vec<u8> = url_bytes[lead..].to_vec();
    scheme = strip_scheme(interp, &scheme)?;

    url.retain(|b| !UNSAFE_URL_BYTES.contains(b));
    scheme = remove_unsafe(interp, &scheme)?;

    let allow_fragments = truthy(interp, &allow_fragments)?;
    let mut netloc: Vec<u8> = Vec::new();
    let mut query: Vec<u8> = Vec::new();
    let mut fragment: Vec<u8> = Vec::new();
    if let Some(i) = url.iter().position(|&b| b == b':')
        && i > 0
        && url[0].is_ascii_alphabetic()
        && scheme_prefix_ok(interp, &url[..i])?
    {
        scheme = Value::string(lower(&text(&url[..i])));
        url.drain(..=i);
    }
    if url.starts_with(b"//") {
        let (found_netloc, rest) = splitnetloc(&url, 2);
        let (found_netloc, rest) = (found_netloc.to_vec(), rest.to_vec());
        netloc = found_netloc;
        url = rest;
        let open = netloc.contains(&b'[');
        let close = netloc.contains(&b']');
        if open != close {
            return Err(value_error("Invalid IPv6 URL"));
        }
        if open && close {
            let (_, _, bracketed) = super::support::partition(&netloc, b"[");
            let (host, _, _) = super::support::partition(bracketed, b"]");
            check_bracketed_host(interp, &Value::string(text(host)))?;
        }
    }
    if allow_fragments && let Some(at) = url.iter().position(|&b| b == b'#') {
        fragment = url[at + 1..].to_vec();
        url.truncate(at);
    }
    if let Some(at) = url.iter().position(|&b| b == b'?') {
        query = url[at + 1..].to_vec();
        url.truncate(at);
    }
    let netloc = Value::string(text(&netloc));
    checknetloc(interp, &netloc)?;
    let split_class = generation()?.classes.split.clone();
    let result = construct(
        interp,
        "SplitResult",
        &split_class,
        vec![
            scheme,
            netloc,
            Value::string(text(&url)),
            Value::string(text(&query)),
            Value::string(text(&fragment)),
        ],
    )?;
    coerce_result(interp, coerced.encode_result, result)
}

/// `scheme.strip(_WHATWG_C0_CONTROL_OR_SPACE)`.
fn strip_scheme(interp: &mut Interpreter, scheme: &Value) -> Result<Value> {
    if let Some(text) = scheme.as_str() {
        let bytes = text.as_bytes();
        let start = bytes
            .iter()
            .position(|&b| !is_c0_or_space(b))
            .unwrap_or(bytes.len());
        let end = bytes
            .iter()
            .rposition(|&b| !is_c0_or_space(b))
            .map_or(start, |at| at + 1);
        if start == 0 && end == bytes.len() {
            return Ok(scheme.clone());
        }
        return Ok(str_value(&bytes[start..end.max(start)]));
    }
    let chars: String = (0u8..=0x20).map(char::from).collect();
    method(interp, scheme, "strip", &[Value::string(chars)])
}

/// `for b in _UNSAFE_URL_BYTES_TO_REMOVE: scheme = scheme.replace(b, "")`.
fn remove_unsafe(interp: &mut Interpreter, scheme: &Value) -> Result<Value> {
    if let Some(text) = scheme.as_str() {
        if !text.bytes().any(|b| UNSAFE_URL_BYTES.contains(&b)) {
            return Ok(scheme.clone());
        }
        let kept: Vec<u8> = text
            .bytes()
            .filter(|b| !UNSAFE_URL_BYTES.contains(b))
            .collect();
        return Ok(str_value(&kept));
    }
    let mut scheme = scheme.clone();
    for b in UNSAFE_URL_BYTES {
        scheme = method(
            interp,
            &scheme,
            "replace",
            &[Value::string((b as char).to_string()), Value::string("")],
        )?;
    }
    Ok(scheme)
}

/// `all(c in scheme_chars for c in url[:i])` with the module's
/// `scheme_chars`.
fn scheme_prefix_ok(interp: &mut Interpreter, prefix: &[u8]) -> Result<bool> {
    let scheme_chars = global("scheme_chars")?;
    if let Some(chars) = scheme_chars.as_str() {
        if chars.is_ascii() {
            let allowed = chars.as_bytes();
            return Ok(prefix.iter().all(|b| b.is_ascii() && allowed.contains(b)));
        }
        let allowed: Vec<u32> = pyrust_core::cesu8_codepoints(chars).collect();
        let prefix = text(prefix);
        return Ok(pyrust_core::cesu8_codepoints(&prefix).all(|cp| allowed.contains(&cp)));
    }
    let prefix = text(prefix);
    let mut offset = 0;
    while let Some((_, next)) = pyrust_core::cesu8_next_codepoint(&prefix, offset) {
        let c = Value::string(&prefix[offset..next]);
        if !contains(interp, &scheme_chars, &c)? {
            return Ok(false);
        }
        offset = next;
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// netloc checks
// ---------------------------------------------------------------------------

/// `_checknetloc(netloc)`.
pub(super) fn checknetloc_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&CHECKNETLOC, args)?;
    let netloc = b.take_or_none(0);
    checknetloc(interp, &netloc)?;
    Ok(Value::none())
}

fn checknetloc(interp: &mut Interpreter, netloc: &Value) -> Result<()> {
    let Some(text) = netloc.as_str() else {
        return checknetloc_generic(interp, netloc);
    };
    if text.is_empty() || text.is_ascii() {
        return Ok(());
    }
    // looking for characters like U+2100 that expand to 'a/c'
    // IDNA uses NFKC equivalence, so normalize for this check
    let n: String = super::support::text(
        &text
            .bytes()
            .filter(|b| !matches!(b, b'@' | b':' | b'#' | b'?'))
            .collect::<Vec<u8>>(),
    );
    let netloc2 = crate::builtin_modules::unicodedata::normalize_nfkc(&n);
    if n == netloc2 {
        return Ok(());
    }
    if netloc2
        .bytes()
        .any(|b| matches!(b, b'/' | b'?' | b'#' | b'@' | b':'))
    {
        return Err(value_error(format!(
            "netloc '{text}' contains invalid characters under NFKC normalization"
        )));
    }
    Ok(())
}

/// `_checknetloc` through Python operations, for a non-`str` netloc.
fn checknetloc_generic(interp: &mut Interpreter, netloc: &Value) -> Result<()> {
    if !truthy(interp, netloc)? {
        return Ok(());
    }
    let isascii = method(interp, netloc, "isascii", &[])?;
    if truthy(interp, &isascii)? {
        return Ok(());
    }
    let mut n = netloc.clone();
    for c in ["@", ":", "#", "?"] {
        n = method(
            interp,
            &n,
            "replace",
            &[Value::string(c), Value::string("")],
        )?;
    }
    let unicodedata = interp.load_module("unicodedata")?;
    let normalize = interp.get_attr(&unicodedata, "normalize")?;
    let netloc2 = call(interp, normalize, &[Value::string("NFKC"), n.clone()])?;
    if equals(interp, &n, &netloc2)? {
        return Ok(());
    }
    for c in ["/", "?", "#", "@", ":"] {
        if contains(interp, &netloc2, &Value::string(c))? {
            let head = add(interp, &Value::string("netloc '"), netloc)?;
            let message = add(
                interp,
                &head,
                &Value::string("' contains invalid characters under NFKC normalization"),
            )?;
            return Err(value_error(str_of(interp, &message)?));
        }
    }
    Ok(())
}

/// `_check_bracketed_host(hostname)`.
pub(super) fn check_bracketed_host_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&CHECK_BRACKETED_HOST, args)?;
    let hostname = b.take_or_none(0);
    check_bracketed_host(interp, &hostname)?;
    Ok(Value::none())
}

fn check_bracketed_host(interp: &mut Interpreter, hostname: &Value) -> Result<()> {
    let Some(text) = hostname.as_str() else {
        return check_bracketed_host_generic(interp, hostname);
    };
    if text.starts_with('v') {
        if !is_ipvfuture(text) {
            return Err(value_error("IPvFuture address is invalid"));
        }
        return Ok(());
    }
    // ipaddress.ip_address(hostname): Throws Value Error if not IPv6 or IPv4
    if is_ipv4_address(text) {
        return Err(value_error("An IPv4 address cannot be in brackets"));
    }
    if !is_ipv6_address(text) {
        let shown = repr_of(interp, hostname)?;
        return Err(value_error(format!(
            "{shown} does not appear to be an IPv4 or IPv6 address"
        )));
    }
    Ok(())
}

/// `_check_bracketed_host` through Python operations, for a non-`str`
/// hostname.
fn check_bracketed_host_generic(interp: &mut Interpreter, hostname: &Value) -> Result<()> {
    let starts = method(interp, hostname, "startswith", &[Value::string("v")])?;
    if truthy(interp, &starts)? {
        let re = interp.load_module("re")?;
        let re_match = interp.get_attr(&re, "match")?;
        let found = call(
            interp,
            re_match,
            &[Value::string(r"\Av[a-fA-F0-9]+\..+\Z"), hostname.clone()],
        )?;
        if !truthy(interp, &found)? {
            return Err(value_error("IPvFuture address is invalid"));
        }
        return Ok(());
    }
    let ipaddress = interp.load_module("ipaddress")?;
    let ip_address = interp.get_attr(&ipaddress, "ip_address")?;
    let ip = call(interp, ip_address, std::slice::from_ref(hostname))?;
    let ipv4 = interp.get_attr(&ipaddress, "IPv4Address")?;
    let isinstance = super::support::call_builtin(interp, "isinstance", &[ip, ipv4])?;
    if truthy(interp, &isinstance)? {
        return Err(value_error("An IPv4 address cannot be in brackets"));
    }
    Ok(())
}

/// `re.match(r"\Av[a-fA-F0-9]+\..+\Z", hostname)` (`.` excludes `\n`).
fn is_ipvfuture(text: &str) -> bool {
    let bytes = text.as_bytes();
    let hex = bytes[1..]
        .iter()
        .take_while(|b| b.is_ascii_hexdigit())
        .count();
    if hex == 0 {
        return false;
    }
    let dot = 1 + hex;
    if bytes.get(dot) != Some(&b'.') {
        return false;
    }
    let rest = &bytes[dot + 1..];
    !rest.is_empty() && !rest.contains(&b'\n')
}

/// `ipaddress.IPv4Address(text)` succeeds (CPython 3.12.3 rules).
fn is_ipv4_address(text: &str) -> bool {
    !text.contains('/') && ipv4_int(text).is_some()
}

/// `IPv4Address._ip_int_from_string`.
fn ipv4_int(text: &str) -> Option<u32> {
    if text.is_empty() {
        return None;
    }
    let octets: Vec<&str> = text.split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    let mut value: u32 = 0;
    for octet in octets {
        // _parse_octet
        if octet.is_empty() || !octet.bytes().all(|b| b.is_ascii_digit()) || octet.len() > 3 {
            return None;
        }
        if octet != "0" && octet.starts_with('0') {
            return None;
        }
        let n: u32 = octet.parse().ok()?;
        if n > 255 {
            return None;
        }
        value = (value << 8) | n;
    }
    Some(value)
}

/// `ipaddress.IPv6Address(text)` succeeds (CPython 3.12.3 rules).
fn is_ipv6_address(text: &str) -> bool {
    if text.contains('/') {
        return false;
    }
    // _split_scope_id
    let addr = match text.split_once('%') {
        Some((addr, scope)) => {
            if scope.is_empty() || scope.contains('%') {
                return false;
            }
            addr
        }
        None => text,
    };
    ipv6_valid(addr)
}

/// `IPv6Address._ip_int_from_string` succeeds.
fn ipv6_valid(text: &str) -> bool {
    const HEXTET_COUNT: usize = 8;
    if text.is_empty() {
        return false;
    }
    let mut parts: Vec<String> = text.split(':').map(str::to_string).collect();
    if parts.len() < 3 {
        return false;
    }
    if parts.last().is_some_and(|last| last.contains('.')) {
        let last = parts.pop().unwrap_or_default();
        let Some(ipv4) = ipv4_int(&last).filter(|_| !last.contains('/')) else {
            return false;
        };
        parts.push(format!("{:x}", (ipv4 >> 16) & 0xFFFF));
        parts.push(format!("{:x}", ipv4 & 0xFFFF));
    }
    if parts.len() > HEXTET_COUNT + 1 {
        return false;
    }
    let mut skip_index = None;
    for (i, part) in parts.iter().enumerate().take(parts.len() - 1).skip(1) {
        if part.is_empty() {
            if skip_index.is_some() {
                return false;
            }
            skip_index = Some(i);
        }
    }
    let (parts_hi, parts_lo) = if let Some(skip) = skip_index {
        let mut hi = skip;
        let mut lo = parts.len() - skip - 1;
        if parts[0].is_empty() {
            hi -= 1;
            if hi > 0 {
                return false;
            }
        }
        if parts[parts.len() - 1].is_empty() {
            lo -= 1;
            if lo > 0 {
                return false;
            }
        }
        if HEXTET_COUNT < hi + lo + 1 {
            return false;
        }
        (hi, lo)
    } else {
        if parts.len() != HEXTET_COUNT {
            return false;
        }
        if parts[0].is_empty() || parts[parts.len() - 1].is_empty() {
            return false;
        }
        (parts.len(), 0)
    };
    let hextet_ok = |part: &str| {
        !part.is_empty() && part.len() <= 4 && part.bytes().all(|b| b.is_ascii_hexdigit())
    };
    parts[..parts_hi].iter().all(|p| hextet_ok(p))
        && parts[parts.len() - parts_lo..].iter().all(|p| hextet_ok(p))
}

// ---------------------------------------------------------------------------
// urlunparse / urlunsplit
// ---------------------------------------------------------------------------

/// `urlunparse(components)`.
pub(super) fn urlunparse_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&URLUNPARSE, args)?;
    let components = b.take_or_none(0);
    urlunparse(interp, &components)
}

fn urlunparse(interp: &mut Interpreter, components: &Value) -> Result<Value> {
    let coerced = coerce_components(interp, components)?;
    let parts = unpack_coerced(&coerced, 6)?;
    let (scheme, netloc, mut url, params, query, fragment) = (
        parts[0].clone(),
        parts[1].clone(),
        parts[2].clone(),
        parts[3].clone(),
        parts[4].clone(),
        parts[5].clone(),
    );
    if truthy(interp, &params)? {
        // url = "%s;%s" % (url, params)
        let mut joined = str_of(interp, &url)?;
        joined.push(';');
        joined.push_str(&str_of(interp, &params)?);
        url = Value::string(joined);
    }
    let unsplit = call_urlunsplit(
        interp,
        Value::tuple(vec![scheme, netloc, url, query, fragment]),
    )?;
    coerce_result(interp, coerced.encode_result, unsplit)
}

/// `urlunsplit(components)`.
pub(super) fn urlunsplit_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind_args(&URLUNSPLIT, args)?;
    let components = b.take_or_none(0);
    urlunsplit(interp, &components)
}

fn urlunsplit(interp: &mut Interpreter, components: &Value) -> Result<Value> {
    let coerced = coerce_components(interp, components)?;
    let parts = unpack_coerced(&coerced, 5)?;
    let all_str = parts.iter().all(|part| part.as_str().is_some());
    let url = if all_str {
        let s: Vec<&str> = parts
            .iter()
            .map(|p| p.as_str().unwrap_or_default())
            .collect();
        let uses_netloc = global("uses_netloc")?;
        Value::string(unsplit_text(
            interp,
            &uses_netloc,
            s[0],
            s[1],
            s[2],
            s[3],
            s[4],
        )?)
    } else {
        unsplit_generic(interp, &parts)?
    };
    coerce_result(interp, coerced.encode_result, url)
}

/// `urlunsplit` on five `str`s.
fn unsplit_text(
    interp: &mut Interpreter,
    uses_netloc: &Value,
    scheme: &str,
    netloc: &str,
    url: &str,
    query: &str,
    fragment: &str,
) -> Result<String> {
    let mut out = String::with_capacity(
        scheme.len() + netloc.len() + url.len() + query.len() + fragment.len() + 6,
    );
    let wants_netloc = !netloc.is_empty()
        || (!scheme.is_empty() && in_table(interp, uses_netloc, scheme)? && !url.starts_with("//"));
    if !scheme.is_empty() {
        out.push_str(scheme);
        out.push(':');
    }
    if wants_netloc {
        out.push_str("//");
        out.push_str(netloc);
        if !url.is_empty() && !url.starts_with('/') {
            out.push('/');
        }
    }
    out.push_str(url);
    if !query.is_empty() {
        out.push('?');
        out.push_str(query);
    }
    if !fragment.is_empty() {
        out.push('#');
        out.push_str(fragment);
    }
    Ok(out)
}

/// `urlunsplit` through Python operations, for components that are not all
/// `str` (falsy non-`str` values pass `_coerce_args`).
fn unsplit_generic(interp: &mut Interpreter, parts: &[Value]) -> Result<Value> {
    let (scheme, netloc, mut url, query, fragment) = (
        parts[0].clone(),
        parts[1].clone(),
        parts[2].clone(),
        parts[3].clone(),
        parts[4].clone(),
    );
    let wants_netloc = truthy(interp, &netloc)? || {
        truthy(interp, &scheme)? && {
            let uses_netloc = global("uses_netloc")?;
            contains(interp, &uses_netloc, &scheme)? && {
                let head = getitem_value(
                    interp,
                    url.clone(),
                    make_slice_value(None, Some(Value::int(2)), None),
                )?;
                !equals(interp, &head, &Value::string("//"))?
            }
        }
    };
    if wants_netloc {
        if truthy(interp, &url)? {
            let head = getitem_value(
                interp,
                url.clone(),
                make_slice_value(None, Some(Value::int(1)), None),
            )?;
            if !equals(interp, &head, &Value::string("/"))? {
                url = add(interp, &Value::string("/"), &url)?;
            }
        }
        let netloc = if truthy(interp, &netloc)? {
            netloc
        } else {
            Value::string("")
        };
        let prefix = add(interp, &Value::string("//"), &netloc)?;
        url = add(interp, &prefix, &url)?;
    }
    if truthy(interp, &scheme)? {
        let head = add(interp, &scheme, &Value::string(":"))?;
        url = add(interp, &head, &url)?;
    }
    if truthy(interp, &query)? {
        let head = add(interp, &url, &Value::string("?"))?;
        url = add(interp, &head, &query)?;
    }
    if truthy(interp, &fragment)? {
        let head = add(interp, &url, &Value::string("#"))?;
        url = add(interp, &head, &fragment)?;
    }
    Ok(url)
}

// ---------------------------------------------------------------------------
// urljoin
// ---------------------------------------------------------------------------

/// `urljoin(base, url, allow_fragments=True)`.
pub(super) fn urljoin_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&URLJOIN, args)?;
    let base = b.take_or_none(0);
    let url = b.take_or_none(1);
    let allow_fragments = b.take_or(2, || Value::bool_(true));
    if !truthy(interp, &base)? {
        return Ok(url);
    }
    if !truthy(interp, &url)? {
        return Ok(base);
    }
    let coerced = coerce_args(interp, &[base, url])?;
    let base = coerced.args[0].clone();
    let url = coerced.args[1].clone();
    let based = call_urlparse(interp, base, Value::string(""), allow_fragments.clone())?;
    let b6 = parse_fields(interp, &based)?;
    let bscheme = b6[0].clone();
    let parsed = call_urlparse(interp, url.clone(), bscheme.clone(), allow_fragments)?;
    let p6 = parse_fields(interp, &parsed)?;
    let texts: Option<Vec<String>> = b6.iter().chain(p6.iter()).map(text_of).collect();
    let Some(texts) = texts else {
        return Err(type_error("urljoin: urlparse() must return str components"));
    };
    let (bscheme_t, bnetloc, bpath, bparams, bquery) =
        (&texts[0], &texts[1], &texts[2], &texts[3], &texts[4]);
    let (scheme, netloc, path, params, query, fragment) = (
        &texts[6], &texts[7], &texts[8], &texts[9], &texts[10], &texts[11],
    );
    let uses_relative = global("uses_relative")?;
    if scheme != bscheme_t || !in_table(interp, &uses_relative, scheme)? {
        return coerce_result(interp, coerced.encode_result, url);
    }
    let uses_netloc = global("uses_netloc")?;
    let mut netloc = netloc.clone();
    if in_table(interp, &uses_netloc, scheme)? {
        if !netloc.is_empty() {
            let unparsed = unparse6(interp, [scheme, &netloc, path, params, query, fragment])?;
            return coerce_result(interp, coerced.encode_result, unparsed);
        }
        netloc = bnetloc.clone();
    }
    if path.is_empty() && params.is_empty() {
        let query = if query.is_empty() { bquery } else { query };
        let unparsed = unparse6(interp, [scheme, &netloc, bpath, bparams, query, fragment])?;
        return coerce_result(interp, coerced.encode_result, unparsed);
    }

    let mut base_parts: Vec<&str> = bpath.split('/').collect();
    if base_parts.last().is_some_and(|last| !last.is_empty()) {
        // the last item is not a directory, so will not be taken into account
        // in resolving the relative path
        base_parts.pop();
    }
    // for rfc3986, ignore all base path should the first character be root.
    let segments: Vec<&str> = if path.starts_with('/') {
        path.split('/').collect()
    } else {
        let mut segments = base_parts;
        segments.extend(path.split('/'));
        // filter out elements that would cause redundant slashes on
        // re-joining the resolved_path
        if segments.len() >= 2 {
            let last = segments[segments.len() - 1];
            let middle: Vec<&str> = segments[1..segments.len() - 1]
                .iter()
                .copied()
                .filter(|s| !s.is_empty())
                .collect();
            let first = segments[0];
            segments = std::iter::once(first)
                .chain(middle)
                .chain(std::iter::once(last))
                .collect();
        }
        segments
    };
    let mut resolved: Vec<&str> = Vec::new();
    for seg in &segments {
        match *seg {
            ".." => {
                resolved.pop();
            }
            "." => {}
            other => resolved.push(other),
        }
    }
    if segments
        .last()
        .is_some_and(|last| *last == "." || *last == "..")
    {
        // if the last segment was a relative dir, then we need to append the
        // trailing '/'
        resolved.push("");
    }
    let mut joined = resolved.join("/");
    if joined.is_empty() {
        joined.push('/');
    }
    let unparsed = unparse6(interp, [scheme, &netloc, &joined, params, query, fragment])?;
    coerce_result(interp, coerced.encode_result, unparsed)
}

/// The six fields of a `urlparse` result.
fn parse_fields(interp: &mut Interpreter, parsed: &Value) -> Result<Vec<Value>> {
    match tuple_items(parsed) {
        Some(items) if items.len() == 6 => Ok(items),
        _ => unpack(interp, parsed, 6),
    }
}

/// `urlunparse((scheme, netloc, path, params, query, fragment))` through
/// the module global.
fn unparse6(interp: &mut Interpreter, parts: [&str; 6]) -> Result<Value> {
    let tuple = Value::tuple(parts.iter().map(Value::string).collect());
    call_urlunparse(interp, tuple)
}

// ---------------------------------------------------------------------------
// urldefrag
// ---------------------------------------------------------------------------

/// `urldefrag(url)`.
pub(super) fn urldefrag_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind_args(&URLDEFRAG, args)?;
    let url = b.take_or_none(0);
    let coerced = coerce_args(interp, &[url])?;
    let url = coerced.args[0].clone();
    let (defrag, frag) = if contains_char(interp, &url, '#')? {
        // urlparse(url)
        let pos = [url.clone()];
        let parsed = call_global(interp, "urlparse", &pos, &[], |interp| {
            urlparse(interp, url, Value::string(""), Value::bool_(true))
        })?;
        let p = parse_fields(interp, &parsed)?;
        let tuple = Value::tuple(vec![
            p[0].clone(),
            p[1].clone(),
            p[2].clone(),
            p[3].clone(),
            p[4].clone(),
            Value::string(""),
        ]);
        (call_urlunparse(interp, tuple)?, p[5].clone())
    } else {
        (url, Value::string(""))
    };
    let defrag_class = generation()?.classes.defrag.clone();
    let result = construct(interp, "DefragResult", &defrag_class, vec![defrag, frag])?;
    coerce_result(interp, coerced.encode_result, result)
}
