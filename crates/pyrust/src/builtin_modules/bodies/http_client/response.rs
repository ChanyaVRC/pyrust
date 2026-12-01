//! `HTTPResponse` (`Lib/http/client.py`), plus the `io.IOBase` /
//! `io.BufferedIOBase` defaults it inherits in CPython.
//!
//! The state lives in the instance `__dict__` under the source's names
//! (`fp`, `debuglevel`, `_method`, `headers`, `msg`, `version`, `status`,
//! `reason`, `chunked`, `chunk_left`, `length`, `will_close`, `code`), and
//! the methods call each other through the instance (`self._read_status()`,
//! `self._safe_read()`, `self._close_conn()`, ...), so subclasses that
//! override a hook behave as in CPython.
//!
//! pyrust's `io.IOBase` / `io.BufferedIOBase` are empty classes, so the
//! defaults CPython's C base classes provide (`closed`, `close()` /
//! `flush()` bookkeeping in `__IOBase_closed`, the context-manager protocol,
//! `__next__`, the `peek()`-driven `readline()`, `readlines()`, ...) are
//! defined on `HTTPResponse` itself.

use crate::builtin_modules::bz2::support::{optional_ssize, unsupported};
use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_star};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::support::{
    attr, call, call_builtin, debugging, eq, exact_bytes, exc_is_builtin, exc_is_global, falsy,
    global, gt, hasattr, is_none, isinstance, latin1_text, le, len_of, lt, method,
    on_matching_error, print, raise_from, raise_global, repr_of, set_attr, sub, truthy, try_except,
    try_finally, type_name,
};

const CLOSED_ATTR: &str = "__IOBase_closed";

const INIT: Sig = sig(
    "HTTPResponse.__init__",
    &["self", "sock", "debuglevel", "method", "url"],
    3,
);
const SELF_ONLY: Sig = sig("HTTPResponse.method", &["self"], 0);
const READ: Sig = sig("HTTPResponse.read", &["self", "amt"], 1);
const READINTO: Sig = sig("HTTPResponse.readinto", &["self", "b"], 0);
const READ_CHUNKED: Sig = sig("HTTPResponse._read_chunked", &["self", "amt"], 1);
const READINTO_CHUNKED: Sig = sig("HTTPResponse._readinto_chunked", &["self", "b"], 0);
const SAFE_READ: Sig = sig("HTTPResponse._safe_read", &["self", "amt"], 0);
const SAFE_READINTO: Sig = sig("HTTPResponse._safe_readinto", &["self", "b"], 0);
const READ1: Sig = sig("HTTPResponse.read1", &["self", "n"], 1);
const PEEK: Sig = sig("HTTPResponse.peek", &["self", "n"], 1);
const READLINE: Sig = sig("HTTPResponse.readline", &["self", "limit"], 1);
const READ1_CHUNKED: Sig = sig("HTTPResponse._read1_chunked", &["self", "n"], 0);
const PEEK_CHUNKED: Sig = sig("HTTPResponse._peek_chunked", &["self", "n"], 0);
const GETHEADER: Sig = sig("HTTPResponse.getheader", &["self", "name", "default"], 1);
const EXIT: Sig = sig_star("IOBase.__exit__", &["self"], 0);

/// The receiver of a method that takes only `self`.
fn receiver(args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(bind(&SELF_ONLY, args)?.req(0))
}

/// `self.fp`.
fn fp(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    attr(interp, this, "fp")
}

/// `self._close_conn()`.
fn close_conn(interp: &mut Interpreter, this: &Value) -> Result<()> {
    method(interp, this, "_close_conn", &[]).map(|_| ())
}

/// `self._method == "HEAD"`.
fn is_head(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let request_method = attr(interp, this, "_method")?;
    if let Some(text) = request_method.as_str() {
        return Ok(text == "HEAD");
    }
    eq(interp, &request_method, &Value::string("HEAD"))
}

/// `self.chunked` is truthy.
fn is_chunked(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let chunked = attr(interp, this, "chunked")?;
    truthy(interp, &chunked)
}

/// `_MAXLINE + 1`.
fn maxline_plus_one(interp: &mut Interpreter) -> Result<(Value, Value)> {
    let maxline = global("_MAXLINE")?;
    let limit = match maxline.kind() {
        ValueKind::Int(n) if n < i64::MAX => Value::int(n + 1),
        _ => interp.eval_binary(maxline.clone(), crate::ast::BinaryOp::Add, Value::int(1))?,
    };
    Ok((maxline, limit))
}

/// `line = fp.readline(_MAXLINE + 1)`, raising `LineTooLong(what)` when
/// `len(line) > _MAXLINE`.
pub(super) fn read_limited_line(interp: &mut Interpreter, fp: &Value, what: &str) -> Result<Value> {
    let (maxline, limit) = maxline_plus_one(interp)?;
    let line = method(interp, fp, "readline", &[limit])?;
    let len = Value::int(len_of(interp, &line)?);
    if gt(interp, &len, &maxline)? {
        return Err(raise_global(interp, "LineTooLong", &[Value::string(what)]));
    }
    Ok(line)
}

