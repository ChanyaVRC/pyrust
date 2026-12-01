//! The `def`s of `Lib/socket.py`: the `socket.socket` methods and the module
//! functions.
//!
//! As in the source, the socket state is the instance `__dict__`
//! (`_io_refs`, `_closed` plus `_socket`'s `_handle` / `_family` / `_type` /
//! `_proto`), the methods call each other through the instance
//! (`self.fileno()`, `self.close()`, `self._real_close()`), and the module
//! globals (`socket`, `SocketIO`, `getaddrinfo`, `getdefaulttimeout`, ...)
//! are read at call time, so subclasses such as `ssl.SSLSocket` and patched
//! globals behave as in CPython.

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::{
    call, call_kw, compare, getattr_opt, hasattr, int_i64, is_int, method, repr_of, str_text,
    truthy,
};
use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_kwonly, sig_star};
use crate::builtin_modules::threading::support::{Caught, try_catch};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

use super::{buffered_classes, global, text_wrapper_class};

const INIT: Sig = sig(
    "socket.__init__",
    &["self", "family", "type", "proto", "fileno"],
    4,
);
const ENTER: Sig = sig("socket.__enter__", &["self"], 0);
const EXIT: Sig = sig_star("socket.__exit__", &["self"], 0);
const REPR: Sig = sig("socket.__repr__", &["self"], 0);
const GETSTATE: Sig = sig("socket.__getstate__", &["self"], 0);
const DUP: Sig = sig("socket.dup", &["self"], 0);
const ACCEPT: Sig = sig("socket.accept", &["self"], 0);
const MAKEFILE: Sig = sig_kwonly(
    "socket.makefile",
    &["self", "mode", "buffering"],
    2,
    &["encoding", "errors", "newline"],
);
const USE_SENDFILE: Sig = sig(
    "socket._sendfile_use_sendfile",
    &["self", "file", "offset", "count"],
    2,
);
const USE_SEND: Sig = sig(
    "socket._sendfile_use_send",
    &["self", "file", "offset", "count"],
    2,
);
const CHECK_SENDFILE: Sig = sig(
    "socket._check_sendfile_params",
    &["self", "file", "offset", "count"],
    0,
);
const SENDFILE: Sig = sig("socket.sendfile", &["self", "file", "offset", "count"], 2);
const DECREF: Sig = sig("socket._decref_socketios", &["self"], 0);
const REAL_CLOSE: Sig = sig("socket._real_close", &["self", "_ss"], 1);
const CLOSE: Sig = sig("socket.close", &["self"], 0);
const DETACH: Sig = sig("socket.detach", &["self"], 0);
const GET_INHERITABLE: Sig = sig("socket.get_inheritable", &["self"], 0);
const SET_INHERITABLE: Sig = sig("socket.set_inheritable", &["self", "inheritable"], 0);

const INTENUM_CONVERTER: Sig = sig("_intenum_converter", &["value", "enum_klass"], 0);
const FROMFD: Sig = sig("fromfd", &["fd", "family", "type", "proto"], 1);
const SOCKETPAIR: Sig = sig("socketpair", &["family", "type", "proto"], 3);
#[cfg(windows)]
const FROMSHARE: Sig = sig("fromshare", &["info"], 0);
const GETFQDN: Sig = sig("getfqdn", &["name"], 1);
const CREATE_CONNECTION: Sig = sig_kwonly(
    "create_connection",
    &["address", "timeout", "source_address"],
    2,
    &["all_errors"],
);
const HAS_DUALSTACK: Sig = sig("has_dualstack_ipv6", &[], 0);
const CREATE_SERVER: Sig = sig_kwonly(
    "create_server",
    &["address"],
    0,
    &["family", "backlog", "reuse_port", "dualstack_ipv6"],
);
const GETADDRINFO: Sig = sig(
    "getaddrinfo",
    &["host", "port", "family", "type", "proto", "flags"],
    4,
);

// ── Small helpers ────────────────────────────────────────────────────────────

fn int(n: i64) -> Value {
    Value::int(n)
}

fn pos(value: Value) -> ExpandedCallArg {
    ExpandedCallArg { name: None, value }
}

fn set_attr(interp: &mut Interpreter, target: &Value, name: &str, value: Value) -> Result<()> {
    interp.assign_attr(target.clone(), name, value)
}

fn equals(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    compare(interp, a, BinaryOp::Eq, b)
}

/// `raise <class>(*args)`.
fn raise(interp: &mut Interpreter, class: Value, args: &[Value]) -> PyError {
    match call(interp, class, args) {
        Ok(exc) => PyError::raised(exc),
        Err(err) => err,
    }
}

/// `raise <builtin exception>(*args)`.
fn raise_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> PyError {
    match crate::interpreter::lookup_exc_class(name) {
        Some(class) => raise(interp, Value::py_class(class), args),
        None => PyError::runtime(format!("socket: missing exception class {name}")),
    }
}

/// `self.__class__`.
fn class_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    interp.get_attr(this, "__class__")
}

/// The `_closed` flag (`getattr(self, '_closed', False)`).
fn is_closed(interp: &mut Interpreter, this: &Value) -> Result<bool> {
    match getattr_opt(interp, this, "_closed")? {
        Some(v) => truthy(interp, &v),
        None => Ok(false),
    }
}

