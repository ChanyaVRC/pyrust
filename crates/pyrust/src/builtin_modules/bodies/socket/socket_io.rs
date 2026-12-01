//! `socket.SocketIO` (`class SocketIO(io.RawIOBase)`) and the `io.IOBase` /
//! `io.RawIOBase` defaults it inherits in CPython (`read`, `readall`,
//! `readline`, `readlines`, iteration, the context-manager protocol,
//! `writelines`, `flush`, `isatty`, the `UnsupportedOperation` seek side and
//! the `_check*` helpers).
//!
//! pyrust's `io.IOBase` is an empty class, so the defaults live on
//! `SocketIO` itself.  The state is CPython's: `_sock`, `_mode`, `_reading`,
//! `_writing`, `_timeout_occurred` in the instance `__dict__`, and closing
//! sets `__IOBase_closed`.  Every call goes through the instance, so a
//! subclass overriding `readinto()` / `write()` / `readable()` behaves as in
//! CPython.

use crate::builtin_modules::bz2::support::{
    call, getattr_opt, int_i64, io_closed_error, method, optional_ssize, read_result, swallow,
    truthy, unsupported,
};
use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_star};
use crate::builtin_modules::threading::support::try_catch;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

use super::global;

const CLOSED_ATTR: &str = "__IOBase_closed";
const DEFAULT_BUFFER_SIZE: i64 = 8192;

const INIT: Sig = sig("SocketIO.__init__", &["self", "sock", "mode"], 0);
const READINTO: Sig = sig("SocketIO.readinto", &["self", "b"], 0);
const WRITE: Sig = sig("SocketIO.write", &["self", "b"], 0);
const READABLE: Sig = sig("SocketIO.readable", &["self"], 0);
const WRITABLE: Sig = sig("SocketIO.writable", &["self"], 0);
const SEEKABLE: Sig = sig("SocketIO.seekable", &["self"], 0);
const FILENO: Sig = sig("SocketIO.fileno", &["self"], 0);
const CLOSE: Sig = sig("SocketIO.close", &["self"], 0);
const CHECK: Sig = sig("_checkClosed", &["self", "msg"], 1);
const EXIT: Sig = sig_star("__exit__", &["self"], 0);

fn receiver(args: &[ExpandedCallArg], name: &str) -> Result<Value> {
    match args.first() {
        Some(first) if first.name.is_none() => Ok(first.value.clone()),
        _ => Err(PyError::named(
            "TypeError",
            format!("descriptor '{name}' of '_io._IOBase' object needs an argument"),
        )),
    }
}

/// The positional / keyword arguments after the receiver, `METH_FASTCALL`
/// style: at most `max` of them, by position only.
fn c_args(name: &str, args: &[ExpandedCallArg], max: usize) -> Result<(Value, Vec<Value>)> {
    let this = receiver(args, name)?;
    let rest = &args[1..];
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            format!("{name}() takes no keyword arguments"),
        ));
    }
    if rest.len() > max {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{name} expected at most {max} argument{}, got {}",
                if max == 1 { "" } else { "s" },
                rest.len()
            ),
        ));
    }
    Ok((this, rest.iter().map(|a| a.value.clone()).collect()))
}

fn attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<Value> {
    interp.get_attr(target, name)
}

fn set_attr(interp: &mut Interpreter, target: &Value, name: &str, value: Value) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

/// `self.__IOBase_closed`.
fn iobase_is_closed(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    match getattr_opt(interp, this, CLOSED_ATTR)? {
        Some(v) => truthy(interp, &v),
        None => Ok(false),
    }
}

/// The `closed` property.
pub(super) fn closed(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    Ok(Value::bool_(iobase_is_closed(interp, this)?))
}

/// `self.closed` through the attribute protocol.
fn is_closed(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    let closed = attr(interp, this, "closed")?;
    truthy(interp, &closed)
}

/// `IOBase._checkClosed()`.
fn check_closed(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if is_closed(interp, this)? {
        return Err(io_closed_error());
    }
    Ok(())
}

/// `IOBase._checkReadable()`.
fn check_readable(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let readable = method(interp, this, "readable", &[])?;
    if !truthy(interp, &readable)? {
        return Err(unsupported(interp, "File or stream is not readable."));
    }
    Ok(())
}

/// `IOBase._checkWritable()`.
fn check_writable(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let writable = method(interp, this, "writable", &[])?;
    if !truthy(interp, &writable)? {
        return Err(unsupported(interp, "File or stream is not writable."));
    }
    Ok(())
}

// ── SocketIO ─────────────────────────────────────────────────────────────────