/// `line in (b'\r\n', b'\n', b'')`.
pub(super) fn is_blank_line(interp: &mut Interpreter, line: &Value) -> Result<bool> {
    if let ValueKind::Bytes(bytes) = line.kind() {
        return Ok(matches!(bytes.as_slice(), b"\r\n" | b"\n" | b""));
    }
    for blank in [&b"\r\n"[..], b"\n", b""] {
        if eq(interp, line, &Value::bytes(blank.to_vec()))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `memoryview(b)`.
fn memoryview(interp: &mut Interpreter, b: &Value) -> Result<Value> {
    call_builtin(interp, "memoryview", std::slice::from_ref(b))
}

/// `obj[start:stop]` (`None` for an omitted bound).
fn slice(interp: &mut Interpreter, obj: &Value, start: Value, stop: Value) -> Result<Value> {
    let key = call_builtin(interp, "slice", &[start, stop])?;
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key)
}

/// `bytes(value)`.
fn to_bytes(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    call_builtin(interp, "bytes", std::slice::from_ref(value))
}

/// `b''.join(parts)`.
fn join_bytes(interp: &mut Interpreter, parts: Vec<Value>) -> Result<Value> {
    if parts
        .iter()
        .all(|part| matches!(part.kind(), ValueKind::Bytes(_)))
    {
        let mut out = Vec::new();
        for part in &parts {
            if let ValueKind::Bytes(bytes) = part.kind() {
                out.extend_from_slice(bytes.as_slice());
            }
        }
        return Ok(Value::bytes(out));
    }
    method(
        interp,
        &Value::bytes(Vec::new()),
        "join",
        &[Value::list(parts)],
    )
}

// ---------------------------------------------------------------------------
// Construction and the status line / headers
// ---------------------------------------------------------------------------

/// `HTTPResponse.__init__(self, sock, debuglevel=0, method=None, url=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&INIT, args)?;
    let this = b.req(0);
    let sock = b.req(1);
    let debuglevel = b.or(2, || Value::int(0));
    let request_method = b.or_none(3);
    let fp = method(interp, &sock, "makefile", &[Value::string("rb")])?;
    set_attr(interp, &this, "fp", fp)?;
    set_attr(interp, &this, "debuglevel", debuglevel)?;
    set_attr(interp, &this, "_method", request_method)?;
    set_attr(interp, &this, "headers", Value::none())?;
    set_attr(interp, &this, "msg", Value::none())?;
    let unknown = global("_UNKNOWN")?;
    for name in [
        "version",
        "status",
        "reason",
        "chunked",
        "chunk_left",
        "length",
        "will_close",
    ] {
        set_attr(interp, &this, name, unknown.clone())?;
    }
    Ok(Value::none())
}

/// Python's `str.isspace()` for a character decoded from Latin-1.
fn is_latin1_space(byte: u8) -> bool {
    matches!(
        byte,
        b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | 0x1c..=0x1f | b' ' | 0x85 | 0xa0
    )
}

/// `line.split(None, maxsplit)` over the Latin-1 bytes of `line`
/// (`stringlib`'s `split_whitespace`: the last piece keeps its trailing
/// whitespace).
fn split_whitespace(line: &[u8], maxsplit: usize) -> Vec<&[u8]> {
    let mut parts = Vec::new();
    let n = line.len();
    let mut i = 0;
    for _ in 0..maxsplit {
        while i < n && is_latin1_space(line[i]) {
            i += 1;
        }
        if i == n {
            break;
        }
        let start = i;
        i += 1;
        while i < n && !is_latin1_space(line[i]) {
            i += 1;
        }
        parts.push(&line[start..i]);
    }
    if i < n {
        while i < n && is_latin1_space(line[i]) {
            i += 1;
        }
        if i != n {
            parts.push(&line[i..n]);
        }
    }
    parts
}

fn latin1_value(bytes: &[u8]) -> Value {
    Value::string(latin1_text(bytes))
}

/// `HTTPResponse._read_status(self)`.
pub(super) fn read_status(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    let fp = fp(interp, &this)?;
    let (maxline, limit) = maxline_plus_one(interp)?;
    let raw = method(interp, &fp, "readline", &[limit])?;
    // str(raw, "iso-8859-1")
    let (bytes, line) = match exact_bytes(&raw) {
        Some(bytes) => {
            let line = latin1_value(&bytes);
            (bytes, line)
        }
        None => {
            let line = call_builtin(interp, "str", &[raw, Value::string("iso-8859-1")])?;
            let bytes: Vec<u8> = line
                .as_str()
                .unwrap_or_default()
                .chars()
                .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
                .collect();
            (bytes, line)
        }
    };
    let len = Value::int(len_of(interp, &line)?);
    if gt(interp, &len, &maxline)? {
        return Err(raise_global(
            interp,
            "LineTooLong",
            &[Value::string("status line")],
        ));
    }
    if debugging(interp, &this)? {
        let shown = repr_of(interp, &line)?;
        print(interp, vec![Value::string("reply:"), Value::string(shown)])?;
    }
    if bytes.is_empty() {
        // Presumably, the server closed the connection before sending a
        // valid response.
        return Err(raise_global(
            interp,
            "RemoteDisconnected",
            &[Value::string(
                "Remote end closed connection without response",
            )],
        ));
    }
    // version, status, reason = line.split(None, 2), falling back to
    // version, status = line.split(None, 1); reason = "", then version = "".
    let (version, status, reason) = match split_whitespace(&bytes, 2).as_slice() {
        [version, status, reason] => (*version, Some(*status), *reason),
        _ => match split_whitespace(&bytes, 1).as_slice() {
            [version, status] => (*version, Some(*status), &b""[..]),
            // empty version will cause next test to fail.
            _ => (&b""[..], None, &b""[..]),
        },
    };
    if !version.starts_with(b"HTTP/") {
        close_conn(interp, &this)?;
        return Err(raise_global(interp, "BadStatusLine", &[line]));
    }
    let status = status.unwrap_or_default();
    // The status code is a three-digit number
    let status = try_except(
        interp,
        |interp| call_builtin(interp, "int", &[latin1_value(status)]),
        |exc| exc_is_builtin(exc, "ValueError"),
        |interp, _, _| {
            Err(raise_global(
                interp,
                "BadStatusLine",
                std::slice::from_ref(&line),
            ))
        },
    )?;
    if lt(interp, &status, &Value::int(100))? || gt(interp, &status, &Value::int(999))? {
        return Err(raise_global(interp, "BadStatusLine", &[line]));
    }
    Ok(Value::tuple(vec![
        latin1_value(version),
        status,
        latin1_value(reason),
    ]))
}

/// `a, b, c = value`.
fn unpack3(interp: &mut Interpreter, value: &Value) -> Result<(Value, Value, Value)> {
    if let ValueKind::Tuple(items) = value.kind()
        && let [a, b, c] = items
    {
        return Ok((a.clone(), b.clone(), c.clone()));
    }
    let items = interp.collect_iterable(value)?;
    match <[Value; 3]>::try_from(items) {
        Ok([a, b, c]) => Ok((a, b, c)),
        Err(items) if items.len() > 3 => Err(PyError::named(
            "ValueError",
            "too many values to unpack (expected 3)".to_string(),
        )),
        Err(items) => Err(PyError::named(
            "ValueError",
            format!(
                "not enough values to unpack (expected 3, got {})",
                items.len()
            ),
        )),
    }
}