/// `except <name>:` around `body`; `Ok(Err(caught))` when the exception
/// matches, the error otherwise.
fn try_except_named<T>(
    interp: &mut Interpreter,
    names: &[&str],
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, Caught>> {
    match try_catch(interp, body)? {
        Ok(value) => Ok(Ok(value)),
        Err(caught) if names.iter().any(|n| caught.is(n)) => Ok(Err(caught)),
        Err(caught) => Err(caught.reraise()),
    }
}

// ── socket.socket ────────────────────────────────────────────────────────────

/// `socket.__init__(self, family=-1, type=-1, proto=-1, fileno=None)`.
pub(super) fn socket_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&INIT, args)?;
    let this = b.req(0);
    let mut family = b.or(1, || int(-1));
    let mut sock_type = b.or(2, || int(-1));
    let mut proto = b.or(3, || int(-1));
    let fileno = b.or_none(4);
    // For user code address family and type values are IntEnum members, but
    // for the underlying _socket.socket they're just integers.
    if fileno.is_none() {
        let minus_one = int(-1);
        if equals(interp, &family, &minus_one)? {
            family = global("AF_INET")?;
        }
        if equals(interp, &sock_type, &minus_one)? {
            sock_type = global("SOCK_STREAM")?;
        }
        if equals(interp, &proto, &minus_one)? {
            proto = int(0);
        }
    }
    crate::builtin_modules::_socket::c_init(
        interp,
        &[
            pos(this.clone()),
            pos(family),
            pos(sock_type),
            pos(proto),
            pos(fileno),
        ],
    )?;
    set_attr(interp, &this, "_io_refs", int(0))?;
    set_attr(interp, &this, "_closed", Value::bool_(false))?;
    Ok(Value::none())
}

pub(super) fn socket_enter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    Ok(bind(&ENTER, args)?.req(0))
}

pub(super) fn socket_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EXIT, args)?.req(0);
    let closed = interp.get_attr(&this, "_closed")?;
    if !truthy(interp, &closed)? {
        method(interp, &this, "close", &[])?;
    }
    Ok(Value::none())
}

/// `str(value)`.
fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let text = call(
        interp,
        Value::builtin_function("str"),
        std::slice::from_ref(value),
    )?;
    Ok(str_text(&text).unwrap_or_default())
}

/// `%i` of `value`.
fn format_int(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let index = crate::builtin_modules::bz2::support::index_of(interp, value)?;
    let text = call(interp, Value::builtin_function("int"), &[index])?;
    repr_of(interp, &text)
}

/// `socket.__repr__`: the real class name and the socket address(es).
pub(super) fn socket_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&REPR, args)?.req(0);
    let closed = is_closed(interp, &this)?;
    let class = class_of(interp, &this)?;
    let module = interp.get_attr(&class, "__module__")?;
    let qualname = interp.get_attr(&class, "__qualname__")?;
    let fileno = method(interp, &this, "fileno", &[])?;
    let family = interp.get_attr(&this, "family")?;
    let sock_type = interp.get_attr(&this, "type")?;
    let proto = interp.get_attr(&this, "proto")?;
    let mut s = format!(
        "<{}.{}{} fd={}, family={}, type={}, proto={}",
        str_of(interp, &module)?,
        str_of(interp, &qualname)?,
        if closed { " [closed]" } else { "" },
        format_int(interp, &fileno)?,
        str_of(interp, &family)?,
        str_of(interp, &sock_type)?,
        format_int(interp, &proto)?,
    );
    if !closed {
        for (meth, label) in [("getsockname", "laddr"), ("getpeername", "raddr")] {
            match try_except_named(interp, &["OSError", "AttributeError"], |interp| {
                method(interp, &this, meth, &[])
            })? {
                Ok(addr) => {
                    if truthy(interp, &addr)? {
                        s.push_str(&format!(", {label}={}", str_of(interp, &addr)?));
                    }
                }
                Err(caught) => caught.leave(),
            }
        }
    }
    s.push('>');
    Ok(Value::string(s))
}

pub(super) fn socket_getstate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&GETSTATE, args)?.req(0);
    let class = class_of(interp, &this)?;
    let name = interp.get_attr(&class, "__name__")?;
    let name = repr_of(interp, &name)?;
    Err(PyError::named(
        "TypeError",
        format!("cannot pickle {name} object"),
    ))
}

/// `dup()`: a new socket object over a duplicate of the OS socket.
pub(super) fn socket_dup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&DUP, args)?.req(0);
    let fileno = method(interp, &this, "fileno", &[])?;
    let dup = global("dup")?;
    let fd = call(interp, dup, &[fileno])?;
    let class = class_of(interp, &this)?;
    let family = interp.get_attr(&this, "family")?;
    let sock_type = interp.get_attr(&this, "type")?;
    let proto = interp.get_attr(&this, "proto")?;
    let sock = call_kw(
        interp,
        class,
        &[family, sock_type, proto],
        &[("fileno", fd)],
    )?;
    let timeout = method(interp, &this, "gettimeout", &[])?;
    method(interp, &sock, "settimeout", &[timeout])?;
    Ok(sock)
}

/// `accept()` -> `(socket object, address info)`.
pub(super) fn socket_accept(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&ACCEPT, args)?.req(0);
    let pair = method(interp, &this, "_accept", &[])?;
    let items = interp.collect_iterable(&pair)?;
    let [fd, addr]: [Value; 2] = items
        .try_into()
        .map_err(|_| PyError::named("ValueError", "_accept() must return a pair"))?;
    let class = global("socket")?;
    let family = interp.get_attr(&this, "family")?;
    let sock_type = interp.get_attr(&this, "type")?;
    let proto = interp.get_attr(&this, "proto")?;
    let sock = call_kw(
        interp,
        class,
        &[family, sock_type, proto],
        &[("fileno", fd)],
    )?;
    // Issue #7995: if no default timeout is set and the listening socket had
    // a (non-zero) timeout, force the new socket in blocking mode.
    let getdefaulttimeout = global("getdefaulttimeout")?;
    let default = call(interp, getdefaulttimeout, &[])?;
    if default.is_none() {
        let timeout = method(interp, &this, "gettimeout", &[])?;
        if truthy(interp, &timeout)? {
            method(interp, &sock, "setblocking", &[Value::bool_(true)])?;
        }
    }
    Ok(Value::tuple(vec![sock, addr]))
}