/// `SocketIO(sock, mode)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&INIT, args)?;
    let this = b.req(0);
    let sock = b.req(1);
    let mode_val = b.req(2);
    let mode = match mode_val.as_str() {
        Some(m) if matches!(m, "r" | "w" | "rw" | "rb" | "wb" | "rwb") => m.to_string(),
        _ => {
            let shown = crate::builtin_modules::bz2::support::repr_of(interp, &mode_val)?;
            return Err(PyError::named(
                "ValueError",
                format!("invalid mode: {shown}"),
            ));
        }
    };
    let mode = if mode.contains('b') {
        mode
    } else {
        format!("{mode}b")
    };
    set_attr(interp, &this, "_sock", sock)?;
    set_attr(interp, &this, "_reading", Value::bool_(mode.contains('r')))?;
    set_attr(interp, &this, "_writing", Value::bool_(mode.contains('w')))?;
    set_attr(interp, &this, "_mode", Value::string(mode))?;
    set_attr(interp, &this, "_timeout_occurred", Value::bool_(false))?;
    interp.arm_finalizers();
    Ok(Value::none())
}

/// `IOBase.__del__()`: a stream dropped while open is closed, releasing its
/// `_io_refs` count on the socket.  Errors are swallowed.
pub(super) fn del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args, "__del__")?;
    let open = swallow(|| iobase_is_closed(interp, &this).map(|closed| !closed));
    if open == Some(true) && swallow(|| attr(interp, &this, "_sock")).is_some() {
        swallow(|| method(interp, &this, "close", &[]));
    }
    Ok(Value::none())
}

/// `e.errno in _blocking_errnos`.
fn is_blocking_error(interp: &mut Interpreter, exc: &Value) -> Result<bool> {
    let errno = attr(interp, exc, "errno")?;
    let blocking = global("_blocking_errnos")?;
    let hit = interp.eval_in(blocking, errno)?;
    truthy(interp, &hit)
}

/// `readinto(b)`: up to `len(b)` bytes from the socket, `None` when a
/// non-blocking socket has none.
pub(super) fn readinto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&READINTO, args)?;
    let this = b.req(0);
    let buffer = b.req(1);
    check_closed(interp, &this)?;
    check_readable(interp, &this)?;
    let timed_out = attr(interp, &this, "_timeout_occurred")?;
    if truthy(interp, &timed_out)? {
        return Err(PyError::named(
            "OSError",
            "cannot read from timed out object",
        ));
    }
    let sock = attr(interp, &this, "_sock")?;
    match try_catch(interp, |i| method(i, &sock, "recv_into", &[buffer]))? {
        Ok(n) => Ok(n),
        Err(caught) if caught.is("TimeoutError") => {
            let error = caught.reraise();
            set_attr(interp, &this, "_timeout_occurred", Value::bool_(true))?;
            Err(error)
        }
        Err(caught) if caught.is("OSError") && is_blocking_error(interp, &caught.exc)? => {
            caught.leave();
            Ok(Value::none())
        }
        Err(caught) => Err(caught.reraise()),
    }
}

/// `write(b)`: the number of bytes sent, `None` when a non-blocking socket
/// would block.
pub(super) fn write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&WRITE, args)?;
    let this = b.req(0);
    let data = b.req(1);
    check_closed(interp, &this)?;
    check_writable(interp, &this)?;
    let sock = attr(interp, &this, "_sock")?;
    match try_catch(interp, |i| method(i, &sock, "send", &[data]))? {
        Ok(n) => Ok(n),
        Err(caught) if caught.is("OSError") && is_blocking_error(interp, &caught.exc)? => {
            caught.leave();
            Ok(Value::none())
        }
        Err(caught) => Err(caught.reraise()),
    }
}

fn closed_socket() -> PyError {
    PyError::named("ValueError", "I/O operation on closed socket.")
}

pub(super) fn readable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&READABLE, args)?.req(0);
    if is_closed(interp, &this)? {
        return Err(closed_socket());
    }
    attr(interp, &this, "_reading")
}

pub(super) fn writable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&WRITABLE, args)?.req(0);
    if is_closed(interp, &this)? {
        return Err(closed_socket());
    }
    attr(interp, &this, "_writing")
}

pub(super) fn seekable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&SEEKABLE, args)?.req(0);
    if is_closed(interp, &this)? {
        return Err(closed_socket());
    }
    Ok(Value::bool_(false))
}

pub(super) fn fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&FILENO, args)?.req(0);
    check_closed(interp, &this)?;
    let sock = attr(interp, &this, "_sock")?;
    method(interp, &sock, "fileno", &[])
}

/// The `name` property: the descriptor, or `-1` once closed.
pub(super) fn name(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    if is_closed(interp, this)? {
        return Ok(Value::int(-1));
    }
    method(interp, this, "fileno", &[])
}

/// The `mode` property.
pub(super) fn mode(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    attr(interp, this, "_mode")
}