/// `status == <code>` for one of the module's `HTTPStatus` constants.
fn status_is(interp: &mut Interpreter, status: &Value, name: &str, code: i64) -> Result<bool> {
    if let ValueKind::Int(n) = status.kind() {
        return Ok(n == code);
    }
    let constant = global(name)?;
    eq(interp, status, &constant)
}

/// `text.startswith(prefix)` / `text == other` for an exact `str`, through
/// the `str` methods otherwise.
fn str_starts_with(interp: &mut Interpreter, text: &Value, prefix: &str) -> Result<bool> {
    if let Some(s) = text.as_str() {
        return Ok(s.starts_with(prefix));
    }
    let result = method(interp, text, "startswith", &[Value::string(prefix)])?;
    truthy(interp, &result)
}

fn str_eq(interp: &mut Interpreter, text: &Value, other: &str) -> Result<bool> {
    if let Some(s) = text.as_str() {
        return Ok(s == other);
    }
    eq(interp, text, &Value::string(other))
}

/// `needle in haystack.lower()`.
fn lower_contains(interp: &mut Interpreter, haystack: &Value, needle: &str) -> Result<bool> {
    let lowered = method(interp, haystack, "lower", &[])?;
    if let Some(text) = lowered.as_str() {
        return Ok(text.contains(needle));
    }
    let result = interp.eval_binary(Value::string(needle), crate::ast::BinaryOp::In, lowered)?;
    truthy(interp, &result)
}

/// `HTTPResponse.begin(self)`.
pub(super) fn begin(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    let headers = attr(interp, &this, "headers")?;
    if !is_none(&headers) {
        // we've already started reading the response
        return Ok(Value::none());
    }

    // read until we get a non-100 response
    let (version, status, reason) = loop {
        let result = method(interp, &this, "_read_status", &[])?;
        let (version, status, reason) = unpack3(interp, &result)?;
        if !status_is(interp, &status, "CONTINUE", 100)? {
            break (version, status, reason);
        }
        // skip the header from the 100 response
        let read_headers = global("_read_headers")?;
        let fp = fp(interp, &this)?;
        let skipped = call(interp, read_headers, &[fp])?;
        if debugging(interp, &this)? {
            print(interp, vec![Value::string("headers:"), skipped])?;
        }
    };

    set_attr(interp, &this, "code", status.clone())?;
    set_attr(interp, &this, "status", status.clone())?;
    let reason = method(interp, &reason, "strip", &[])?;
    set_attr(interp, &this, "reason", reason)?;
    if str_eq(interp, &version, "HTTP/1.0")? || str_eq(interp, &version, "HTTP/0.9")? {
        // Some servers might still return "0.9", treat it as 1.0 anyway
        set_attr(interp, &this, "version", Value::int(10))?;
    } else if str_starts_with(interp, &version, "HTTP/1.")? {
        // use HTTP/1.1 code for HTTP/1.x where x>=1
        set_attr(interp, &this, "version", Value::int(11))?;
    } else {
        return Err(raise_global(interp, "UnknownProtocol", &[version]));
    }

    let parse_headers = global("parse_headers")?;
    let fp = fp(interp, &this)?;
    let headers = call(interp, parse_headers, &[fp])?;
    set_attr(interp, &this, "headers", headers.clone())?;
    set_attr(interp, &this, "msg", headers.clone())?;

    if debugging(interp, &this)? {
        let items = method(interp, &headers, "items", &[])?;
        for item in interp.collect_iterable(&items)? {
            let (hdr, val) = super::support::unpack2(interp, &item)?;
            let label = interp.eval_binary(hdr, crate::ast::BinaryOp::Add, Value::string(":"))?;
            print(interp, vec![Value::string("header:"), label, val])?;
        }
    }

    // are we using the chunked-style of transfer encoding?
    let tr_enc = method(
        interp,
        &headers,
        "get",
        &[Value::string("transfer-encoding")],
    )?;
    let chunked = truthy(interp, &tr_enc)? && {
        let lowered = method(interp, &tr_enc, "lower", &[])?;
        str_eq(interp, &lowered, "chunked")?
    };
    if chunked {
        set_attr(interp, &this, "chunked", Value::bool_(true))?;
        set_attr(interp, &this, "chunk_left", Value::none())?;
    } else {
        set_attr(interp, &this, "chunked", Value::bool_(false))?;
    }

    // will the connection close at the end of the response?
    let will_close = method(interp, &this, "_check_close", &[])?;
    set_attr(interp, &this, "will_close", will_close)?;

    // do we have a Content-Length?
    // NOTE: RFC 2616, S4.4, #3 says we ignore this if tr_enc is "chunked"
    set_attr(interp, &this, "length", Value::none())?;
    let length = method(interp, &headers, "get", &[Value::string("content-length")])?;
    let chunked_now = is_chunked(interp, &this)?;
    if truthy(interp, &length)? && !chunked_now {
        let parsed = try_except(
            interp,
            |interp| call_builtin(interp, "int", std::slice::from_ref(&length)).map(Some),
            |exc| exc_is_builtin(exc, "ValueError"),
            |_, _, _| Ok(None),
        )?;
        match parsed {
            None => set_attr(interp, &this, "length", Value::none())?,
            Some(parsed) => {
                set_attr(interp, &this, "length", parsed)?;
                let current = attr(interp, &this, "length")?;
                if lt(interp, &current, &Value::int(0))? {
                    // ignore nonsensical negative lengths
                    set_attr(interp, &this, "length", Value::none())?;
                }
            }
        }
    } else {
        set_attr(interp, &this, "length", Value::none())?;
    }

    // does the body have a fixed length? (of zero)
    let informational =
        le(interp, &Value::int(100), &status)? && lt(interp, &status, &Value::int(200))?;
    if status_is(interp, &status, "NO_CONTENT", 204)?
        || status_is(interp, &status, "NOT_MODIFIED", 304)?
        || informational
        || is_head(interp, &this)?
    {
        set_attr(interp, &this, "length", Value::int(0))?;
    }

    // if the connection remains open, and we aren't using chunked, and
    // a content-length was not provided, then assume that the connection
    // WILL close.
    let will_close = attr(interp, &this, "will_close")?;
    if falsy(interp, &will_close)?
        && !is_chunked(interp, &this)?
        && is_none(&attr(interp, &this, "length")?)
    {
        set_attr(interp, &this, "will_close", Value::bool_(true))?;
    }
    Ok(Value::none())
}