/// `io.text_encoding(encoding)`.
fn text_encoding(interp: &mut Interpreter, encoding: Value) -> Result<Value> {
    if !encoding.is_none() {
        return Ok(encoding);
    }
    let sys = interp.load_module("sys")?;
    let flags = interp.get_attr(&sys, "flags")?;
    let utf8 = interp.get_attr(&flags, "utf8_mode")?;
    Ok(Value::string(if truthy(interp, &utf8)? {
        "utf-8"
    } else {
        "locale"
    }))
}

/// `makefile(mode="r", buffering=None, *, encoding=None, errors=None,
/// newline=None)`.
pub(super) fn socket_makefile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&MAKEFILE, args)?;
    let this = b.req(0);
    let mode_val = b.or(1, || Value::string("r"));
    let buffering = b.or_none(2);
    let encoding = b.or_none(3);
    let errors = b.or_none(4);
    let newline = b.or_none(5);
    let mode = match str_text(&mode_val) {
        Some(mode) if mode.chars().all(|c| matches!(c, 'r' | 'w' | 'b')) => mode,
        _ => {
            let shown = repr_of(interp, &mode_val)?;
            return Err(PyError::named(
                "ValueError",
                format!("invalid mode {shown} (only r, w, b allowed)"),
            ));
        }
    };
    let writing = mode.contains('w');
    let reading = mode.contains('r') || !writing;
    let binary = mode.contains('b');
    let mut rawmode = String::new();
    if reading {
        rawmode.push('r');
    }
    if writing {
        rawmode.push('w');
    }
    let socket_io = global("SocketIO")?;
    let raw = call(interp, socket_io, &[this.clone(), Value::string(rawmode)])?;
    let refs = interp.get_attr(&this, "_io_refs")?;
    let refs = interp.eval_binary(refs, BinaryOp::Add, int(1))?;
    set_attr(interp, &this, "_io_refs", refs)?;
    let mut buffering = if buffering.is_none() {
        int(-1)
    } else {
        buffering
    };
    if compare(interp, &buffering, BinaryOp::Lt, &int(0))? {
        let io = global("io")?;
        buffering = interp.get_attr(&io, "DEFAULT_BUFFER_SIZE")?;
    }
    if equals(interp, &buffering, &int(0))? {
        if !binary {
            // CPython's `raw` dies with the frame here, and its finalizer
            // (`IOBase.__del__` -> `close()`) releases the `_io_refs` count.
            method(interp, &raw, "close", &[])?;
            return Err(PyError::named(
                "ValueError",
                "unbuffered streams must be binary",
            ));
        }
        return Ok(raw);
    }
    let (reader, writer, rwpair) = buffered_classes()?;
    let buffer = if reading && writing {
        call(
            interp,
            Value::py_class(rwpair),
            &[raw.clone(), raw, buffering],
        )?
    } else if reading {
        call(interp, Value::py_class(reader), &[raw, buffering])?
    } else {
        call(interp, Value::py_class(writer), &[raw, buffering])?
    };
    if binary {
        return Ok(buffer);
    }
    let encoding = text_encoding(interp, encoding)?;
    let wrapper = text_wrapper_class(interp)?;
    let text = call(
        interp,
        Value::py_class(wrapper),
        &[buffer, encoding, errors, newline],
    )?;
    set_attr(interp, &text, "mode", Value::string(mode))?;
    Ok(text)
}

// ── sendfile ─────────────────────────────────────────────────────────────────

/// `raise _GiveupOnSendfile(err)`.
fn giveup(interp: &mut Interpreter, arg: Value) -> PyError {
    match global("_GiveupOnSendfile") {
        Ok(class) => raise(interp, class, &[arg]),
        Err(err) => err,
    }
}

/// `_check_sendfile_params(file, offset, count)`.
pub(super) fn check_sendfile_params(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&CHECK_SENDFILE, args)?;
    let this = b.req(0);
    let file = b.req(1);
    let count = b.req(3);
    check_params(interp, &this, &file, &count)?;
    Ok(Value::none())
}

fn check_params(interp: &mut Interpreter, this: &Value, file: &Value, count: &Value) -> Result<()> {
    let mode = getattr_opt(interp, file, "mode")?.unwrap_or_else(|| Value::string("b"));
    let has_b = interp.eval_in(mode, Value::string("b"))?;
    if !truthy(interp, &has_b)? {
        return Err(PyError::named(
            "ValueError",
            "file should be opened in binary mode",
        ));
    }
    let sock_type = interp.get_attr(this, "type")?;
    let stream = global("SOCK_STREAM")?;
    let masked = interp.eval_binary(sock_type, BinaryOp::BitAnd, stream)?;
    if !truthy(interp, &masked)? {
        return Err(PyError::named(
            "ValueError",
            "only SOCK_STREAM type sockets are supported",
        ));
    }
    if !count.is_none() {
        if !is_int(count) {
            let shown = repr_of(interp, count)?;
            return Err(PyError::named(
                "TypeError",
                format!("count must be a positive integer (got {shown})"),
            ));
        }
        if compare(interp, count, BinaryOp::Le, &int(0))? {
            let shown = repr_of(interp, count)?;
            return Err(PyError::named(
                "ValueError",
                format!("count must be a positive integer (got {shown})"),
            ));
        }
    }
    Ok(())
}