/// `IOBase.close(self)`: `flush()`, then mark the stream closed.
fn iobase_close(interp: &mut Interpreter, this: &Value) -> Result<()> {
    if iobase_is_closed(interp, this)? {
        return Ok(());
    }
    let flushed = method(interp, this, "flush", &[]);
    set_attr(interp, this, CLOSED_ATTR, Value::bool_(true))?;
    flushed.map(|_| ())
}

/// `close()`: the socket closes once no stream uses it any more.
pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&CLOSE, args)?.req(0);
    if is_closed(interp, &this)? {
        return Ok(Value::none());
    }
    iobase_close(interp, &this)?;
    let sock = attr(interp, &this, "_sock")?;
    method(interp, &sock, "_decref_socketios", &[])?;
    set_attr(interp, &this, "_sock", Value::none())?;
    Ok(Value::none())
}

// ── The RawIOBase / IOBase defaults ──────────────────────────────────────────

/// `RawIOBase.read(size=-1)`.
pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("read", args, 1)?;
    let size = match rest.first() {
        Some(v) => optional_ssize(interp, v)?,
        None => -1,
    };
    if size < 0 {
        return method(interp, &this, "readall", &[]);
    }
    let buffer = call(
        interp,
        Value::builtin_function("bytearray"),
        &[Value::int(size)],
    )?;
    let n = method(interp, &this, "readinto", std::slice::from_ref(&buffer))?;
    if n.is_none() {
        return Ok(n);
    }
    let n = crate::builtin_modules::bz2::support::ssize_of(interp, &n)?;
    let mut data = read_result(interp, &buffer)?;
    data.truncate(usize::try_from(n).unwrap_or(0));
    Ok(Value::bytes(data))
}

/// `RawIOBase.readall()`: read until EOF.
pub(super) fn readall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("readall", args, 0)?;
    let mut out: Vec<u8> = Vec::new();
    let mut got_any = false;
    loop {
        let data = method(interp, &this, "read", &[Value::int(DEFAULT_BUFFER_SIZE)])?;
        if data.is_none() {
            if !got_any {
                return Ok(Value::none());
            }
            break;
        }
        let ValueKind::Bytes(bytes) = data.kind() else {
            return Err(PyError::named("TypeError", "read() should return bytes"));
        };
        if bytes.is_empty() {
            break;
        }
        got_any = true;
        out.extend_from_slice(bytes.as_slice());
    }
    Ok(Value::bytes(out))
}

/// `IOBase.readline(size=-1)`: `peek()` when available, else byte by byte.
pub(crate) fn iobase_readline(interp: &mut Interpreter, this: &Value, limit: i64) -> Result<Value> {
    let peek = getattr_opt(interp, this, "peek")?;
    let mut buffer: Vec<u8> = Vec::new();
    while limit < 0 || (buffer.len() as i64) < limit {
        let mut nreadahead: i64 = 1;
        if let Some(peek) = &peek {
            let readahead = call(interp, peek.clone(), &[Value::int(1)])?;
            let ValueKind::Bytes(ahead) = readahead.kind() else {
                return Err(PyError::named(
                    "OSError",
                    format!(
                        "peek() should have returned a bytes object, not '{}'",
                        value_type_name_str(&readahead)
                    ),
                ));
            };
            if !ahead.is_empty() {
                let mut n = 0usize;
                for &byte in ahead.as_slice() {
                    if limit >= 0 && n as i64 >= limit {
                        break;
                    }
                    n += 1;
                    if byte == b'\n' {
                        break;
                    }
                }
                nreadahead = n as i64;
            }
        }
        let b = method(interp, this, "read", &[Value::int(nreadahead)])?;
        let ValueKind::Bytes(chunk) = b.kind() else {
            if b.is_none() {
                break;
            }
            return Err(PyError::named(
                "OSError",
                format!(
                    "read() should have returned a bytes object, not '{}'",
                    value_type_name_str(&b)
                ),
            ));
        };
        if chunk.is_empty() {
            break;
        }
        buffer.extend_from_slice(chunk.as_slice());
        if buffer.last() == Some(&b'\n') {
            break;
        }
    }
    Ok(Value::bytes(buffer))
}

pub(super) fn readline(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("readline", args, 1)?;
    let limit = match rest.first() {
        Some(v) => optional_ssize(interp, v)?,
        None => -1,
    };
    iobase_readline(interp, &this, limit)
}