/// `HTTPResponse._check_close(self)`.
pub(super) fn check_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    let headers = attr(interp, &this, "headers")?;
    let conn = method(interp, &headers, "get", &[Value::string("connection")])?;
    let version = attr(interp, &this, "version")?;
    if eq(interp, &version, &Value::int(11))? {
        // An HTTP/1.1 proxy is assumed to stay open unless
        // explicitly closed.
        let close = truthy(interp, &conn)? && lower_contains(interp, &conn, "close")?;
        return Ok(Value::bool_(close));
    }

    // Some HTTP/1.0 implementations have support for persistent
    // connections, using rules different than HTTP/1.1.

    // For older HTTP, Keep-Alive indicates persistent connection.
    let keep_alive = method(interp, &headers, "get", &[Value::string("keep-alive")])?;
    if truthy(interp, &keep_alive)? {
        return Ok(Value::bool_(false));
    }

    // At least Akamai returns a "Connection: Keep-Alive" header,
    // which was supposed to be sent by the client.
    if truthy(interp, &conn)? && lower_contains(interp, &conn, "keep-alive")? {
        return Ok(Value::bool_(false));
    }

    // Proxy-Connection is a netscape hack.
    let pconn = method(
        interp,
        &headers,
        "get",
        &[Value::string("proxy-connection")],
    )?;
    if truthy(interp, &pconn)? && lower_contains(interp, &pconn, "keep-alive")? {
        return Ok(Value::bool_(false));
    }

    // otherwise, assume it will close
    Ok(Value::bool_(true))
}

// ---------------------------------------------------------------------------
// Closing
// ---------------------------------------------------------------------------

/// `HTTPResponse._close_conn(self)`.
pub(super) fn close_conn_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    let fp = fp(interp, &this)?;
    set_attr(interp, &this, "fp", Value::none())?;
    method(interp, &fp, "close", &[])?;
    Ok(Value::none())
}

/// Whether the `io.IOBase` "closed" flag is set (`__IOBase_closed`).
fn iobase_is_closed(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    hasattr(interp, this, CLOSED_ATTR)
}

/// `io.IOBase.close(self)`: `self.flush()`, then set the closed flag.
fn iobase_close(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if iobase_is_closed(interp, this)? {
        return Ok(());
    }
    try_finally(
        interp,
        |interp| method(interp, this, "flush", &[]).map(|_| ()),
        |interp| set_attr(interp, this, CLOSED_ATTR, Value::bool_(true)),
    )
}

/// `HTTPResponse.close(self)`.
pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    try_finally(
        interp,
        // set "closed" flag
        |interp| iobase_close(interp, &this),
        |interp| {
            let fp = fp(interp, &this)?;
            if truthy(interp, &fp)? {
                close_conn(interp, &this)?;
            }
            Ok(())
        },
    )?;
    Ok(Value::none())
}

/// `io.IOBase.flush(self)`.
fn iobase_flush(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if iobase_is_closed(interp, this)? {
        return Err(PyError::named(
            "ValueError",
            "I/O operation on closed file.".to_string(),
        ));
    }
    Ok(())
}

/// `HTTPResponse.flush(self)`.
pub(super) fn flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    iobase_flush(interp, &this)?;
    let fp = fp(interp, &this)?;
    if truthy(interp, &fp)? {
        method(interp, &fp, "flush", &[])?;
    }
    Ok(Value::none())
}

/// `HTTPResponse.readable(self)`.
pub(super) fn readable(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args)?;
    Ok(Value::bool_(true))
}

/// `HTTPResponse.isclosed(self)`.
pub(super) fn isclosed(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    let fp = fp(interp, &this)?;
    Ok(Value::bool_(is_none(&fp)))
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/// `self.length -= n; if not self.length: self._close_conn()`.
fn consume_length(interp: &mut Interpreter, this: &Value, n: &Value) -> Result<()> {
    let length = attr(interp, this, "length")?;
    let length = sub(interp, &length, n)?;
    set_attr(interp, this, "length", length.clone())?;
    if falsy(interp, &length)? {
        close_conn(interp, this)?;
    }
    Ok(())
}

/// `HTTPResponse.read(self, amt=None)`.
pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&READ, args)?;
    let this = b.req(0);
    let mut amt = b.or_none(1);
    let fp = fp(interp, &this)?;
    if is_none(&fp) {
        return Ok(Value::bytes(Vec::new()));
    }

    if is_head(interp, &this)? {
        close_conn(interp, &this)?;
        return Ok(Value::bytes(Vec::new()));
    }

    if is_chunked(interp, &this)? {
        return method(interp, &this, "_read_chunked", &[amt]);
    }

    if !is_none(&amt) {
        let length = attr(interp, &this, "length")?;
        if !is_none(&length) && gt(interp, &amt, &length)? {
            // clip the read to the "end of response"
            amt = length;
        }
        let s = method(interp, &fp, "read", std::slice::from_ref(&amt))?;
        if falsy(interp, &s)? && truthy(interp, &amt)? {
            // Ideally, we would raise IncompleteRead if the content-length
            // wasn't satisfied, but it might break compatibility.
            close_conn(interp, &this)?;
        } else if !is_none(&attr(interp, &this, "length")?) {
            let n = Value::int(len_of(interp, &s)?);
            consume_length(interp, &this, &n)?;
        }
        Ok(s)
    } else {
        // Amount is not given (unbounded read) so we must check self.length
        let length = attr(interp, &this, "length")?;
        let s = if is_none(&length) {
            method(interp, &fp, "read", &[])?
        } else {
            let s = on_matching_error(
                interp,
                |interp| method(interp, &this, "_safe_read", std::slice::from_ref(&length)),
                |exc| exc_is_global(exc, "IncompleteRead"),
                |interp| close_conn(interp, &this),
            )?;
            set_attr(interp, &this, "length", Value::int(0))?;
            s
        };
        close_conn(interp, &this)?; // we read everything
        Ok(s)
    }
}