/// `_sendfile_use_sendfile(file, offset=0, count=None)`: `os.sendfile()`
/// on a regular file, giving up (to `send()`) otherwise.
pub(super) fn sendfile_use_sendfile(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&USE_SENDFILE, args)?;
    let this = b.req(0);
    let file = b.req(1);
    let offset = b.or(2, || int(0));
    let count = b.or_none(3);
    let os = global("os")?;
    let Some(os_sendfile) = getattr_opt(interp, &os, "sendfile")? else {
        return Err(giveup(
            interp,
            Value::string("os.sendfile() not available on this platform"),
        ));
    };
    check_params(interp, &this, &file, &count)?;
    let sockno = method(interp, &this, "fileno", &[])?;
    let fileno = match try_except_named(interp, &["AttributeError", "UnsupportedOperation"], |i| {
        method(i, &file, "fileno", &[])
    })? {
        Ok(fileno) => fileno,
        Err(caught) => {
            let exc = caught.exc.clone();
            caught.leave();
            return Err(giveup(interp, exc));
        }
    };
    let fstat = interp.get_attr(&os, "fstat")?;
    let fsize = match try_except_named(interp, &["OSError"], |i| {
        let st = call(i, fstat, std::slice::from_ref(&fileno))?;
        i.get_attr(&st, "st_size")
    })? {
        Ok(size) => size,
        Err(caught) => {
            let exc = caught.exc.clone();
            caught.leave();
            return Err(giveup(interp, exc));
        }
    };
    if !truthy(interp, &fsize)? {
        return Ok(int(0));
    }
    // Truncate to 1GiB to avoid OverflowError, see bpo-38319.
    let wanted = if truthy(interp, &count)? {
        count.clone()
    } else {
        fsize
    };
    let min = Value::builtin_function("min");
    let mut blocksize = call(interp, min.clone(), &[wanted, int(1 << 30)])?;
    let timeout = method(interp, &this, "gettimeout", &[])?;
    if equals(interp, &timeout, &int(0))? {
        return Err(PyError::named(
            "ValueError",
            "non-blocking sockets are not supported",
        ));
    }
    let selectors = global("selectors")?;
    let selector_class = match getattr_opt(interp, &selectors, "PollSelector")? {
        Some(class) => class,
        None => interp.get_attr(&selectors, "SelectSelector")?,
    };
    let selector = call(interp, selector_class, &[])?;
    let event_write = interp.get_attr(&selectors, "EVENT_WRITE")?;
    method(
        interp,
        &selector,
        "register",
        &[sockno.clone(), event_write],
    )?;
    let mut offset = offset;
    let mut total_sent = int(0);
    let result = (|| -> Result<Value> {
        loop {
            if truthy(interp, &timeout)? {
                let ready = method(interp, &selector, "select", std::slice::from_ref(&timeout))?;
                if !truthy(interp, &ready)? {
                    return Err(raise_builtin(
                        interp,
                        "TimeoutError",
                        &[Value::string("timed out")],
                    ));
                }
            }
            if truthy(interp, &count)? {
                let left = interp.eval_binary(count.clone(), BinaryOp::Sub, total_sent.clone())?;
                blocksize = call(interp, min.clone(), &[left, blocksize.clone()])?;
                if compare(interp, &blocksize, BinaryOp::Le, &int(0))? {
                    break;
                }
            }
            let sent = match try_catch(interp, |i| {
                call(
                    i,
                    os_sendfile.clone(),
                    &[
                        sockno.clone(),
                        fileno.clone(),
                        offset.clone(),
                        blocksize.clone(),
                    ],
                )
            })? {
                Ok(sent) => sent,
                Err(caught) if caught.is("BlockingIOError") => {
                    caught.leave();
                    if !truthy(interp, &timeout)? {
                        // Block until the socket is ready to send some data.
                        method(interp, &selector, "select", &[])?;
                    }
                    continue;
                }
                Err(caught) if caught.is("OSError") => {
                    if equals(interp, &total_sent, &int(0))? {
                        let exc = caught.exc.clone();
                        caught.leave();
                        return Err(giveup(interp, exc));
                    }
                    let exc = caught.exc.clone();
                    caught.leave();
                    let _ = interp.assign_attr(exc.clone(), "__cause__", Value::none());
                    let _ =
                        interp.assign_attr(exc.clone(), "__suppress_context__", Value::bool_(true));
                    return Err(PyError::raised(exc));
                }
                Err(caught) => return Err(caught.reraise()),
            };
            if equals(interp, &sent, &int(0))? {
                break;
            }
            offset = interp.eval_binary(offset.clone(), BinaryOp::Add, sent.clone())?;
            total_sent = interp.eval_binary(total_sent.clone(), BinaryOp::Add, sent)?;
        }
        Ok(total_sent.clone())
    })();
    if compare(interp, &total_sent, BinaryOp::Gt, &int(0))? && hasattr(interp, &file, "seek")? {
        method(interp, &file, "seek", &[offset])?;
    }
    result
}