/// `IOBase.readlines(hint=-1)`.
pub(crate) fn iobase_readlines(interp: &mut Interpreter, this: &Value, hint: i64) -> Result<Value> {
    let mut lines = Vec::new();
    let mut length: i64 = 0;
    let iter = call(
        interp,
        Value::builtin_function("iter"),
        std::slice::from_ref(this),
    )?;
    let next = Value::builtin_function("next");
    loop {
        let line = match try_catch(interp, |i| {
            call(i, next.clone(), std::slice::from_ref(&iter))
        })? {
            Ok(line) => line,
            Err(caught) if caught.is("StopIteration") => {
                caught.leave();
                break;
            }
            Err(caught) => return Err(caught.reraise()),
        };
        if hint > 0 {
            let len = call(
                interp,
                Value::builtin_function("len"),
                std::slice::from_ref(&line),
            )?;
            length += int_i64(&len).unwrap_or(0);
        }
        lines.push(line);
        if hint > 0 && length > hint {
            break;
        }
    }
    Ok(Value::list(lines))
}

pub(super) fn readlines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("readlines", args, 1)?;
    let hint = match rest.first() {
        Some(v) => optional_ssize(interp, v)?,
        None => -1,
    };
    iobase_readlines(interp, &this, hint)
}

/// `IOBase.writelines(lines)`.
pub(super) fn writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = c_args("writelines", args, 1)?;
    let Some(lines) = rest.first() else {
        return Err(PyError::named(
            "TypeError",
            "writelines() takes exactly one argument (0 given)",
        ));
    };
    check_closed(interp, &this)?;
    for line in interp.collect_iterable(lines)? {
        method(interp, &this, "write", &[line])?;
    }
    Ok(Value::none())
}

/// `IOBase.flush()`.
pub(super) fn flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("flush", args, 0)?;
    if iobase_is_closed(interp, &this)? {
        return Err(io_closed_error());
    }
    Ok(Value::none())
}

/// `IOBase.isatty()`.
pub(super) fn isatty(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("isatty", args, 0)?;
    check_closed(interp, &this)?;
    Ok(Value::bool_(false))
}

pub(super) fn seek(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    c_args("seek", args, 2)?;
    Err(unsupported(interp, "seek"))
}

/// `IOBase.tell()`: `self.seek(0, 1)`.
pub(super) fn tell(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("tell", args, 0)?;
    method(interp, &this, "seek", &[Value::int(0), Value::int(1)])
}

pub(super) fn truncate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    c_args("truncate", args, 1)?;
    Err(unsupported(interp, "truncate"))
}

fn check_msg(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<(Value, Option<Value>)> {
    let mut b = bind(&CHECK, args)?;
    let this = b.req(0);
    let msg = b.or_none(1);
    let _ = interp;
    Ok((this, if msg.is_none() { None } else { Some(msg) }))
}

fn raise_msg(interp: &mut Interpreter, class: &str, msg: Value) -> PyError {
    match crate::interpreter::lookup_exc_class(class) {
        Some(class) => match call(interp, Value::py_class(class), &[msg]) {
            Ok(exc) => PyError::raised(exc),
            Err(err) => err,
        },
        None => PyError::runtime(format!("missing {class}")),
    }
}

/// `_checkClosed(msg=None)`.
pub(super) fn check_closed_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, msg) = check_msg(interp, args)?;
    if is_closed(interp, &this)? {
        return Err(match msg {
            Some(msg) => raise_msg(interp, "ValueError", msg),
            None => io_closed_error(),
        });
    }
    Ok(Value::none())
}

fn check_flag(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    query: &str,
    default: &str,
) -> Result<Value> {
    let (this, msg) = check_msg(interp, args)?;
    let ok = method(interp, &this, query, &[])?;
    if !truthy(interp, &ok)? {
        return Err(match msg {
            Some(msg) => raise_msg(interp, "io.UnsupportedOperation", msg),
            None => unsupported(interp, default),
        });
    }
    Ok(Value::none())
}

pub(super) fn check_readable_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    check_flag(interp, args, "readable", "File or stream is not readable.")
}

pub(super) fn check_writable_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    check_flag(interp, args, "writable", "File or stream is not writable.")
}

pub(super) fn check_seekable_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    check_flag(interp, args, "seekable", "File or stream is not seekable.")
}

/// `IOBase.__iter__()`.
pub(super) fn iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("__iter__", args, 0)?;
    check_closed(interp, &this)?;
    Ok(this)
}

/// `IOBase.__next__()`.
pub(super) fn next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("__next__", args, 0)?;
    let line = method(interp, &this, "readline", &[])?;
    let empty = match line.kind() {
        ValueKind::Bytes(b) => b.is_empty(),
        _ => !truthy(interp, &line)?,
    };
    if empty {
        return Err(PyError::named("StopIteration", ""));
    }
    Ok(line)
}

/// `IOBase.__enter__()`.
pub(super) fn enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, _) = c_args("__enter__", args, 0)?;
    check_closed(interp, &this)?;
    Ok(this)
}

/// `IOBase.__exit__(*args)`: `self.close()`.
pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EXIT, args)?.req(0);
    method(interp, &this, "close", &[])
}