/// `HTTPResponse.readinto(self, b)`.
pub(super) fn readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&READINTO, args)?;
    let this = bound.req(0);
    let mut b = bound.req(1);
    let fp = fp(interp, &this)?;
    if is_none(&fp) {
        return Ok(Value::int(0));
    }

    if is_head(interp, &this)? {
        close_conn(interp, &this)?;
        return Ok(Value::int(0));
    }

    if is_chunked(interp, &this)? {
        return method(interp, &this, "_readinto_chunked", &[b]);
    }

    let length = attr(interp, &this, "length")?;
    if !is_none(&length) {
        let size = Value::int(len_of(interp, &b)?);
        if gt(interp, &size, &length)? {
            // clip the read to the "end of response"
            let view = memoryview(interp, &b)?;
            b = slice(interp, &view, Value::int(0), length)?;
        }
    }

    // we do not use _safe_read() here because this may be a .will_close
    // connection, and the user is reading more bytes than will be provided
    // (for example, reading in 1k chunks)
    let n = method(interp, &fp, "readinto", std::slice::from_ref(&b))?;
    if falsy(interp, &n)? && truthy(interp, &b)? {
        // Ideally, we would raise IncompleteRead if the content-length
        // wasn't satisfied, but it might break compatibility.
        close_conn(interp, &this)?;
    } else if !is_none(&attr(interp, &this, "length")?) {
        consume_length(interp, &this, &n)?;
    }
    Ok(n)
}

/// `HTTPResponse._read_next_chunk_size(self)`.
pub(super) fn read_next_chunk_size(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    // Read the next chunk size from the file
    let fp = fp(interp, &this)?;
    let mut line = read_limited_line(interp, &fp, "chunk size")?;
    if let Some(bytes) = exact_bytes(&line) {
        if let Some(i) = bytes.iter().position(|&c| c == b';') {
            line = Value::bytes(bytes[..i].to_vec()); // strip chunk-extensions
        }
    } else {
        let i = method(interp, &line, "find", &[Value::bytes(b";".to_vec())])?;
        if le(interp, &Value::int(0), &i)? {
            line = slice(interp, &line, Value::none(), i)?;
        }
    }
    on_matching_error(
        interp,
        |interp| call_builtin(interp, "int", &[line.clone(), Value::int(16)]),
        |exc| exc_is_builtin(exc, "ValueError"),
        |interp| {
            // close the connection as protocol synchronisation is
            // probably lost
            close_conn(interp, &this)
        },
    )
}

/// `HTTPResponse._read_and_discard_trailer(self)`.
pub(super) fn read_and_discard_trailer(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    // read and discard trailer up to the CRLF terminator
    // note: we shouldn't have any trailers!
    loop {
        let fp = fp(interp, &this)?;
        let line = read_limited_line(interp, &fp, "trailer line")?;
        if falsy(interp, &line)? {
            // a vanishingly small number of sites EOF without
            // sending the trailer
            break;
        }
        if is_blank_line(interp, &line)? {
            break;
        }
    }
    Ok(Value::none())
}

/// `HTTPResponse._get_chunk_left(self)`.
pub(super) fn get_chunk_left(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    // return self.chunk_left, reading a new chunk if necessary.
    // chunk_left == 0: at the end of the current chunk, need to close it
    // chunk_left == None: No current chunk, should read next.
    // This function returns non-zero or None if the last chunk has
    // been read.
    let mut chunk_left = attr(interp, &this, "chunk_left")?;
    if falsy(interp, &chunk_left)? {
        // Can be 0 or None
        if !is_none(&chunk_left) {
            // We are at the end of chunk, discard chunk end
            method(interp, &this, "_safe_read", &[Value::int(2)])?; // toss the CRLF at the end of the chunk
        }
        chunk_left = try_except(
            interp,
            |interp| method(interp, &this, "_read_next_chunk_size", &[]),
            |exc| exc_is_builtin(exc, "ValueError"),
            |interp, _, _| {
                Err(raise_global(
                    interp,
                    "IncompleteRead",
                    &[Value::bytes(Vec::new())],
                ))
            },
        )?;
        if eq(interp, &chunk_left, &Value::int(0))? {
            // last chunk: 1*("0") [ chunk-extension ] CRLF
            method(interp, &this, "_read_and_discard_trailer", &[])?;
            // we read everything; close the "file"
            close_conn(interp, &this)?;
            chunk_left = Value::none();
        }
        set_attr(interp, &this, "chunk_left", chunk_left.clone())?;
    }
    Ok(chunk_left)
}

/// `assert self.chunked != _UNKNOWN`.
fn assert_chunked_known(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let chunked = attr(interp, this, "chunked")?;
    let unknown = global("_UNKNOWN")?;
    if eq(interp, &chunked, &unknown)? {
        return Err(PyError::named("AssertionError", String::new()));
    }
    Ok(())
}