/// `_sendfile_use_send(file, offset=0, count=None)`: `file.read()` plus
/// `self.send()`.
pub(super) fn sendfile_use_send(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&USE_SEND, args)?;
    let this = b.req(0);
    let file = b.req(1);
    let offset = b.or(2, || int(0));
    let count = b.or_none(3);
    method(
        interp,
        &this,
        "_check_sendfile_params",
        &[file.clone(), offset.clone(), count.clone()],
    )?;
    let timeout = method(interp, &this, "gettimeout", &[])?;
    if equals(interp, &timeout, &int(0))? {
        return Err(PyError::named(
            "ValueError",
            "non-blocking sockets are not supported",
        ));
    }
    if truthy(interp, &offset)? {
        method(interp, &file, "seek", std::slice::from_ref(&offset))?;
    }
    let min = Value::builtin_function("min");
    let mut blocksize = if truthy(interp, &count)? {
        call(interp, min.clone(), &[count.clone(), int(8192)])?
    } else {
        int(8192)
    };
    let file_read = interp.get_attr(&file, "read")?;
    let sock_send = interp.get_attr(&this, "send")?;
    let memoryview = Value::builtin_function("memoryview");
    let len = Value::builtin_function("len");
    let mut total_sent = int(0);
    let result = (|| -> Result<()> {
        loop {
            if truthy(interp, &count)? {
                let left = interp.eval_binary(count.clone(), BinaryOp::Sub, total_sent.clone())?;
                blocksize = call(interp, min.clone(), &[left, blocksize.clone()])?;
                if compare(interp, &blocksize, BinaryOp::Le, &int(0))? {
                    break;
                }
            }
            let chunk = call(interp, file_read.clone(), &[blocksize.clone()])?;
            let mut data = call(interp, memoryview.clone(), &[chunk])?;
            if !truthy(interp, &data)? {
                break; // EOF
            }
            loop {
                let sent = match try_catch(interp, |i| {
                    call(i, sock_send.clone(), std::slice::from_ref(&data))
                })? {
                    Ok(sent) => sent,
                    Err(caught) if caught.is("BlockingIOError") => {
                        caught.leave();
                        continue;
                    }
                    Err(caught) => return Err(caught.reraise()),
                };
                total_sent = interp.eval_binary(total_sent.clone(), BinaryOp::Add, sent.clone())?;
                let data_len = call(interp, len.clone(), std::slice::from_ref(&data))?;
                if compare(interp, &sent, BinaryOp::Lt, &data_len)? {
                    let slice = call(
                        interp,
                        Value::builtin_function("slice"),
                        &[sent, Value::none()],
                    )?;
                    data = crate::builtin_modules::operator::getitem_value(interp, data, slice)?;
                } else {
                    break;
                }
            }
        }
        Ok(())
    })();
    if compare(interp, &total_sent, BinaryOp::Gt, &int(0))? && hasattr(interp, &file, "seek")? {
        let position = interp.eval_binary(offset, BinaryOp::Add, total_sent.clone())?;
        method(interp, &file, "seek", &[position])?;
    }
    result?;
    Ok(total_sent)
}

/// `sendfile(file[, offset[, count]])`.
pub(super) fn socket_sendfile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SENDFILE, args)?;
    let this = b.req(0);
    let file = b.req(1);
    let offset = b.or(2, || int(0));
    let count = b.or_none(3);
    let giveup_class = global("_GiveupOnSendfile")?;
    let call_args = [file, offset, count];
    match try_catch(interp, |i| {
        method(i, &this, "_sendfile_use_sendfile", &call_args)
    })? {
        Ok(sent) => Ok(sent),
        Err(caught) => {
            let is_giveup = match (caught.exc.kind(), giveup_class.kind()) {
                (ValueKind::PyInstance(inst), ValueKind::PyClass(class)) => {
                    let exc_class = std::rc::Rc::clone(&inst.borrow().class);
                    crate::interpreter::class_is_subclass_of(&exc_class, class)
                }
                _ => false,
            };
            if !is_giveup {
                return Err(caught.reraise());
            }
            caught.leave();
            method(interp, &this, "_sendfile_use_send", &call_args)
        }
    }
}

// ── The close protocol ───────────────────────────────────────────────────────

/// `_decref_socketios()`: a `SocketIO` of this socket closed.
pub(super) fn decref_socketios(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&DECREF, args)?.req(0);
    let refs = interp.get_attr(&this, "_io_refs")?;
    if compare(interp, &refs, BinaryOp::Gt, &int(0))? {
        let refs = interp.eval_binary(refs, BinaryOp::Sub, int(1))?;
        set_attr(interp, &this, "_io_refs", refs)?;
    }
    let closed = interp.get_attr(&this, "_closed")?;
    if truthy(interp, &closed)? {
        method(interp, &this, "close", &[])?;
    }
    Ok(Value::none())
}

/// `_real_close(self, _ss=_socket.socket)`: `_ss.close(self)`.
pub(super) fn real_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&REAL_CLOSE, args)?;
    let this = b.req(0);
    match b.or_none(1) {
        ss if ss.is_none() => crate::builtin_modules::_socket::c_close(interp, &[pos(this)]),
        ss => {
            let close = interp.get_attr(&ss, "close")?;
            call(interp, close, &[this])
        }
    }
}

/// `close()`: the OS socket closes once no `makefile()` stream uses it.
pub(super) fn socket_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&CLOSE, args)?.req(0);
    set_attr(interp, &this, "_closed", Value::bool_(true))?;
    let refs = interp.get_attr(&this, "_io_refs")?;
    if compare(interp, &refs, BinaryOp::Le, &int(0))? {
        method(interp, &this, "_real_close", &[])?;
    }
    Ok(Value::none())
}

/// `detach()`.
pub(super) fn socket_detach(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&DETACH, args)?.req(0);
    set_attr(interp, &this, "_closed", Value::bool_(true))?;
    crate::builtin_modules::_socket::c_detach(interp, &[pos(this)])
}

/// `_intenum_converter(value, enum_klass)`.
fn intenum_converter(interp: &mut Interpreter, value: Value, enum_klass: Value) -> Result<Value> {
    match try_except_named(interp, &["ValueError"], |i| {
        call(i, enum_klass, std::slice::from_ref(&value))
    })? {
        Ok(member) => Ok(member),
        Err(caught) => {
            caught.leave();
            Ok(value)
        }
    }
}

pub(super) fn intenum_converter_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&INTENUM_CONVERTER, args)?;
    let value = b.req(0);
    let klass = b.req(1);
    intenum_converter(interp, value, klass)
}

/// The `family` property.
pub(super) fn socket_family(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let raw = crate::builtin_modules::_socket::int_attr(interp, this, "_family")?;
    let klass = global("AddressFamily")?;
    intenum_converter(interp, raw, klass)
}

/// The `type` property.
pub(super) fn socket_type(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let raw = crate::builtin_modules::_socket::int_attr(interp, this, "_type")?;
    let klass = global("SocketKind")?;
    intenum_converter(interp, raw, klass)
}

/// The OS handle of `fd` for the inheritable flag.
fn inheritable_fd(interp: &mut Interpreter, this: &Value) -> Result<i64> {
    let fileno = method(interp, this, "fileno", &[])?;
    int_i64(&fileno).ok_or_else(|| PyError::named("OverflowError", "fd out of range"))
}

/// `get_inheritable()`: the handle (Windows) / descriptor inheritable flag.
pub(super) fn get_inheritable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&GET_INHERITABLE, args)?.req(0);
    let fd = inheritable_fd(interp, &this)?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
        let mut flags: u32 = 0;
        // SAFETY: a socket is a kernel handle; an invalid one makes the call
        // fail with an error.
        if unsafe { GetHandleInformation(fd as usize as HANDLE, &mut flags) } == 0 {
            return Err(PyError::from_io_error(
                &std::io::Error::last_os_error(),
                None,
            ));
        }
        Ok(Value::bool_((flags & HANDLE_FLAG_INHERIT) != 0))
    }
    #[cfg(not(windows))]
    {
        let os = global("os")?;
        let f = interp.get_attr(&os, "get_inheritable")?;
        call(interp, f, &[int(fd)])
    }
}

/// `set_inheritable(inheritable)`.
pub(super) fn set_inheritable(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_INHERITABLE, args)?;
    let this = b.req(0);
    let inheritable = b.req(1);
    let fd = inheritable_fd(interp, &this)?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation};
        let on = truthy(interp, &inheritable)?;
        // SAFETY: as in `get_inheritable`.
        let ok = unsafe {
            SetHandleInformation(
                fd as usize as HANDLE,
                HANDLE_FLAG_INHERIT,
                if on { HANDLE_FLAG_INHERIT } else { 0 },
            )
        };
        if ok == 0 {
            return Err(PyError::from_io_error(
                &std::io::Error::last_os_error(),
                None,
            ));
        }
        Ok(Value::none())
    }
    #[cfg(not(windows))]
    {
        let os = global("os")?;
        let f = interp.get_attr(&os, "set_inheritable")?;
        call(interp, f, &[int(fd), inheritable])
    }
}

// ── Module functions ─────────────────────────────────────────────────────────

/// `fromfd(fd, family, type[, proto])`.
pub(super) fn fromfd(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&FROMFD, args)?;
    let fd = b.req(0);
    let family = b.req(1);
    let sock_type = b.req(2);
    let proto = b.or(3, || int(0));
    let dup = global("dup")?;
    let nfd = call(interp, dup, &[fd])?;
    let socket = global("socket")?;
    call(interp, socket, &[family, sock_type, proto, nfd])
}

/// `fromshare(info)`: a socket object from the bytes `socket.share(pid)`
/// returned (Windows).
#[cfg(windows)]
pub(super) fn fromshare(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let info = bind(&FROMSHARE, args)?.req(0);
    let socket = global("socket")?;
    call(interp, socket, &[int(0), int(0), int(0), info])
}

/// `socketpair(family=AF_INET, type=SOCK_STREAM, proto=0)`: a connected
/// pair over the loopback interface (the source's fallback when `_socket`
/// has no `socketpair()`).
pub(super) fn socketpair(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SOCKETPAIR, args)?;
    let af_inet = global("AF_INET")?;
    let af_inet6 = global("AF_INET6")?;
    let sock_stream = global("SOCK_STREAM")?;
    let family = b.or(0, || af_inet.clone());
    let sock_type = b.or(1, || sock_stream.clone());
    let proto = b.or(2, || int(0));
    let host = if equals(interp, &family, &af_inet)? {
        global("_LOCALHOST")?
    } else if equals(interp, &family, &af_inet6)? {
        global("_LOCALHOST_V6")?
    } else {
        return Err(PyError::named(
            "ValueError",
            "Only AF_INET and AF_INET6 socket address families are supported",
        ));
    };
    if !equals(interp, &sock_type, &sock_stream)? {
        return Err(PyError::named(
            "ValueError",
            "Only SOCK_STREAM socket type is supported",
        ));
    }
    if !equals(interp, &proto, &int(0))? {
        return Err(PyError::named(
            "ValueError",
            "Only protocol zero is supported",
        ));
    }
    let socket = global("socket")?;
    let triple = [family, sock_type, proto];
    let lsock = call(interp, socket.clone(), &triple)?;
    let result = (|| -> Result<Value> {
        method(interp, &lsock, "bind", &[Value::tuple(vec![host, int(0)])])?;
        method(interp, &lsock, "listen", &[])?;
        // On IPv6, ignore flow_info and scope_id.
        let name = method(interp, &lsock, "getsockname", &[])?;
        let items = interp.collect_iterable(&name)?;
        let (addr, port) = (items[0].clone(), items[1].clone());
        let csock = call(interp, socket.clone(), &triple)?;
        let accepted = try_catch(interp, |interp| {
            method(interp, &csock, "setblocking", &[Value::bool_(false)])?;
            match try_except_named(interp, &["BlockingIOError", "InterruptedError"], |i| {
                method(i, &csock, "connect", &[Value::tuple(vec![addr, port])])
            })? {
                Ok(_) => {}
                Err(caught) => caught.leave(),
            }
            method(interp, &csock, "setblocking", &[Value::bool_(true)])?;
            method(interp, &lsock, "accept", &[])
        })?;
        match accepted {
            Ok(pair) => {
                let items = interp.collect_iterable(&pair)?;
                Ok(Value::tuple(vec![items[0].clone(), csock]))
            }
            Err(caught) => Err(caught.handle_then_reraise(interp, |interp, _| {
                method(interp, &csock, "close", &[]).map(|_| ())
            })),
        }
    })();
    let closed = method(interp, &lsock, "close", &[]);
    let pair = result?;
    closed?;
    Ok(pair)
}