/// `HTTPResponse._read_chunked(self, amt=None)`.
pub(super) fn read_chunked(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&READ_CHUNKED, args)?;
    let this = b.req(0);
    let mut amt = b.or_none(1);
    assert_chunked_known(interp, &this)?;
    let mut value: Vec<Value> = Vec::new();
    let outcome = crate::builtin_modules::threading::support::try_catch(interp, |interp| {
        loop {
            let chunk_left = method(interp, &this, "_get_chunk_left", &[])?;
            if is_none(&chunk_left) {
                break;
            }
            if !is_none(&amt) && le(interp, &amt, &chunk_left)? {
                value.push(method(
                    interp,
                    &this,
                    "_safe_read",
                    std::slice::from_ref(&amt),
                )?);
                let left = sub(interp, &chunk_left, &amt)?;
                set_attr(interp, &this, "chunk_left", left)?;
                break;
            }

            value.push(method(
                interp,
                &this,
                "_safe_read",
                std::slice::from_ref(&chunk_left),
            )?);
            if !is_none(&amt) {
                amt = sub(interp, &amt, &chunk_left)?;
            }
            set_attr(interp, &this, "chunk_left", Value::int(0))?;
        }
        Ok(())
    })?;
    match outcome {
        Ok(()) => join_bytes(interp, value),
        Err(caught) => {
            if !exc_is_global(&caught.exc, "IncompleteRead") {
                return Err(caught.reraise());
            }
            caught.handle(interp, |interp, exc| {
                let partial = join_bytes(interp, std::mem::take(&mut value))?;
                let error = raise_global(interp, "IncompleteRead", &[partial]);
                let error = raise_from(interp, error, exc);
                Err(super::support::chain_context(interp, error, exc))
            })
        }
    }
}

/// `HTTPResponse._readinto_chunked(self, b)`.
pub(super) fn readinto_chunked(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&READINTO_CHUNKED, args)?;
    let this = bound.req(0);
    let b = bound.req(1);
    assert_chunked_known(interp, &this)?;
    let mut total_bytes = Value::int(0);
    let mut mvb = memoryview(interp, &b)?;
    let outcome = crate::builtin_modules::threading::support::try_catch(interp, |interp| {
        loop {
            let chunk_left = method(interp, &this, "_get_chunk_left", &[])?;
            if is_none(&chunk_left) {
                return Ok(total_bytes.clone());
            }

            let size = Value::int(len_of(interp, &mvb)?);
            if le(interp, &size, &chunk_left)? {
                let n = method(interp, &this, "_safe_readinto", std::slice::from_ref(&mvb))?;
                let left = sub(interp, &chunk_left, &n)?;
                set_attr(interp, &this, "chunk_left", left)?;
                return interp.eval_binary(total_bytes.clone(), crate::ast::BinaryOp::Add, n);
            }

            let temp_mvb = slice(interp, &mvb, Value::none(), chunk_left)?;
            let n = method(interp, &this, "_safe_readinto", &[temp_mvb])?;
            mvb = slice(interp, &mvb, n.clone(), Value::none())?;
            total_bytes = interp.eval_binary(total_bytes.clone(), crate::ast::BinaryOp::Add, n)?;
            set_attr(interp, &this, "chunk_left", Value::int(0))?;
        }
    })?;
    match outcome {
        Ok(n) => Ok(n),
        Err(caught) => {
            if !exc_is_global(&caught.exc, "IncompleteRead") {
                return Err(caught.reraise());
            }
            caught.handle(interp, |interp, exc| {
                let head = slice(interp, &b, Value::int(0), total_bytes.clone())?;
                let partial = to_bytes(interp, &head)?;
                let error = raise_global(interp, "IncompleteRead", &[partial]);
                Err(super::support::chain_context(interp, error, exc))
            })
        }
    }
}

/// `HTTPResponse._safe_read(self, amt)`.
pub(super) fn safe_read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SAFE_READ, args)?;
    let this = b.req(0);
    let amt = b.req(1);
    let fp = fp(interp, &this)?;
    let data = method(interp, &fp, "read", std::slice::from_ref(&amt))?;
    let got = Value::int(len_of(interp, &data)?);
    if lt(interp, &got, &amt)? {
        let missing = sub(interp, &amt, &got)?;
        return Err(raise_global(interp, "IncompleteRead", &[data, missing]));
    }
    Ok(data)
}

/// `HTTPResponse._safe_readinto(self, b)`.
pub(super) fn safe_readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&SAFE_READINTO, args)?;
    let this = bound.req(0);
    let b = bound.req(1);
    let amt = Value::int(len_of(interp, &b)?);
    let fp = fp(interp, &this)?;
    let n = method(interp, &fp, "readinto", std::slice::from_ref(&b))?;
    if lt(interp, &n, &amt)? {
        let head = slice(interp, &b, Value::none(), n.clone())?;
        let partial = to_bytes(interp, &head)?;
        let missing = sub(interp, &amt, &n)?;
        return Err(raise_global(interp, "IncompleteRead", &[partial, missing]));
    }
    Ok(n)
}

/// `self.fp is None or self._method == "HEAD"`.
fn nothing_to_read(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let fp = fp(interp, this)?;
    Ok(is_none(&fp) || is_head(interp, this)?)
}

/// `HTTPResponse.read1(self, n=-1)`.
pub(super) fn read1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&READ1, args)?;
    let this = b.req(0);
    let mut n = b.or(1, || Value::int(-1));
    if nothing_to_read(interp, &this)? {
        return Ok(Value::bytes(Vec::new()));
    }
    if is_chunked(interp, &this)? {
        return method(interp, &this, "_read1_chunked", &[n]);
    }
    let length = attr(interp, &this, "length")?;
    if !is_none(&length) && (lt(interp, &n, &Value::int(0))? || gt(interp, &n, &length)?) {
        n = length;
    }
    let fp = fp(interp, &this)?;
    let result = method(interp, &fp, "read1", std::slice::from_ref(&n))?;
    if falsy(interp, &result)? && truthy(interp, &n)? {
        close_conn(interp, &this)?;
    } else if !is_none(&attr(interp, &this, "length")?) {
        let got = Value::int(len_of(interp, &result)?);
        consume_length(interp, &this, &got)?;
    }
    Ok(result)
}

/// `HTTPResponse.peek(self, n=-1)`.
pub(super) fn peek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PEEK, args)?;
    let this = b.req(0);
    let n = b.or(1, || Value::int(-1));
    // Having this enables IOBase.readline() to read more than one
    // byte at a time
    if nothing_to_read(interp, &this)? {
        return Ok(Value::bytes(Vec::new()));
    }
    if is_chunked(interp, &this)? {
        return method(interp, &this, "_peek_chunked", &[n]);
    }
    let fp = fp(interp, &this)?;
    method(interp, &fp, "peek", &[n])
}