/// `getfqdn(name='')`: the fully qualified domain name of `name`.
pub(super) fn getfqdn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GETFQDN, args)?;
    let name_val = b.or(0, || Value::string(""));
    let mut name = method(interp, &name_val, "strip", &[])?;
    let text = str_text(&name).unwrap_or_default();
    if text.is_empty() || text == "0.0.0.0" || text == "::" {
        let gethostname = global("gethostname")?;
        name = call(interp, gethostname, &[])?;
    }
    let gethostbyaddr = global("gethostbyaddr")?;
    match try_except_named(interp, &["OSError"], |i| {
        call(i, gethostbyaddr, std::slice::from_ref(&name))
    })? {
        Err(caught) => {
            caught.leave();
            Ok(name)
        }
        Ok(result) => {
            let items = interp.collect_iterable(&result)?;
            let hostname = items.first().cloned().unwrap_or_else(Value::none);
            let aliases = items.get(1).cloned().unwrap_or_else(|| Value::list(vec![]));
            method(interp, &aliases, "insert", &[int(0), hostname.clone()])?;
            for alias in interp.collect_iterable(&aliases)? {
                let dotted = interp.eval_in(alias.clone(), Value::string("."))?;
                if truthy(interp, &dotted)? {
                    return Ok(alias);
                }
            }
            Ok(hostname)
        }
    }
}

/// `raise <exc> from None` for an exception object.
fn from_none(interp: &mut Interpreter, exc: Value) -> PyError {
    let _ = interp.assign_attr(exc.clone(), "__cause__", Value::none());
    let _ = interp.assign_attr(exc.clone(), "__suppress_context__", Value::bool_(true));
    PyError::raised(exc)
}

/// `create_connection(address, timeout=_GLOBAL_DEFAULT_TIMEOUT,
/// source_address=None, *, all_errors=False)`.
pub(super) fn create_connection(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let default_timeout = global("_GLOBAL_DEFAULT_TIMEOUT")?;
    let mut b = bind(&CREATE_CONNECTION, args)?;
    let address = b.req(0);
    let timeout = b.or(1, || default_timeout.clone());
    let source_address = b.or_none(2);
    let all_errors = b.or(3, || Value::bool_(false));
    let all_errors = truthy(interp, &all_errors)?;
    let items = interp.collect_iterable(&address)?;
    let [host, port]: [Value; 2] = items.try_into().map_err(|items: Vec<Value>| {
        if items.len() > 2 {
            PyError::named("ValueError", "too many values to unpack (expected 2)")
        } else {
            PyError::named(
                "ValueError",
                format!(
                    "not enough values to unpack (expected 2, got {})",
                    items.len()
                ),
            )
        }
    })?;
    let mut exceptions: Vec<Value> = Vec::new();
    let getaddrinfo = global("getaddrinfo")?;
    let stream = global("SOCK_STREAM")?;
    let infos = call(interp, getaddrinfo, &[host, port, int(0), stream])?;
    let socket = global("socket")?;
    let use_timeout = !timeout.is_identical_to(&default_timeout);
    for res in interp.collect_iterable(&infos)? {
        let fields = interp.collect_iterable(&res)?;
        if fields.len() != 5 {
            return Err(PyError::named(
                "ValueError",
                format!(
                    "not enough values to unpack (expected 5, got {})",
                    fields.len()
                ),
            ));
        }
        let (af, socktype, proto, sa) = (
            fields[0].clone(),
            fields[1].clone(),
            fields[2].clone(),
            fields[4].clone(),
        );
        let mut sock: Option<Value> = None;
        let attempt = try_catch(interp, |interp| {
            let s = call(interp, socket.clone(), &[af, socktype, proto])?;
            sock = Some(s.clone());
            if use_timeout {
                method(interp, &s, "settimeout", std::slice::from_ref(&timeout))?;
            }
            if truthy(interp, &source_address)? {
                method(interp, &s, "bind", std::slice::from_ref(&source_address))?;
            }
            method(interp, &s, "connect", &[sa])?;
            Ok(s)
        })?;
        match attempt {
            Ok(s) => return Ok(s),
            Err(caught) if caught.is("OSError") => {
                let exc = caught.exc.clone();
                caught.leave();
                if !all_errors {
                    exceptions.clear(); // raise only the last error
                }
                exceptions.push(exc);
                if let Some(s) = sock {
                    method(interp, &s, "close", &[])?;
                }
            }
            Err(caught) => return Err(caught.reraise()),
        }
    }
    if exceptions.is_empty() {
        return Err(raise_builtin(
            interp,
            "OSError",
            &[Value::string("getaddrinfo returns an empty list")],
        ));
    }
    if !all_errors {
        return Err(PyError::raised(exceptions.swap_remove(0)));
    }
    Err(raise_builtin(
        interp,
        "ExceptionGroup",
        &[
            Value::string("create_connection failed"),
            Value::list(exceptions),
        ],
    ))
}

/// `has_dualstack_ipv6()`.
pub(super) fn has_dualstack_ipv6(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind(&HAS_DUALSTACK, args)?;
    let has_ipv6 = global("has_ipv6")?;
    let c_module = global("_socket")?;
    if !truthy(interp, &has_ipv6)?
        || !hasattr(interp, &c_module, "IPPROTO_IPV6")?
        || !hasattr(interp, &c_module, "IPV6_V6ONLY")?
    {
        return Ok(Value::bool_(false));
    }
    let socket = global("socket")?;
    let af_inet6 = global("AF_INET6")?;
    let stream = global("SOCK_STREAM")?;
    let level = global("IPPROTO_IPV6")?;
    let option = global("IPV6_V6ONLY")?;
    match try_except_named(interp, &["OSError"], |interp| {
        let sock = call(interp, socket, &[af_inet6, stream])?;
        let set = method(interp, &sock, "setsockopt", &[level, option, int(0)]);
        method(interp, &sock, "close", &[])?;
        set.map(|_| Value::bool_(true))
    })? {
        Ok(v) => Ok(v),
        Err(caught) => {
            caught.leave();
            Ok(Value::bool_(false))
        }
    }
}