/// `io.IOBase.readline(self, size=-1)`: `peek()`-guided `read()` calls
/// until a newline, EOF or `limit` bytes.
fn iobase_readline(interp: &mut Interpreter, this: &Value, limit: i64) -> Result<Value> {
    let peek = super::support::hasattr(interp, this, "peek")?;
    let mut buffer: Vec<u8> = Vec::new();
    while limit < 0 || (buffer.len() as i64) < limit {
        let mut nreadahead: i64 = 1;
        if peek {
            let readahead = method(interp, this, "peek", &[Value::int(1)])?;
            let Some(readahead) = exact_bytes(&readahead) else {
                return Err(PyError::named(
                    "OSError",
                    format!(
                        "peek() should have returned a bytes object, not '{}'",
                        type_name(&readahead)
                    ),
                ));
            };
            if !readahead.is_empty() {
                let mut n: i64 = 0;
                for &byte in &readahead {
                    if limit >= 0 && n >= limit {
                        break;
                    }
                    n += 1;
                    if byte == b'\n' {
                        break;
                    }
                }
                nreadahead = n;
            }
        }

        let b = method(interp, this, "read", &[Value::int(nreadahead)])?;
        let Some(b) = exact_bytes(&b) else {
            return Err(PyError::named(
                "OSError",
                format!(
                    "read() should have returned a bytes object, not '{}'",
                    type_name(&b)
                ),
            ));
        };
        if b.is_empty() {
            break;
        }
        buffer.extend_from_slice(&b);
        if buffer.last() == Some(&b'\n') {
            break;
        }
    }
    Ok(Value::bytes(buffer))
}

/// `HTTPResponse.readline(self, limit=-1)`.
pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&READLINE, args)?;
    let this = b.req(0);
    let mut limit = b.or(1, || Value::int(-1));
    if nothing_to_read(interp, &this)? {
        return Ok(Value::bytes(Vec::new()));
    }
    if is_chunked(interp, &this)? {
        // Fallback to IOBase readline which uses peek() and read()
        let size = optional_ssize(interp, &limit)?;
        return iobase_readline(interp, &this, size);
    }
    let length = attr(interp, &this, "length")?;
    if !is_none(&length) && (lt(interp, &limit, &Value::int(0))? || gt(interp, &limit, &length)?) {
        limit = length;
    }
    let fp = fp(interp, &this)?;
    let result = method(interp, &fp, "readline", std::slice::from_ref(&limit))?;
    if falsy(interp, &result)? && truthy(interp, &limit)? {
        close_conn(interp, &this)?;
    } else if !is_none(&attr(interp, &this, "length")?) {
        let got = Value::int(len_of(interp, &result)?);
        consume_length(interp, &this, &got)?;
    }
    Ok(result)
}

/// `HTTPResponse._read1_chunked(self, n)`.
pub(super) fn read1_chunked(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&READ1_CHUNKED, args)?;
    let this = b.req(0);
    let mut n = b.req(1);
    // Strictly speaking, _get_chunk_left() may cause more than one read,
    // but that is ok, since that is to satisfy the chunked protocol.
    let chunk_left = method(interp, &this, "_get_chunk_left", &[])?;
    if is_none(&chunk_left) || eq(interp, &n, &Value::int(0))? {
        return Ok(Value::bytes(Vec::new()));
    }
    if !(le(interp, &Value::int(0), &n)? && le(interp, &n, &chunk_left)?) {
        n = chunk_left; // if n is negative or larger than chunk_left
    }
    let fp = fp(interp, &this)?;
    let read = method(interp, &fp, "read1", &[n])?;
    let left = attr(interp, &this, "chunk_left")?;
    let got = Value::int(len_of(interp, &read)?);
    let left = sub(interp, &left, &got)?;
    set_attr(interp, &this, "chunk_left", left)?;
    if falsy(interp, &read)? {
        return Err(raise_global(
            interp,
            "IncompleteRead",
            &[Value::bytes(Vec::new())],
        ));
    }
    Ok(read)
}

/// `HTTPResponse._peek_chunked(self, n)`.
pub(super) fn peek_chunked(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&PEEK_CHUNKED, args)?;
    let this = b.req(0);
    let _n = b.req(1);
    // Strictly speaking, _get_chunk_left() may cause more than one read,
    // but that is ok, since that is to satisfy the chunked protocol.
    let chunk_left = try_except(
        interp,
        |interp| method(interp, &this, "_get_chunk_left", &[]).map(Some),
        |exc| exc_is_global(exc, "IncompleteRead"),
        |_, _, _| Ok(None), // peek doesn't worry about protocol
    )?;
    let Some(chunk_left) = chunk_left else {
        return Ok(Value::bytes(Vec::new()));
    };
    if is_none(&chunk_left) {
        return Ok(Value::bytes(Vec::new())); // eof
    }
    // peek is allowed to return more than requested.  Just request the
    // entire chunk, and truncate what we get.
    let fp = fp(interp, &this)?;
    let peeked = method(interp, &fp, "peek", std::slice::from_ref(&chunk_left))?;
    slice(interp, &peeked, Value::none(), chunk_left)
}

/// `HTTPResponse.fileno(self)`.
pub(super) fn fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    let fp = fp(interp, &this)?;
    method(interp, &fp, "fileno", &[])
}

// ---------------------------------------------------------------------------
// Headers and the urllib-compatible accessors
// ---------------------------------------------------------------------------

/// `HTTPResponse.getheader(self, name, default=None)`.
pub(super) fn getheader(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GETHEADER, args)?;
    let this = b.req(0);
    let name = b.req(1);
    let default = b.or_none(2);
    let headers = attr(interp, &this, "headers")?;
    if is_none(&headers) {
        return Err(raise_global(interp, "ResponseNotReady", &[]));
    }
    let found = method(interp, &headers, "get_all", &[name])?;
    let headers = if truthy(interp, &found)? {
        found
    } else {
        default
    };
    let str_type = super::support::builtin(interp, "str")?;
    if isinstance(interp, &headers, &str_type)? || !hasattr(interp, &headers, "__iter__")? {
        return Ok(headers);
    }
    method(interp, &Value::string(", "), "join", &[headers])
}

/// `HTTPResponse.getheaders(self)`.
pub(super) fn getheaders(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    let headers = attr(interp, &this, "headers")?;
    if is_none(&headers) {
        return Err(raise_global(interp, "ResponseNotReady", &[]));
    }
    let items = method(interp, &headers, "items", &[])?;
    call_builtin(interp, "list", &[items])
}

/// `HTTPResponse.__iter__(self)`: `self` (no closed check, unlike IOBase).
pub(super) fn iter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    receiver(args)
}

/// `HTTPResponse.info(self)`.
pub(super) fn info(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    attr(interp, &this, "headers")
}

/// `HTTPResponse.geturl(self)`.
pub(super) fn geturl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    attr(interp, &this, "url")
}

/// `HTTPResponse.getcode(self)`.
pub(super) fn getcode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    attr(interp, &this, "status")
}

// ---------------------------------------------------------------------------
// io.IOBase / io.BufferedIOBase defaults
// ---------------------------------------------------------------------------

/// `IOBase.closed`.
pub(super) fn closed_getter(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    Ok(Value::bool_(iobase_is_closed(interp, this)?))
}

/// Raise `ValueError("I/O operation on closed file.")` when `self.closed`.
fn check_closed(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let closed = attr(interp, this, "closed")?;
    if truthy(interp, &closed)? {
        return Err(PyError::named(
            "ValueError",
            "I/O operation on closed file.".to_string(),
        ));
    }
    Ok(())
}

/// `IOBase.__enter__(self)`.
pub(super) fn enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    check_closed(interp, &this)?;
    Ok(this)
}

/// `IOBase.__exit__(self, *args)`.
pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EXIT, args)?.req(0);
    method(interp, &this, "close", &[])
}

/// `IOBase.__next__(self)`.
pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    let line = method(interp, &this, "readline", &[])?;
    if len_of(interp, &line)? <= 0 {
        return Err(PyError::named("StopIteration", String::new()));
    }
    Ok(line)
}

/// `IOBase.readlines(self, hint=-1)`.
pub(super) fn readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_receiver(args, "readlines", 1)?;
    let hint = match rest.first() {
        Some(value) => optional_ssize(interp, value)?,
        None => -1,
    };
    let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &this)?;
    let mut lines = Vec::new();
    let mut length: i64 = 0;
    while let Some(line) = iter.next(interp)? {
        let line_length = if hint > 0 { len_of(interp, &line)? } else { 0 };
        lines.push(line);
        if hint > 0 {
            if line_length > hint - length {
                break;
            }
            length += line_length;
        }
    }
    Ok(Value::list(lines))
}

/// The receiver and positional arguments of a C method taking at most
/// `max` positional arguments.
fn c_receiver(args: &[ExpandedCallArg], name: &str, max: usize) -> Result<(Value, Vec<Value>)> {
    let Some((first, rest)) = args.split_first() else {
        return Err(super::support::type_error(format!(
            "descriptor '{name}' of '_io._IOBase' object needs an argument"
        )));
    };
    if let Some(kw) = rest.iter().find(|arg| arg.name.is_some()) {
        let _ = kw;
        return Err(super::support::type_error(format!(
            "{name}() takes no keyword arguments"
        )));
    }
    if rest.len() > max {
        return Err(super::support::type_error(format!(
            "{name} expected at most {max} argument{}, got {}",
            if max == 1 { "" } else { "s" },
            rest.len()
        )));
    }
    Ok((
        first.value.clone(),
        rest.iter().map(|arg| arg.value.clone()).collect(),
    ))
}

/// `IOBase.writelines(self, lines)`.
pub(super) fn writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_receiver(args, "writelines", 1)?;
    let Some(lines) = rest.into_iter().next() else {
        return Err(super::support::type_error(
            "writelines() takes exactly one argument (0 given)",
        ));
    };
    check_closed(interp, &this)?;
    let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &lines)?;
    while let Some(line) = iter.next(interp)? {
        method(interp, &this, "write", &[line])?;
    }
    Ok(Value::none())
}

/// `writable()`, `seekable()`: `False`.
pub(super) fn always_false(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    c_receiver(args, "writable", 0)?;
    Ok(Value::bool_(false))
}

/// `IOBase.isatty(self)`.
pub(super) fn isatty(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_receiver(args, "isatty", 0)?;
    check_closed(interp, &this)?;
    Ok(Value::bool_(false))
}

/// `IOBase.tell(self)`: `self.seek(0, 1)`.
pub(super) fn tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_receiver(args, "tell", 0)?;
    method(interp, &this, "seek", &[Value::int(0), Value::int(1)])
}

/// `BufferedIOBase.readinto1(self, b)`: `self.read1(len(b))` copied into `b`.
pub(super) fn readinto1(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_receiver(args, "readinto1", 1)?;
    let Some(target) = rest.into_iter().next() else {
        return Err(super::support::type_error(
            "readinto1() takes exactly one argument (0 given)",
        ));
    };
    let (view, len) =
        crate::builtin_modules::bz2::support::writable_view(interp, &target, "readinto1")?;
    let data = method(interp, &this, "read1", &[Value::int(len as i64)])?;
    let Some(data) = exact_bytes(&data) else {
        return Err(super::support::type_error("read() should return bytes"));
    };
    if data.len() > len {
        return Err(super::support::value_error(format!(
            "read() returned too much data: {len} bytes requested, {} returned",
            data.len()
        )));
    }
    let n = data.len();
    crate::builtin_modules::bz2::support::fill_view(interp, &view, data)?;
    Ok(Value::int(n as i64))
}

/// The `io.UnsupportedOperation` raisers (`write`, `seek`, `truncate`,
/// `detach`).
pub(super) fn unsupported_op(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &'static str,
) -> Result<Value> {
    c_receiver(args, name, 2)?;
    Err(unsupported(interp, name))
}