/// `create_server(address, *, family=AF_INET, backlog=None,
/// reuse_port=False, dualstack_ipv6=False)`.
pub(super) fn create_server(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let af_inet = global("AF_INET")?;
    let mut b = bind(&CREATE_SERVER, args)?;
    let address = b.req(0);
    let family = b.or(1, || af_inet.clone());
    let backlog = b.or_none(2);
    let reuse_port = b.or(3, || Value::bool_(false));
    let dualstack_ipv6 = b.or(4, || Value::bool_(false));
    let c_module = global("_socket")?;
    let reuse_port = truthy(interp, &reuse_port)?;
    if reuse_port && !hasattr(interp, &c_module, "SO_REUSEPORT")? {
        return Err(PyError::named(
            "ValueError",
            "SO_REUSEPORT not supported on this platform",
        ));
    }
    let af_inet6 = global("AF_INET6")?;
    let dualstack = truthy(interp, &dualstack_ipv6)?;
    if dualstack {
        let has = global("has_dualstack_ipv6")?;
        let has = call(interp, has, &[])?;
        if !truthy(interp, &has)? {
            return Err(PyError::named(
                "ValueError",
                "dualstack_ipv6 not supported on this platform",
            ));
        }
        if !equals(interp, &family, &af_inet6)? {
            return Err(PyError::named(
                "ValueError",
                "dualstack_ipv6 requires AF_INET6 family",
            ));
        }
    }
    let socket = global("socket")?;
    let stream = global("SOCK_STREAM")?;
    let sock = call(interp, socket, &[family.clone(), stream])?;
    let body = try_catch(interp, |interp| {
        let os = global("os")?;
        let os_name = interp.get_attr(&os, "name")?;
        let os_name = str_text(&os_name).unwrap_or_default();
        if os_name != "nt" && os_name != "cygwin" && hasattr(interp, &c_module, "SO_REUSEADDR")? {
            let level = global("SOL_SOCKET")?;
            let option = global("SO_REUSEADDR")?;
            match try_except_named(interp, &["OSError"], |i| {
                method(i, &sock, "setsockopt", &[level, option, int(1)])
            })? {
                Ok(_) => {}
                // Fail later on bind(), for platforms which may not support
                // this option.
                Err(caught) => caught.leave(),
            }
        }
        if reuse_port {
            let level = global("SOL_SOCKET")?;
            let option = global("SO_REUSEPORT")?;
            method(interp, &sock, "setsockopt", &[level, option, int(1)])?;
        }
        let has_ipv6 = global("has_ipv6")?;
        if truthy(interp, &has_ipv6)? && equals(interp, &family, &af_inet6)? {
            if dualstack {
                let level = global("IPPROTO_IPV6")?;
                let option = global("IPV6_V6ONLY")?;
                method(interp, &sock, "setsockopt", &[level, option, int(0)])?;
            } else if hasattr(interp, &c_module, "IPV6_V6ONLY")?
                && hasattr(interp, &c_module, "IPPROTO_IPV6")?
            {
                let level = global("IPPROTO_IPV6")?;
                let option = global("IPV6_V6ONLY")?;
                method(interp, &sock, "setsockopt", &[level, option, int(1)])?;
            }
        }
        match try_except_named(interp, &["OSError"], |i| {
            method(i, &sock, "bind", std::slice::from_ref(&address))
        })? {
            Ok(_) => {}
            Err(caught) => {
                let err = caught.exc.clone();
                caught.leave();
                let strerror = interp.get_attr(&err, "strerror")?;
                let errno = interp.get_attr(&err, "errno")?;
                let msg = format!(
                    "{} (while attempting to bind on address {})",
                    str_of(interp, &strerror)?,
                    repr_of(interp, &address)?
                );
                let new = call(
                    interp,
                    Value::py_class(
                        crate::interpreter::lookup_exc_class("OSError")
                            .ok_or_else(|| PyError::runtime("OSError is missing".into()))?,
                    ),
                    &[errno, Value::string(msg)],
                )?;
                return Err(from_none(interp, new));
            }
        }
        if backlog.is_none() {
            method(interp, &sock, "listen", &[])?;
        } else {
            method(interp, &sock, "listen", std::slice::from_ref(&backlog))?;
        }
        Ok(())
    })?;
    match body {
        Ok(()) => Ok(sock),
        Err(caught) if caught.is("OSError") => Err(caught
            .handle_then_reraise(interp, |interp, _| {
                method(interp, &sock, "close", &[]).map(|_| ())
            })),
        Err(caught) => Err(caught.reraise()),
    }
}

/// `getaddrinfo(host, port, family=0, type=0, proto=0, flags=0)`: the
/// `_socket` results with the family and socket type as enum members.
pub(super) fn getaddrinfo(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GETADDRINFO, args)?;
    let host = b.req(0);
    let port = b.req(1);
    let family = b.or(2, || int(0));
    let sock_type = b.or(3, || int(0));
    let proto = b.or(4, || int(0));
    let flags = b.or(5, || int(0));
    let c_module = global("_socket")?;
    let c_getaddrinfo = interp.get_attr(&c_module, "getaddrinfo")?;
    let raw = call(
        interp,
        c_getaddrinfo,
        &[host, port, family, sock_type, proto, flags],
    )?;
    let address_family = global("AddressFamily")?;
    let socket_kind = global("SocketKind")?;
    let mut out = Vec::new();
    for res in interp.collect_iterable(&raw)? {
        let ValueKind::Tuple(items) = res.kind() else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "cannot unpack non-iterable {} object",
                    value_type_name_str(&res)
                ),
            ));
        };
        let items: Vec<Value> = items.to_vec();
        let af = intenum_converter(interp, items[0].clone(), address_family.clone())?;
        let kind = intenum_converter(interp, items[1].clone(), socket_kind.clone())?;
        out.push(Value::tuple(vec![
            af,
            kind,
            items[2].clone(),
            items[3].clone(),
            items[4].clone(),
        ]));
    }
    Ok(Value::list(out))
}
