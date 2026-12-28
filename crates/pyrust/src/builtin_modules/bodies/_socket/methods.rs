//! The methods of `_socket.socket` (`sock_methods` in `socketmodule.c`) and
//! the descriptor-level module functions (`dup`, `close`, the byte-order and
//! `inet_*` converters).
//!
//! The socket state is the instance `__dict__` (`_handle`, `_family`,
//! `_type`, `_proto`), so `ssl.SSLSocket` instances, which `ssl.rs` builds
//! with that layout, run these methods unchanged.  Arguments are parsed with
//! the C conventions (`METH_NOARGS`, `METH_O`, `PyArg_ParseTuple`) and their
//! `TypeError` wording.

use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::builtin_modules::bz2::support::{index_of, int_i64, str_text, truthy};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

use super::{
    DataIo, NEXT_SYNTHETIC_FD, SocketBackend, SocketHandleState, SocketOptions, accept_stream,
    blocking_io, closed_socket_error, connect_handle, default_timeout, extract_bytes_like,
    extract_writable_buffer, io_error_to_errno, io_error_to_socket_py, os_error, plat,
    raw_getsockopt_buf, raw_getsockopt_int, raw_listen, raw_setsockopt_buf, raw_setsockopt_int,
    resolve_socket_addr, sockaddr_to_py, timeout_to_py, udp_socket_raw, with_socket,
    with_socket_mut, wrap_socket_handle,
};
#[cfg(windows)]
use super::{raw_wsaioctl_keepalive, raw_wsaioctl_u32};

// ── Argument parsing ─────────────────────────────────────────────────────────

fn type_error(msg: String) -> PyError {
    PyError::named("TypeError", msg)
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The `"i"` format: `int` through `__index__`, in C `int` range.
pub(crate) fn c_int(interp: &mut Interpreter, value: &Value) -> Result<i32> {
    let index = index_of(interp, value)?;
    let n = int_i64(&index).ok_or_else(|| {
        PyError::named("OverflowError", "Python int too large to convert to C long")
    })?;
    if n > i64::from(i32::MAX) {
        return Err(PyError::named(
            "OverflowError",
            "signed integer is greater than maximum",
        ));
    }
    if n < i64::from(i32::MIN) {
        return Err(PyError::named(
            "OverflowError",
            "signed integer is less than minimum",
        ));
    }
    Ok(n as i32)
}

/// The `"n"` format (`Py_ssize_t`).
fn c_ssize(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    crate::builtin_modules::bz2::support::ssize_of(interp, value)
}

/// The receiver of a method call and the remaining arguments.
fn split_self(args: &[ExpandedCallArg]) -> Result<(Value, &[ExpandedCallArg])> {
    match args.split_first() {
        Some((first, rest)) if first.name.is_none() => Ok((first.value.clone(), rest)),
        _ => Err(type_error(
            "descriptor needs a '_socket.socket' object".to_string(),
        )),
    }
}

fn no_keywords(qualname: &str, rest: &[ExpandedCallArg]) -> Result<()> {
    if rest.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{qualname}() takes no keyword arguments"
        )));
    }
    Ok(())
}

/// `METH_NOARGS` method: the receiver.
fn meth_noargs(name: &str, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = split_self(args)?;
    no_keywords(&format!("socket.{name}"), rest)?;
    if !rest.is_empty() {
        return Err(type_error(format!(
            "socket.{name}() takes no arguments ({} given)",
            rest.len()
        )));
    }
    Ok(this)
}

/// `METH_O` method: the receiver and its argument.
fn meth_o(name: &str, args: &[ExpandedCallArg]) -> Result<(Value, Value)> {
    let (this, rest) = split_self(args)?;
    no_keywords(&format!("socket.{name}"), rest)?;
    if rest.len() != 1 {
        return Err(type_error(format!(
            "socket.{name}() takes exactly one argument ({} given)",
            rest.len()
        )));
    }
    Ok((this, rest[0].value.clone()))
}

/// `PyArg_ParseTuple` arity check: `MIN..=MAX` positional arguments.
fn tuple_slots<const MIN: usize, const MAX: usize>(
    name: &str,
    qualname: &str,
    rest: &[ExpandedCallArg],
) -> Result<[Option<Value>; MAX]> {
    no_keywords(qualname, rest)?;
    let n = rest.len();
    if n < MIN || n > MAX {
        let (how, count) = if MIN == MAX {
            ("exactly", MIN)
        } else if n < MIN {
            ("at least", MIN)
        } else {
            ("at most", MAX)
        };
        return Err(type_error(format!(
            "{name}() takes {how} {count} argument{} ({n} given)",
            plural(count)
        )));
    }
    let mut slots: [Option<Value>; MAX] = std::array::from_fn(|_| None);
    for (slot, arg) in slots.iter_mut().zip(rest) {
        *slot = Some(arg.value.clone());
    }
    Ok(slots)
}

/// `METH_VARARGS` method parsed with `PyArg_ParseTuple`.
fn meth_tuple<const MIN: usize, const MAX: usize>(
    name: &str,
    args: &[ExpandedCallArg],
) -> Result<(Value, [Option<Value>; MAX])> {
    let (this, rest) = split_self(args)?;
    let slots = tuple_slots::<MIN, MAX>(name, &format!("socket.{name}"), rest)?;
    Ok((this, slots))
}

/// A module function parsed with `PyArg_ParseTuple`.
pub(crate) fn parse_tuple<const MIN: usize, const MAX: usize>(
    name: &str,
    args: &[ExpandedCallArg],
) -> Result<[Option<Value>; MAX]> {
    tuple_slots::<MIN, MAX>(name, name, args)
}

/// A `METH_NOARGS` module function.
pub(crate) fn module_noargs(name: &str, args: &[ExpandedCallArg]) -> Result<()> {
    no_keywords(name, args)?;
    if !args.is_empty() {
        return Err(type_error(format!(
            "{name}() takes no arguments ({} given)",
            args.len()
        )));
    }
    Ok(())
}

/// A `METH_O` module function's argument.
pub(crate) fn module_one(name: &str, args: &[ExpandedCallArg]) -> Result<Value> {
    no_keywords(name, args)?;
    if args.len() != 1 {
        return Err(type_error(format!(
            "{name}() takes exactly one argument ({} given)",
            args.len()
        )));
    }
    Ok(args[0].value.clone())
}

/// `recv_into()` / `recvfrom_into()` (`PyArg_ParseTupleAndKeywords`).
fn meth_kw(
    name: &str,
    params: &[&str],
    required: usize,
    args: &[ExpandedCallArg],
) -> Result<(Value, Vec<Option<Value>>)> {
    let (this, rest) = split_self(args)?;
    let slots = crate::builtin_modules::json::args::parse_c(name, params, required, rest)?;
    Ok((this, slots))
}

// ── Socket state access ──────────────────────────────────────────────────────

/// `self._handle`: the native socket of a `_socket.socket` instance.
pub(crate) fn handle_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    if let ValueKind::PyInstance(inst) = this.kind()
        && let Some(handle) = inst.borrow().attrs.get_cloned("_handle")
    {
        return Ok(handle);
    }
    match crate::builtin_modules::bz2::support::getattr_opt(interp, this, "_handle")? {
        Some(handle) => Ok(handle),
        None => Err(closed_socket_error()),
    }
}

/// `self.<name>` for the `family` / `type` / `proto` members.
pub(crate) fn int_attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    if let ValueKind::PyInstance(inst) = this.kind()
        && let Some(value) = inst.borrow().attrs.get_cloned(name)
    {
        return Ok(value);
    }
    match crate::builtin_modules::bz2::support::getattr_opt(interp, this, name)? {
        Some(value) => Ok(value),
        None => Ok(Value::int(-1)),
    }
}

/// The `timeout` member.
pub(crate) fn timeout_of(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let handle = handle_of(interp, this)?;
    with_socket(&handle, |sock| Ok(timeout_to_py(sock.timeout)))
}

fn set_socket_attrs(this: &Value, handle: Value, family: i64, sock_type: i64, proto: i64) {
    if let ValueKind::PyInstance(inst) = this.kind() {
        let mut inst = inst.borrow_mut();
        inst.attrs.insert("_handle", handle);
        inst.attrs.insert("_family", Value::int(family));
        inst.attrs.insert("_type", Value::int(sock_type));
        inst.attrs.insert("_proto", Value::int(proto));
    }
}

/// A `socket.socket` instance over `handle`, built without running
/// `__init__` (`ssl.SSLSocket.unwrap()`).
pub(crate) fn wrap_handle_as_socket(
    interp: &mut Interpreter,
    handle: Value,
    family: Value,
    sock_type: Value,
    proto: Value,
) -> Result<Value> {
    let module = interp.load_module("socket")?;
    let class = interp.get_attr(&module, "socket")?;
    let ValueKind::PyClass(class) = class.kind() else {
        return Err(PyError::runtime("socket.socket is not a class".to_string()));
    };
    let mut attrs = InstanceAttrs::new();
    attrs.insert("_handle", handle);
    attrs.insert("_family", family);
    attrs.insert("_type", sock_type);
    attrs.insert("_proto", proto);
    attrs.insert("_io_refs", Value::int(0));
    attrs.insert("_closed", Value::bool_(false));
    Ok(Value::py_instance(std::rc::Rc::new(
        std::cell::RefCell::new(PyInstance {
            class: std::rc::Rc::clone(class),
            attrs,
        }),
    )))
}

// ── Timeouts ─────────────────────────────────────────────────────────────────

/// The `float` value of an exact or subclassed `float`.
fn float_value(value: &Value) -> Option<f64> {
    if let ValueKind::Float(f) = value.kind() {
        return Some(f);
    }
    crate::interpreter::builtin_data_backing(value).and_then(|b| match b.kind() {
        ValueKind::Float(f) => Some(f),
        _ => None,
    })
}

/// `socket_parse_timeout()`: `None` (blocking) or a non-negative timeout,
/// converted like `_PyTime_FromSecondsObject(..., _PyTime_ROUND_TIMEOUT)`.
pub(crate) fn parse_timeout(interp: &mut Interpreter, value: &Value) -> Result<Option<Duration>> {
    if value.is_none() {
        return Ok(None);
    }
    let out_of_range = || PyError::named("ValueError", "Timeout value out of range");
    let ns: i128 = if let Some(f) = float_value(value) {
        if f.is_nan() {
            return Err(PyError::named(
                "ValueError",
                "Invalid value NaN (not a number)",
            ));
        }
        let d = f * 1e9;
        // _PyTime_ROUND_UP: away from zero.
        let d = if d >= 0.0 { d.ceil() } else { d.floor() };
        if !(-9.223_372_036_854_776e18..9.223_372_036_854_776e18).contains(&d) {
            return Err(PyError::named(
                "OverflowError",
                "timestamp out of range for platform time_t",
            ));
        }
        d as i128
    } else {
        let index = index_of(interp, value)?;
        let secs = int_i64(&index).ok_or_else(|| {
            PyError::named(
                "OverflowError",
                "timestamp too large to convert to C _PyTime_t",
            )
        })?;
        i128::from(secs) * 1_000_000_000
    };
    if ns < 0 {
        return Err(out_of_range());
    }
    if ns > i128::from(i64::MAX) {
        return Err(PyError::named(
            "OverflowError",
            "timestamp too large to convert to C _PyTime_t",
        ));
    }
    Ok(Some(Duration::from_nanos(ns as u64)))
}

// ── Construction ─────────────────────────────────────────────────────────────

/// A fresh (not yet bound) socket of `family` / `sock_type` / `proto`.
fn new_state(family: i64, sock_type: i64, proto: i64) -> Result<SocketHandleState> {
    super::resolver::ensure_winsock();
    #[cfg(unix)]
    if family == plat::AF_UNIX {
        if sock_type != plat::SOCK_STREAM {
            return Err(os_error_code(plat::ESOCKTNOSUPPORT));
        }
        if proto != 0 {
            return Err(os_error_code(plat::EPROTONOSUPPORT));
        }
        return Ok(SocketHandleState {
            family,
            sock_type,
            proto,
            synthetic_fd: NEXT_SYNTHETIC_FD.fetch_add(1, Ordering::Relaxed),
            timeout: default_timeout(),
            opts: SocketOptions::default(),
            backend: SocketBackend::UnboundUnix,
        });
    }
    if family != plat::AF_INET && family != plat::AF_INET6 {
        return Err(os_error_code(plat::EAFNOSUPPORT));
    }
    let backend = match sock_type {
        t if t == plat::SOCK_STREAM => SocketBackend::UnboundTcp,
        t if t == plat::SOCK_DGRAM => SocketBackend::UnboundUdp,
        _ => return Err(os_error_code(plat::ESOCKTNOSUPPORT)),
    };
    if proto != 0
        && !((sock_type == plat::SOCK_STREAM && proto == plat::IPPROTO_TCP)
            || (sock_type == plat::SOCK_DGRAM && proto == plat::IPPROTO_UDP))
    {
        return Err(os_error_code(plat::EPROTONOSUPPORT));
    }
    let state = SocketHandleState {
        family,
        sock_type,
        proto,
        synthetic_fd: NEXT_SYNTHETIC_FD.fetch_add(1, Ordering::Relaxed),
        timeout: default_timeout(),
        opts: SocketOptions::default(),
        backend,
    };
    Ok(state)
}

/// The `OSError` subclass and text of the OS error `code`.
fn os_error_code(code: i64) -> PyError {
    PyError::from_io_error(&std::io::Error::from_raw_os_error(code as i32), None)
}

#[cfg(unix)]
type RawSock = std::os::fd::RawFd;
#[cfg(windows)]
type RawSock = std::os::windows::io::RawSocket;

fn raw_sock(fd: i64) -> RawSock {
    fd as RawSock
}

#[cfg(unix)]
fn stream_from_raw(fd: i64) -> TcpStream {
    use std::os::fd::FromRawFd;
    // SAFETY: the caller transfers ownership of the open descriptor `fd`.
    unsafe { TcpStream::from_raw_fd(raw_sock(fd)) }
}

#[cfg(windows)]
fn stream_from_raw(fd: i64) -> TcpStream {
    use std::os::windows::io::FromRawSocket;
    // SAFETY: the caller transfers ownership of the open socket `fd`.
    unsafe { TcpStream::from_raw_socket(raw_sock(fd)) }
}

#[cfg(unix)]
fn into_raw<T: std::os::fd::IntoRawFd>(obj: T) -> i64 {
    i64::from(obj.into_raw_fd())
}

#[cfg(windows)]
fn into_raw<T: std::os::windows::io::IntoRawSocket>(obj: T) -> i64 {
    obj.into_raw_socket() as i64
}

/// `socket(family, type, proto, fileno)`: adopt the open socket `fd`,
/// detecting what the caller left as `-1` the way `sock_initobj` does.
fn state_from_fd(fd: i64, family: i64, sock_type: i64, proto: i64) -> Result<SocketHandleState> {
    super::resolver::ensure_winsock();
    #[cfg(windows)]
    if fd < 0 || fd as u64 == u64::MAX {
        return Err(PyError::named(
            "ValueError",
            "can't use invalid socket value",
        ));
    }
    #[cfg(not(windows))]
    if fd < 0 {
        return Err(PyError::named("ValueError", "negative file descriptor"));
    }
    let os_err = |e: std::io::Error| PyError::from_io_error(&e, None);
    let actual_type =
        raw_getsockopt_int(fd, plat::SOL_SOCKET as i32, plat::SO_TYPE as i32).map_err(os_err)?;
    let actual_type = i64::from(actual_type);
    let listening = actual_type == plat::SOCK_STREAM
        && raw_getsockopt_int(fd, plat::SOL_SOCKET as i32, plat::SO_ACCEPTCONN as i32)
            .map(|v| v != 0)
            .unwrap_or(false);
    #[cfg(unix)]
    {
        let is_unix = if family == plat::AF_UNIX {
            true
        } else if family == -1 {
            // SAFETY: `sockaddr_storage` is zero-initialised and passed to `getsockname`.
            let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
            let rc = unsafe {
                libc::getsockname(
                    fd as libc::c_int,
                    (&mut storage as *mut libc::sockaddr_storage).cast(),
                    &mut len,
                )
            };
            rc == 0 && i64::from(storage.ss_family) == plat::AF_UNIX
        } else {
            false
        };
        if is_unix {
            use std::os::fd::FromRawFd;
            let backend = if listening {
                // SAFETY: caller transfers ownership of the open AF_UNIX listener fd.
                let listener = unsafe { super::UnixListener::from_raw_fd(raw_sock(fd)) };
                SocketBackend::BoundUnix {
                    listener: Arc::new(listener),
                    listening: true,
                }
            } else {
                // SAFETY: caller transfers ownership of the open AF_UNIX stream fd.
                let stream = unsafe { super::UnixStream::from_raw_fd(raw_sock(fd)) };
                SocketBackend::ConnectedUnix {
                    stream: Arc::new(stream),
                }
            };
            let state = SocketHandleState {
                family: if family == -1 { plat::AF_UNIX } else { family },
                sock_type: if sock_type == -1 {
                    actual_type
                } else {
                    sock_type
                },
                proto: if proto == -1 { 0 } else { proto },
                synthetic_fd: NEXT_SYNTHETIC_FD.fetch_add(1, Ordering::Relaxed),
                timeout: default_timeout(),
                opts: SocketOptions::default(),
                backend,
            };
            state.apply_timeout_to_backend()?;
            return Ok(state);
        }
    }
    // Every kind is first adopted as a `TcpStream` (a plain owned socket),
    // then re-typed by moving the descriptor.
    let stream = stream_from_raw(fd);
    let local = stream.local_addr().ok();
    let peer = stream.peer_addr().ok();
    let detected_family = match local.or(peer) {
        Some(SocketAddr::V6(_)) => plat::AF_INET6,
        _ => plat::AF_INET,
    };
    let backend = if actual_type == plat::SOCK_DGRAM {
        let raw = into_raw(stream);
        #[cfg(unix)]
        let udp = {
            use std::os::fd::FromRawFd;
            // SAFETY: `raw` is the descriptor just released by `stream`.
            unsafe { UdpSocket::from_raw_fd(raw as RawSock) }
        };
        #[cfg(windows)]
        let udp = {
            use std::os::windows::io::FromRawSocket;
            // SAFETY: as above.
            unsafe { UdpSocket::from_raw_socket(raw as RawSock) }
        };
        SocketBackend::BoundUdp {
            sock: Arc::new(udp),
            connected_peer: peer,
        }
    } else if peer.is_some() && !listening {
        SocketBackend::ConnectedTcp {
            stream: Arc::new(stream),
        }
    } else {
        let raw = into_raw(stream);
        #[cfg(unix)]
        let listener = {
            use std::os::fd::FromRawFd;
            // SAFETY: as above.
            unsafe { TcpListener::from_raw_fd(raw as RawSock) }
        };
        #[cfg(windows)]
        let listener = {
            use std::os::windows::io::FromRawSocket;
            // SAFETY: as above.
            unsafe { TcpListener::from_raw_socket(raw as RawSock) }
        };
        SocketBackend::BoundTcp {
            listener: Arc::new(listener),
            listening,
        }
    };
    let state = SocketHandleState {
        family: if family == -1 {
            detected_family
        } else {
            family
        },
        sock_type: if sock_type == -1 {
            actual_type
        } else {
            sock_type
        },
        proto: if proto == -1 { 0 } else { proto },
        synthetic_fd: NEXT_SYNTHETIC_FD.fetch_add(1, Ordering::Relaxed),
        timeout: default_timeout(),
        opts: SocketOptions::default(),
        backend,
    };
    state.apply_timeout_to_backend()?;
    Ok(state)
}

/// Winsock's socket duplication (`share()` / `fromshare()`).
#[cfg(windows)]
mod wsa {
    /// `sizeof(WSAPROTOCOL_INFOW)`.
    pub(super) const PROTOCOL_INFO_SIZE: usize = 628;
    /// Offsets of `iAddressFamily`, `iSocketType` and `iProtocol`.
    pub(super) const FAMILY_AT: usize = 76;
    pub(super) const TYPE_AT: usize = 88;
    pub(super) const PROTO_AT: usize = 92;
    pub(super) const FROM_PROTOCOL_INFO: i32 = -1;
    pub(super) const WSA_FLAG_OVERLAPPED: u32 = 0x01;
    pub(super) const WSA_FLAG_NO_HANDLE_INHERIT: u32 = 0x80;
    pub(super) const INVALID_SOCKET: usize = usize::MAX;

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        #[link_name = "WSADuplicateSocketW"]
        pub(super) fn duplicate_socket(s: usize, pid: u32, info: *mut u8) -> i32;
        #[link_name = "WSASocketW"]
        pub(super) fn socket_w(
            af: i32,
            kind: i32,
            proto: i32,
            info: *const u8,
            group: u32,
            flags: u32,
        ) -> usize;
    }
}

/// `socket(0, 0, 0, info)` with the `share()` bytes `info`.
#[cfg(windows)]
fn state_from_share(info: &[u8]) -> Result<SocketHandleState> {
    super::resolver::ensure_winsock();
    if info.len() != wsa::PROTOCOL_INFO_SIZE {
        return Err(PyError::named(
            "ValueError",
            format!(
                "socket descriptor string has wrong size, should be {} bytes.",
                wsa::PROTOCOL_INFO_SIZE
            ),
        ));
    }
    // SAFETY: `info` holds a full `WSAPROTOCOL_INFOW`.
    let fd = unsafe {
        wsa::socket_w(
            wsa::FROM_PROTOCOL_INFO,
            wsa::FROM_PROTOCOL_INFO,
            wsa::FROM_PROTOCOL_INFO,
            info.as_ptr(),
            0,
            wsa::WSA_FLAG_OVERLAPPED | wsa::WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if fd == wsa::INVALID_SOCKET {
        return Err(PyError::from_io_error(&super::last_socket_error(), None));
    }
    let field = |at: usize| {
        let mut word = [0u8; 4];
        word.copy_from_slice(&info[at..at + 4]);
        i64::from(i32::from_ne_bytes(word))
    };
    state_from_fd(
        fd as i64,
        field(wsa::FAMILY_AT),
        field(wsa::TYPE_AT),
        field(wsa::PROTO_AT),
    )
}

/// `share(process_id)` (Windows): the bytes `fromshare()` rebuilds a
/// duplicate of this socket from in process `process_id`.
#[cfg(windows)]
pub(crate) fn share(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, [pid]) = meth_tuple::<1, 1>("share", args)?;
    let pid = index_of(interp, &pid.unwrap_or_else(Value::none))?;
    // `"I"`: an unsigned int without overflow checking.
    let pid = int_i64(&pid).unwrap_or(0) as u32;
    let handle = handle_of(interp, &this)?;
    let raw = with_socket(&handle, |sock| match &sock.backend {
        SocketBackend::Closed => Err(closed_socket_error()),
        _ => sock
            .raw_handle()
            .ok_or_else(|| os_error_code(plat::ENOTSOCK)),
    })?;
    let mut info = vec![0u8; wsa::PROTOCOL_INFO_SIZE];
    // SAFETY: `info` has room for a `WSAPROTOCOL_INFOW`.
    let rc = interp.release_gil_during(|| unsafe {
        wsa::duplicate_socket(raw as usize, pid, info.as_mut_ptr())
    });
    if rc != 0 {
        return Err(PyError::from_io_error(&super::last_socket_error(), None));
    }
    Ok(Value::bytes(info))
}

#[cfg(windows)]
fn int_wrapping_u32(value: &Value) -> u32 {
    if let Some(n) = int_i64(value) {
        return n as u64 as u32;
    }
    let inner = crate::interpreter::builtin_data_backing(value).unwrap_or_else(|| value.clone());
    match inner.kind() {
        ValueKind::BigInt(bi) => {
            let (sign, digits) = bi.to_u32_digits();
            let low = digits.first().copied().unwrap_or(0);
            if matches!(sign, num_bigint::Sign::Minus) {
                low.wrapping_neg()
            } else {
                low
            }
        }
        ValueKind::Int(n) => n as u64 as u32,
        ValueKind::Bool(b) => u32::from(b),
        _ => 0,
    }
}

#[cfg(windows)]
fn ioctl_u32_arg(value: &Value, expected: &str) -> Result<u32> {
    if !crate::builtin_modules::bz2::support::is_int(value) {
        return Err(type_error(format!(
            "{expected}, not {}",
            value_type_name_str(value)
        )));
    }
    Ok(int_wrapping_u32(value))
}

#[cfg(windows)]
fn ioctl_seq3(interp: &mut Interpreter, value: &Value) -> Result<[Value; 3]> {
    let items: Vec<Value> = match value.kind() {
        ValueKind::Tuple(t) => t.to_vec(),
        ValueKind::List(l) => l.clone(),
        ValueKind::Bytes(b) => b.iter().map(|&x| Value::int(i64::from(x))).collect(),
        ValueKind::Str(s) => s.chars().map(|c| Value::string(c.to_string())).collect(),
        _ => {
            if let Some(b) = extract_bytes_like(value) {
                b.into_iter().map(|x| Value::int(i64::from(x))).collect()
            } else {
                let has_len = interp.get_attr(value, "__len__").is_ok();
                let has_getitem = interp.get_attr(value, "__getitem__").is_ok();
                if !(has_len && has_getitem) {
                    return Err(type_error(format!(
                        "ioctl() argument 2 must be 3-item sequence, not {}",
                        value_type_name_str(value)
                    )));
                }
                interp.collect_iterable(value)?
            }
        }
    };
    if items.len() != 3 {
        return Err(type_error(format!(
            "ioctl() argument 2 must be sequence of length 3, not {}",
            items.len()
        )));
    }
    let mut it = items.into_iter();
    Ok([it.next().unwrap(), it.next().unwrap(), it.next().unwrap()])
}

/// `ioctl(cmd, option)` (Windows): control the socket with `WSAIoctl`.
#[cfg(windows)]
pub(crate) fn ioctl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, [cmd_val, opt_val]) = meth_tuple::<2, 2>("ioctl", args)?;
    let cmd_v = cmd_val.unwrap_or_else(Value::none);
    let opt_v = opt_val.unwrap_or_else(Value::none);
    let cmd = ioctl_u32_arg(&cmd_v, "ioctl() argument 1 must be int")?;

    enum IoctlOp {
        RcvAll(u32),
        KeepAlive(u32, u32, u32),
        LoopbackFastPath(i32),
    }

    let op = match cmd {
        plat::SIO_RCVALL => {
            let idx = index_of(interp, &opt_v)?;
            IoctlOp::RcvAll(int_wrapping_u32(&idx))
        }
        plat::SIO_KEEPALIVE_VALS => {
            let items = ioctl_seq3(interp, &opt_v)?;
            let onoff = ioctl_u32_arg(&items[0], "ioctl() argument 2, item 0 must be int")?;
            let time = ioctl_u32_arg(&items[1], "ioctl() argument 2, item 1 must be int")?;
            let interval = ioctl_u32_arg(&items[2], "ioctl() argument 2, item 2 must be int")?;
            IoctlOp::KeepAlive(onoff, time, interval)
        }
        plat::SIO_LOOPBACK_FAST_PATH => {
            let idx = index_of(interp, &opt_v)?;
            IoctlOp::LoopbackFastPath(int_wrapping_u32(&idx) as i32)
        }
        _ => {
            return Err(PyError::named(
                "ValueError",
                format!("invalid ioctl command {cmd}"),
            ));
        }
    };

    let handle = handle_of(interp, &this)?;
    let run_ioctl = |raw: i64, op: &IoctlOp| -> std::io::Result<u32> {
        match *op {
            IoctlOp::RcvAll(val) => raw_wsaioctl_u32(raw, plat::SIO_RCVALL, val),
            IoctlOp::KeepAlive(onoff, time, interval) => {
                raw_wsaioctl_keepalive(raw, onoff, time, interval)
            }
            IoctlOp::LoopbackFastPath(val) => {
                raw_wsaioctl_u32(raw, plat::SIO_LOOPBACK_FAST_PATH, val as u32)
            }
        }
    };

    with_socket_mut(&handle, |sock| {
        if matches!(sock.backend, SocketBackend::Closed) {
            return Err(closed_socket_error());
        }
        let bytes_returned = if let Some(raw) = sock.raw_handle() {
            run_ioctl(raw, &op).map_err(|e| PyError::from_io_error(&e, None))?
        } else {
            // Unbound socket has no OS handle yet; validate via a temporary
            // Winsock socket with matching (family, type, proto), then persist
            // the setting so it is replayed when bind()/connect() creates it.
            super::resolver::ensure_winsock();
            // SAFETY: creating a temporary Winsock handle with valid parameters.
            let tmp = unsafe {
                wsa::socket_w(
                    sock.family as i32,
                    sock.sock_type as i32,
                    sock.proto as i32,
                    std::ptr::null(),
                    0,
                    wsa::WSA_FLAG_OVERLAPPED | wsa::WSA_FLAG_NO_HANDLE_INHERIT,
                )
            };
            if tmp == wsa::INVALID_SOCKET {
                return Err(PyError::from_io_error(&super::last_socket_error(), None));
            }
            let res = run_ioctl(tmp as i64, &op);
            let _ = super::raw_close(tmp as i64);
            res.map_err(|e| PyError::from_io_error(&e, None))?
        };
        match op {
            IoctlOp::KeepAlive(onoff, time, interval) => {
                sock.opts.keepalive_vals = Some((onoff, time, interval));
            }
            IoctlOp::LoopbackFastPath(val) => {
                sock.opts.loopback_fast_path = Some(val);
            }
            IoctlOp::RcvAll(_) => {}
        }
        Ok(Value::int(i64::from(bytes_returned)))
    })
}

/// `_socket.socket.__init__(self, family=-1, type=-1, proto=-1, fileno=None)`.
pub(crate) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = split_self(args)?;
    let mut slots = crate::builtin_modules::json::args::parse_c(
        "socket",
        &["family", "type", "proto", "fileno"],
        0,
        rest,
    )?;
    let mut ints = [-1i64; 3];
    for (i, slot) in slots.iter_mut().take(3).enumerate() {
        if let Some(v) = slot.take() {
            ints[i] = i64::from(c_int(interp, &v)?);
        }
    }
    let [mut family, mut sock_type, mut proto] = ints;
    let fileno = slots[3].take().filter(|v| !v.is_none());
    let state = match fileno {
        // Recreate a socket that was duplicated by `share()`.
        #[cfg(windows)]
        Some(info) if matches!(info.kind(), ValueKind::Bytes(_)) => {
            let ValueKind::Bytes(bytes) = info.kind() else {
                unreachable!("checked by the guard")
            };
            state_from_share(bytes.as_slice())?
        }
        Some(fd) => {
            let fd = int_i64(&index_of(interp, &fd)?).ok_or_else(|| {
                PyError::named("OverflowError", "Python int too large to convert to C long")
            })?;
            state_from_fd(fd, family, sock_type, proto)?
        }
        None => {
            if family == -1 {
                family = plat::AF_INET;
            }
            if sock_type == -1 {
                sock_type = plat::SOCK_STREAM;
            }
            if proto == -1 {
                proto = 0;
            }
            interp.emit_audit_event_with("socket.__new__", |_| {
                Ok([
                    this.clone(),
                    Value::int(family),
                    Value::int(sock_type),
                    Value::int(proto),
                ])
            })?;
            new_state(family, sock_type, proto)?
        }
    };
    let (family, sock_type, proto) = (state.family, state.sock_type, state.proto);
    set_socket_attrs(&this, wrap_socket_handle(state), family, sock_type, proto);
    Ok(Value::none())
}

/// `__repr__`: `<socket object, fd=N, family=F, type=T, proto=P>`.
pub(crate) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = meth_noargs("__repr__", args)?;
    let fd = match handle_of(interp, &this) {
        Ok(handle) => with_socket(&handle, |sock| Ok(sock.fileno())).unwrap_or(-1),
        Err(_) => -1,
    };
    let mut parts = Vec::new();
    for name in ["_family", "_type", "_proto"] {
        let v = int_attr(interp, &this, name)?;
        parts.push(int_i64(&v).unwrap_or(-1));
    }
    Ok(Value::string(format!(
        "<socket object, fd={fd}, family={}, type={}, proto={}>",
        parts[0], parts[1], parts[2]
    )))
}

// ── Connection management ────────────────────────────────────────────────────

/// `_accept()` -> `(fd, address)`.
pub(crate) fn accept(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = meth_noargs("_accept", args)?;
    let handle = handle_of(interp, &this)?;
    let (accepted, ..) = accept_stream(interp, &handle)?;
    let (fd, peer_py) = match accepted {
        super::AcceptedStream::Tcp(stream, peer) => (into_raw(stream), sockaddr_to_py(peer)),
        #[cfg(unix)]
        super::AcceptedStream::Unix(stream, peer) => {
            (into_raw(stream), super::unix_sockaddr_to_py(&peer))
        }
    };
    Ok(Value::tuple(vec![Value::int(fd), peer_py]))
}

/// `bind(address)`.
pub(crate) fn bind(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, address) = meth_o("bind", args)?;
    let handle = handle_of(interp, &this)?;
    let family = with_socket(&handle, |sock| {
        if matches!(sock.backend, SocketBackend::Closed) {
            return Err(closed_socket_error());
        }
        Ok(sock.family)
    })?;
    interp.emit_audit_event_with("socket.bind", |_| Ok([this.clone(), address.clone()]))?;
    #[cfg(unix)]
    if family == plat::AF_UNIX {
        let path = super::parse_unix_addr(interp, &address, "bind")?;
        return with_socket_mut(&handle, |sock| match &sock.backend {
            SocketBackend::UnboundUnix => {
                let listener = super::UnixListener::bind(std::path::Path::new(&path))
                    .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
                sock.backend = SocketBackend::BoundUnix {
                    listener: Arc::new(listener),
                    listening: false,
                };
                sock.apply_saved_options_to_backend();
                sock.apply_timeout_to_backend()?;
                Ok(Value::none())
            }
            SocketBackend::Closed => Err(closed_socket_error()),
            _ => Err(PyError::from_io_error(
                &std::io::Error::from_raw_os_error(plat::SOCK_EINVAL as i32),
                None,
            )),
        });
    }
    let addr = resolve_socket_addr(interp, family, &address, "bind")?;
    with_socket_mut(&handle, |sock| match &sock.backend {
        SocketBackend::UnboundTcp => {
            let listener =
                TcpListener::bind(addr).map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
            sock.backend = SocketBackend::BoundTcp {
                listener: Arc::new(listener),
                listening: false,
            };
            sock.apply_saved_options_to_backend();
            sock.apply_timeout_to_backend()?;
            Ok(Value::none())
        }
        SocketBackend::UnboundUdp => {
            let udp = UdpSocket::bind(addr).map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
            sock.backend = SocketBackend::BoundUdp {
                sock: Arc::new(udp),
                connected_peer: None,
            };
            sock.apply_saved_options_to_backend();
            sock.apply_timeout_to_backend()?;
            Ok(Value::none())
        }
        SocketBackend::Closed => Err(closed_socket_error()),
        _ => Err(PyError::from_io_error(
            &std::io::Error::from_raw_os_error(plat::SOCK_EINVAL as i32),
            None,
        )),
    })
}

/// `listen([backlog])`.
pub(crate) fn listen(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, [backlog]) = meth_tuple::<0, 1>("listen", args)?;
    let backlog = match backlog {
        Some(v) => c_int(interp, &v)?.max(0),
        None => (plat::SOMAXCONN.min(128)) as i32,
    };
    let handle = handle_of(interp, &this)?;
    with_socket_mut(&handle, |sock| {
        if matches!(sock.backend, SocketBackend::UnboundTcp) {
            // `listen()` on an unbound stream socket binds an ephemeral port.
            let bind_addr: SocketAddr = if sock.family == plat::AF_INET6 {
                SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0))
            } else {
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
            };
            let listener = TcpListener::bind(bind_addr)
                .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
            sock.backend = SocketBackend::BoundTcp {
                listener: Arc::new(listener),
                listening: false,
            };
            sock.apply_saved_options_to_backend();
            sock.apply_timeout_to_backend()?;
        }
        match &mut sock.backend {
            SocketBackend::Closed => Err(closed_socket_error()),
            SocketBackend::BoundTcp {
                listener,
                listening,
            } => {
                raw_listen(super::tcp_listener_raw(listener), backlog)
                    .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
                *listening = true;
                Ok(Value::none())
            }
            #[cfg(unix)]
            SocketBackend::BoundUnix {
                listener,
                listening,
            } => {
                raw_listen(super::unix_listener_raw(listener), backlog)
                    .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
                *listening = true;
                Ok(Value::none())
            }
            SocketBackend::BoundUdp { sock: udp, .. } => {
                raw_listen(udp_socket_raw(udp), backlog)
                    .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
                Ok(Value::none())
            }
            _ => Err(PyError::from_io_error(
                &std::io::Error::from_raw_os_error(plat::EOPNOTSUPP as i32),
                None,
            )),
        }
    })
}

/// `connect(address)`.
pub(crate) fn connect(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, address) = meth_o("connect", args)?;
    let handle = handle_of(interp, &this)?;
    let timeout = with_socket(&handle, |sock| Ok(sock.timeout))?;
    interp.emit_audit_event_with("socket.connect", |_| Ok([this.clone(), address.clone()]))?;
    connect_handle(interp, &handle, &address, "connect")?
        .map_err(|e| io_error_to_socket_py(&e, timeout))?;
    Ok(Value::none())
}

/// `connect_ex(address)`: the OS error code instead of an exception.
pub(crate) fn connect_ex(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, address) = meth_o("connect_ex", args)?;
    let handle = handle_of(interp, &this)?;
    interp.emit_audit_event_with("socket.connect", |_| Ok([this.clone(), address.clone()]))?;
    let errno = match connect_handle(interp, &handle, &address, "connect_ex")? {
        Ok(()) => 0,
        Err(e) => io_error_to_errno(&e),
    };
    Ok(Value::int(errno))
}

/// `close()`.
pub(crate) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = meth_noargs("close", args)?;
    if let Ok(handle) = handle_of(interp, &this) {
        let _ = with_socket_mut(&handle, |sock| {
            sock.backend = SocketBackend::Closed;
            Ok(())
        });
    }
    Ok(Value::none())
}

/// Release the OS socket of `backend` without closing it.
fn backend_into_raw(backend: SocketBackend, synthetic_fd: i64) -> i64 {
    fn take<T>(arc: Arc<T>, clone: impl FnOnce(&T) -> std::io::Result<T>) -> Option<T> {
        match Arc::try_unwrap(arc) {
            Ok(obj) => Some(obj),
            // A call in flight on another thread still holds the socket: hand
            // out a duplicate and let the original close when it returns.
            Err(shared) => clone(&shared).ok(),
        }
    }
    match backend {
        SocketBackend::BoundTcp { listener, .. } => {
            take(listener, TcpListener::try_clone).map_or(-1, into_raw)
        }
        SocketBackend::ConnectedTcp { stream } => {
            take(stream, TcpStream::try_clone).map_or(-1, into_raw)
        }
        SocketBackend::BoundUdp { sock, .. } => {
            take(sock, UdpSocket::try_clone).map_or(-1, into_raw)
        }
        #[cfg(unix)]
        SocketBackend::BoundUnix { listener, .. } => {
            take(listener, super::UnixListener::try_clone).map_or(-1, into_raw)
        }
        #[cfg(unix)]
        SocketBackend::ConnectedUnix { stream } => {
            take(stream, super::UnixStream::try_clone).map_or(-1, into_raw)
        }
        #[cfg(unix)]
        SocketBackend::UnboundUnix => synthetic_fd,
        SocketBackend::UnboundTcp | SocketBackend::UnboundUdp => synthetic_fd,
        SocketBackend::Closed => -1,
    }
}

/// `detach()`: close the socket object without closing the OS socket.
pub(crate) fn detach(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = meth_noargs("detach", args)?;
    let handle = handle_of(interp, &this)?;
    let fd = with_socket_mut(&handle, |sock| {
        let backend = std::mem::replace(&mut sock.backend, SocketBackend::Closed);
        Ok(backend_into_raw(backend, sock.synthetic_fd))
    })?;
    Ok(Value::int(fd))
}

/// `fileno()`.
pub(crate) fn fileno(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = meth_noargs("fileno", args)?;
    let handle = handle_of(interp, &this)?;
    with_socket(&handle, |sock| Ok(Value::int(sock.fileno())))
}

/// `shutdown(how)`.
pub(crate) fn shutdown(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, how) = meth_o("shutdown", args)?;
    let how = i64::from(c_int(interp, &how)?);
    let handle = handle_of(interp, &this)?;
    let mode = match how {
        x if x == plat::SHUT_RD => Shutdown::Read,
        x if x == plat::SHUT_WR => Shutdown::Write,
        x if x == plat::SHUT_RDWR => Shutdown::Both,
        _ => {
            return Err(PyError::from_io_error(
                &std::io::Error::from_raw_os_error(plat::SOCK_EINVAL as i32),
                None,
            ));
        }
    };
    with_socket(&handle, |sock| match &sock.backend {
        SocketBackend::Closed => Err(closed_socket_error()),
        SocketBackend::ConnectedTcp { stream } => {
            stream
                .shutdown(mode)
                .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
            Ok(Value::none())
        }
        #[cfg(unix)]
        SocketBackend::ConnectedUnix { stream } => {
            stream
                .shutdown(mode)
                .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
            Ok(Value::none())
        }
        _ => Err(PyError::from_io_error(
            &std::io::Error::from_raw_os_error(plat::ENOTCONN as i32),
            None,
        )),
    })
}

// ── Addresses ────────────────────────────────────────────────────────────────

/// `getsockname()`.
pub(crate) fn getsockname(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = meth_noargs("getsockname", args)?;
    let handle = handle_of(interp, &this)?;
    with_socket(&handle, |sock| {
        #[cfg(unix)]
        match &sock.backend {
            SocketBackend::BoundUnix { listener, .. } => {
                return listener
                    .local_addr()
                    .map(|a| super::unix_sockaddr_to_py(&a))
                    .map_err(|e| io_error_to_socket_py(&e, sock.timeout));
            }
            SocketBackend::ConnectedUnix { stream } => {
                return stream
                    .local_addr()
                    .map(|a| super::unix_sockaddr_to_py(&a))
                    .map_err(|e| io_error_to_socket_py(&e, sock.timeout));
            }
            SocketBackend::UnboundUnix => return Ok(Value::string("")),
            _ => {}
        }
        let local = match &sock.backend {
            SocketBackend::Closed => return Err(closed_socket_error()),
            SocketBackend::BoundTcp { listener, .. } => listener.local_addr(),
            SocketBackend::ConnectedTcp { stream } => stream.local_addr(),
            SocketBackend::BoundUdp { sock: udp, .. } => udp.local_addr(),
            SocketBackend::UnboundTcp | SocketBackend::UnboundUdp => {
                // An unbound socket: Winsock refuses, POSIX reports the
                // wildcard address.
                if cfg!(windows) {
                    return Err(os_error_code(plat::SOCK_EINVAL));
                }
                Ok(if sock.family == plat::AF_INET6 {
                    SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0))
                } else {
                    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
                })
            }
            #[cfg(unix)]
            SocketBackend::UnboundUnix
            | SocketBackend::BoundUnix { .. }
            | SocketBackend::ConnectedUnix { .. } => unreachable!(),
        };
        local
            .map(sockaddr_to_py)
            .map_err(|e| io_error_to_socket_py(&e, sock.timeout))
    })
}

/// `getpeername()`.
pub(crate) fn getpeername(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = meth_noargs("getpeername", args)?;
    let handle = handle_of(interp, &this)?;
    with_socket(&handle, |sock| match &sock.backend {
        SocketBackend::Closed => Err(closed_socket_error()),
        SocketBackend::ConnectedTcp { stream } => stream
            .peer_addr()
            .map(sockaddr_to_py)
            .map_err(|e| io_error_to_socket_py(&e, sock.timeout)),
        #[cfg(unix)]
        SocketBackend::ConnectedUnix { stream } => stream
            .peer_addr()
            .map(|a| super::unix_sockaddr_to_py(&a))
            .map_err(|e| io_error_to_socket_py(&e, sock.timeout)),
        SocketBackend::BoundUdp {
            connected_peer: Some(peer),
            ..
        } => Ok(sockaddr_to_py(*peer)),
        _ => Err(PyError::from_io_error(
            &std::io::Error::from_raw_os_error(plat::ENOTCONN as i32),
            None,
        )),
    })
}

// ── Options and timeouts ─────────────────────────────────────────────────────

/// `gettimeout()`.
pub(crate) fn gettimeout(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = meth_noargs("gettimeout", args)?;
    timeout_of(interp, &this)
}

fn set_timeout(interp: &mut Interpreter, this: &Value, timeout: Option<Duration>) -> Result<()> {
    let handle = handle_of(interp, this)?;
    with_socket_mut(&handle, |sock| {
        sock.timeout = timeout;
        if matches!(sock.backend, SocketBackend::Closed) {
            return Ok(());
        }
        sock.apply_timeout_to_backend()
    })
}

/// `settimeout(value)`.
pub(crate) fn settimeout(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, value) = meth_o("settimeout", args)?;
    let timeout = parse_timeout(interp, &value)?;
    set_timeout(interp, &this, timeout)?;
    Ok(Value::none())
}

/// `setblocking(flag)`: `settimeout(None)` / `settimeout(0.0)`.
pub(crate) fn setblocking(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, flag) = meth_o("setblocking", args)?;
    let block = truthy(interp, &flag)?;
    set_timeout(
        interp,
        &this,
        if block { None } else { Some(Duration::ZERO) },
    )?;
    Ok(Value::none())
}

/// `getblocking()`: `False` only in non-blocking mode (timeout `0.0`).
pub(crate) fn getblocking(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = meth_noargs("getblocking", args)?;
    let handle = handle_of(interp, &this)?;
    with_socket(&handle, |sock| {
        Ok(Value::bool_(
            !matches!(sock.timeout, Some(d) if d.is_zero()),
        ))
    })
}

/// `setsockopt(level, optname, value)` / `setsockopt(level, optname, None,
/// optlen)`.
pub(crate) fn setsockopt(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = split_self(args)?;
    no_keywords("socket.setsockopt", rest)?;
    let values: Vec<Value> = rest.iter().map(|a| a.value.clone()).collect();
    enum Opt {
        Int(i32),
        Buf(Vec<u8>),
        Null(usize),
    }
    let (level, optname, opt) = match values.as_slice() {
        [level, optname, value] => {
            let level = c_int(interp, level)?;
            let optname = c_int(interp, optname)?;
            let opt = if crate::builtin_modules::bz2::support::is_int(value) {
                Opt::Int(c_int(interp, value)?)
            } else {
                Opt::Buf(crate::builtin_modules::_bz2::buffer_arg(interp, value)?.into_owned())
            };
            (level, optname, opt)
        }
        [level, optname, none, optlen] if none.is_none() => {
            let level = c_int(interp, level)?;
            let optname = c_int(interp, optname)?;
            let optlen = c_ssize(interp, optlen)?;
            (
                level,
                optname,
                Opt::Null(usize::try_from(optlen).unwrap_or(0)),
            )
        }
        _ => {
            return Err(type_error(format!(
                "setsockopt() takes exactly 3 arguments ({} given)",
                values.len()
            )));
        }
    };
    let handle = handle_of(interp, &this)?;
    with_socket_mut(&handle, |sock| {
        if matches!(sock.backend, SocketBackend::Closed) {
            return Err(closed_socket_error());
        }
        let (level, optname) = (i64::from(level), i64::from(optname));
        if let Opt::Int(optval) = opt {
            if level == plat::SOL_SOCKET {
                match optname {
                    x if x == plat::SO_REUSEADDR => sock.opts.reuse_addr = optval,
                    x if x == plat::SO_KEEPALIVE => sock.opts.keepalive = optval,
                    x if x == plat::SO_BROADCAST => sock.opts.broadcast = optval,
                    x if x == plat::SO_RCVBUF => sock.opts.rcvbuf = Some(optval),
                    x if x == plat::SO_SNDBUF => sock.opts.sndbuf = Some(optval),
                    _ => {}
                }
            } else if level == plat::IPPROTO_TCP && optname == plat::TCP_NODELAY {
                sock.opts.tcp_nodelay = optval;
                if let SocketBackend::ConnectedTcp { stream } = &sock.backend {
                    stream
                        .set_nodelay(optval != 0)
                        .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
                }
                return Ok(Value::none());
            } else if level == plat::IPPROTO_IPV6 && optname == plat::IPV6_V6ONLY {
                sock.opts.v6only = optval;
            }
        }
        let Some(raw) = sock.raw_handle() else {
            // Not created at the OS level yet: the saved options are applied
            // when it is (`bind()` / `connect()`).
            return Ok(Value::none());
        };
        let result = match &opt {
            Opt::Int(v) => raw_setsockopt_int(raw, level as i32, optname as i32, *v),
            Opt::Buf(bytes) => {
                raw_setsockopt_buf(raw, level as i32, optname as i32, Some(bytes), bytes.len())
            }
            Opt::Null(len) => raw_setsockopt_buf(raw, level as i32, optname as i32, None, *len),
        };
        result.map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
        Ok(Value::none())
    })
}

/// `getsockopt(level, optname[, buflen])`.
pub(crate) fn getsockopt(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, [level, optname, buflen]) = meth_tuple::<2, 3>("getsockopt", args)?;
    let level = i64::from(c_int(interp, &level.unwrap_or_else(Value::none))?);
    let optname = i64::from(c_int(interp, &optname.unwrap_or_else(Value::none))?);
    let buflen = match buflen {
        Some(v) => Some(c_int(interp, &v)?),
        None => None,
    };
    let handle = handle_of(interp, &this)?;
    with_socket(&handle, |sock| {
        if matches!(sock.backend, SocketBackend::Closed) {
            return Err(closed_socket_error());
        }
        if let Some(buflen) = buflen {
            if buflen <= 0 || buflen > 1024 {
                return Err(PyError::named("OSError", "getsockopt buflen out of range"));
            }
            let Some(raw) = sock.raw_handle() else {
                return Ok(Value::bytes(vec![0u8; buflen as usize]));
            };
            let bytes = raw_getsockopt_buf(raw, level as i32, optname as i32, buflen as usize)
                .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
            return Ok(Value::bytes(bytes));
        }
        if level == plat::IPPROTO_TCP && optname == plat::TCP_NODELAY {
            if let SocketBackend::ConnectedTcp { stream } = &sock.backend {
                let nodelay = stream
                    .nodelay()
                    .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
                return Ok(Value::int(i64::from(nodelay)));
            }
            return Ok(Value::int(i64::from(sock.opts.tcp_nodelay != 0)));
        }
        if let Some(raw) = sock.raw_handle() {
            let v = raw_getsockopt_int(raw, level as i32, optname as i32)
                .map_err(|e| io_error_to_socket_py(&e, sock.timeout))?;
            return Ok(Value::int(i64::from(v)));
        }
        if level == plat::SOL_SOCKET {
            let val = match optname {
                x if x == plat::SO_REUSEADDR => sock.opts.reuse_addr,
                x if x == plat::SO_KEEPALIVE => sock.opts.keepalive,
                x if x == plat::SO_BROADCAST => sock.opts.broadcast,
                x if x == plat::SO_RCVBUF => sock.opts.rcvbuf.unwrap_or(65536),
                x if x == plat::SO_SNDBUF => sock.opts.sndbuf.unwrap_or(65536),
                x if x == plat::SO_TYPE => sock.sock_type as i32,
                _ => 0,
            };
            return Ok(Value::int(i64::from(val)));
        }
        if level == plat::IPPROTO_IPV6 && optname == plat::IPV6_V6ONLY {
            return Ok(Value::int(i64::from(sock.opts.v6only)));
        }
        Ok(Value::int(0))
    })
}

// ── Data transfer ────────────────────────────────────────────────────────────

/// The `"y*"` data argument of `send()` / `sendall()` / `sendto()`.
fn send_data(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    if let Some(bytes) = extract_bytes_like(value) {
        return Ok(bytes);
    }
    crate::builtin_modules::_bz2::buffer_arg(interp, value).map(|b| b.into_owned())
}

fn peek_flag(interp: &mut Interpreter, flags: Option<Value>) -> Result<bool> {
    match flags {
        Some(v) => Ok((i64::from(c_int(interp, &v)?) & plat::MSG_PEEK) != 0),
        None => Ok(false),
    }
}

/// `send(data[, flags])`.
pub(crate) fn send(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, [data, flags]) = meth_tuple::<1, 2>("send", args)?;
    let data = send_data(interp, &data.unwrap_or_else(Value::none))?;
    if let Some(flags) = flags {
        c_int(interp, &flags)?;
    }
    let handle = handle_of(interp, &this)?;
    let n = blocking_io(interp, &handle, SocketHandleState::send_io, |io| {
        io.send(&data)
    })?;
    Ok(Value::int(n as i64))
}

/// `sendall(data[, flags])`.
pub(crate) fn sendall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, [data, flags]) = meth_tuple::<1, 2>("sendall", args)?;
    let data = send_data(interp, &data.unwrap_or_else(Value::none))?;
    if let Some(flags) = flags {
        c_int(interp, &flags)?;
    }
    let handle = handle_of(interp, &this)?;
    blocking_io(interp, &handle, SocketHandleState::send_io, |io| {
        io.send_all(&data)
    })?;
    Ok(Value::none())
}

/// `sendto(data[, flags], address)`.
pub(crate) fn sendto(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, rest) = split_self(args)?;
    no_keywords("socket.sendto", rest)?;
    let (data, address) = match rest {
        [data, address] => (data.value.clone(), address.value.clone()),
        [data, flags, address] => {
            let data = data.value.clone();
            send_data(interp, &data)?;
            c_int(interp, &flags.value)?;
            (data, address.value.clone())
        }
        _ => {
            return Err(type_error(format!(
                "sendto() takes 2 or 3 arguments ({} given)",
                rest.len()
            )));
        }
    };
    let data = send_data(interp, &data)?;
    let handle = handle_of(interp, &this)?;
    let family = with_socket(&handle, |sock| {
        if matches!(sock.backend, SocketBackend::Closed) {
            return Err(closed_socket_error());
        }
        Ok(sock.family)
    })?;
    let target = resolve_socket_addr(interp, family, &address, "sendto")?;
    with_socket_mut(&handle, |sock| sock.ensure_bound_udp())?;
    let n = blocking_io(
        interp,
        &handle,
        |sock| match &sock.backend {
            SocketBackend::BoundUdp { sock: udp, .. } => Ok(DataIo::Udp(Arc::clone(udp))),
            SocketBackend::ConnectedTcp { stream } => Ok(DataIo::Tcp(Arc::clone(stream))),
            SocketBackend::Closed => Err(closed_socket_error()),
            _ => Err(PyError::from_io_error(
                &std::io::Error::from_raw_os_error(plat::ENOTCONN as i32),
                None,
            )),
        },
        |io| io.send_to(&data, target),
    )?;
    Ok(Value::int(n as i64))
}

fn recv_size(interp: &mut Interpreter, value: Option<Value>, fname: &str) -> Result<usize> {
    let n = c_ssize(interp, &value.unwrap_or_else(Value::none))?;
    if n < 0 {
        return Err(PyError::named(
            "ValueError",
            format!("negative buffersize in {fname}"),
        ));
    }
    Ok(n as usize)
}

/// `recv(bufsize[, flags])`.
pub(crate) fn recv(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, [bufsize, flags]) = meth_tuple::<1, 2>("recv", args)?;
    let bufsize = recv_size(interp, bufsize, "recv")?;
    let peek = peek_flag(interp, flags)?;
    let handle = handle_of(interp, &this)?;
    let mut buf = pyrust_builtins::bytes::zeroed_bytes(bufsize)?;
    let n = blocking_io(interp, &handle, SocketHandleState::recv_io, |io| {
        io.recv(&mut buf, peek)
    })?;
    buf.truncate(n);
    Ok(Value::bytes(buf))
}

/// `recvfrom(bufsize[, flags])`.
pub(crate) fn recvfrom(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, [bufsize, flags]) = meth_tuple::<1, 2>("recvfrom", args)?;
    let bufsize = recv_size(interp, bufsize, "recvfrom")?;
    let peek = peek_flag(interp, flags)?;
    let handle = handle_of(interp, &this)?;
    let mut buf = pyrust_builtins::bytes::zeroed_bytes(bufsize)?;
    let (n, peer) = blocking_io(interp, &handle, SocketHandleState::recv_io, |io| {
        io.recv_from(&mut buf, peek)
    })?;
    buf.truncate(n);
    let peer_val = peer.map_or_else(Value::none, super::peer_addr_to_py);
    Ok(Value::tuple(vec![Value::bytes(buf), peer_val]))
}

/// The shared body of `recv_into()` / `recvfrom_into()`: receive into the
/// writable buffer `buffer`, returning the count and the sender.
fn recv_into_buffer(
    interp: &mut Interpreter,
    this: &Value,
    slots: Vec<Option<Value>>,
    fname: &str,
    too_small: &str,
) -> Result<(usize, Option<super::PeerAddr>)> {
    let mut slots = slots.into_iter();
    let buffer = slots.next().flatten().unwrap_or_else(Value::none);
    let (data_rc, offset, capacity) = extract_writable_buffer(&buffer).map_err(|_| {
        type_error(format!(
            "{fname}() argument 1 must be read-write bytes-like object, not {}",
            value_type_name_str(&buffer)
        ))
    })?;
    let nbytes = match slots.next().flatten() {
        Some(v) => c_ssize(interp, &v)?,
        None => 0,
    };
    let peek = peek_flag(interp, slots.next().flatten())?;
    if nbytes < 0 {
        return Err(PyError::named(
            "ValueError",
            format!("negative buffersize in {fname}"),
        ));
    }
    let nbytes = if nbytes == 0 {
        capacity
    } else if nbytes as usize > capacity {
        return Err(PyError::named("ValueError", too_small.to_string()));
    } else {
        nbytes as usize
    };
    let handle = handle_of(interp, this)?;
    // Receive into a private buffer while the GIL is released: the caller's
    // buffer is a Python object that other threads may touch meanwhile.
    // Only `recvfrom_into()` asks for the sender (a stream's costs a syscall).
    let want_peer = fname == "recvfrom_into";
    let mut read_bytes = vec![0u8; nbytes];
    let (n, peer) = blocking_io(interp, &handle, SocketHandleState::recv_io, |io| {
        if want_peer {
            io.recv_from(&mut read_bytes, peek)
        } else {
            io.recv(&mut read_bytes, peek).map(|n| (n, None))
        }
    })?;
    read_bytes.truncate(n);
    let mut dst = data_rc.borrow_mut();
    let end = offset + read_bytes.len();
    if end > dst.len() {
        return Err(PyError::named(
            "BufferError",
            format!("underlying buffer shrunk during {fname}"),
        ));
    }
    dst[offset..end].copy_from_slice(&read_bytes);
    Ok((n, peer))
}

/// `recv_into(buffer, nbytes=0, flags=0)`.
pub(crate) fn recv_into(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, slots) = meth_kw("recv_into", &["buffer", "nbytes", "flags"], 1, args)?;
    let (n, _) = recv_into_buffer(
        interp,
        &this,
        slots,
        "recv_into",
        "buffer too small for requested bytes",
    )?;
    Ok(Value::int(n as i64))
}

/// `recvfrom_into(buffer, nbytes=0, flags=0)`.
pub(crate) fn recvfrom_into(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, slots) = meth_kw("recvfrom_into", &["buffer", "nbytes", "flags"], 1, args)?;
    let (n, peer) = recv_into_buffer(
        interp,
        &this,
        slots,
        "recvfrom_into",
        "nbytes is greater than the length of the buffer",
    )?;
    Ok(Value::tuple(vec![
        Value::int(n as i64),
        peer.map_or_else(Value::none, super::peer_addr_to_py),
    ]))
}

// ── Descriptor-level module functions ────────────────────────────────────────

fn fd_arg(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = index_of(interp, value)?;
    int_i64(&index)
        .ok_or_else(|| PyError::named("OverflowError", "Python int too large to convert to C long"))
}

/// `_socket.dup(fd)`: a non-inheritable duplicate of the OS socket `fd`.
pub(crate) fn dup_fd(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let fd = fd_arg(interp, &module_one("dup", args)?)?;
    super::resolver::ensure_winsock();
    let os_err = |e: std::io::Error| PyError::from_io_error(&e, None);
    #[cfg(unix)]
    {
        use std::os::fd::{BorrowedFd, IntoRawFd};
        if !(0..=i64::from(i32::MAX)).contains(&fd) {
            return Err(os_err(std::io::Error::from_raw_os_error(libc::EBADF)));
        }
        // SAFETY: `fd` is not -1; a closed descriptor makes `fcntl` fail with
        // EBADF rather than touching anything.
        let borrowed = unsafe { BorrowedFd::borrow_raw(fd as i32) };
        let owned = borrowed.try_clone_to_owned().map_err(os_err)?;
        Ok(Value::int(i64::from(owned.into_raw_fd())))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::{BorrowedSocket, IntoRawSocket};
        if fd < 0 || fd as u64 == u64::MAX {
            return Err(os_err(std::io::Error::from_raw_os_error(
                plat::ENOTSOCK as i32,
            )));
        }
        // SAFETY: `fd` is not INVALID_SOCKET; an invalid socket makes
        // `WSADuplicateSocketW` fail rather than touching anything.
        let borrowed = unsafe { BorrowedSocket::borrow_raw(fd as u64) };
        let owned = borrowed.try_clone_to_owned().map_err(os_err)?;
        Ok(Value::int(owned.into_raw_socket() as i64))
    }
}

/// `_socket.close(fd)`.
pub(crate) fn close_fd(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let fd = fd_arg(interp, &module_one("close", args)?)?;
    match super::raw_close(fd) {
        Ok(()) => Ok(Value::none()),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => Ok(Value::none()),
        Err(e) => Err(PyError::from_io_error(&e, None)),
    }
}

/// `htons()` / `ntohs()`'s argument: a C `unsigned short`.
pub(crate) fn u16_arg(
    interp: &mut Interpreter,
    name: &str,
    args: &[ExpandedCallArg],
) -> Result<u16> {
    let value = module_one(name, args)?;
    let index = index_of(interp, &value)?;
    match int_i64(&index) {
        Some(n) if std::ffi::c_long::try_from(n).is_err() => Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C long",
        )),
        Some(n) if n > i64::from(i32::MAX) => Err(PyError::named(
            "OverflowError",
            "signed integer is greater than maximum",
        )),
        Some(n) if n < i64::from(i32::MIN) => Err(PyError::named(
            "OverflowError",
            "signed integer is less than minimum",
        )),
        Some(n) if n < 0 => Err(PyError::named(
            "OverflowError",
            format!("{name}: can't convert negative Python int to C 16-bit unsigned integer"),
        )),
        Some(n) if n <= i64::from(u16::MAX) => Ok(n as u16),
        Some(_) => Err(PyError::named(
            "OverflowError",
            format!("{name}: Python int too large to convert to C 16-bit unsigned integer"),
        )),
        None => Err(PyError::named(
            "OverflowError",
            "Python int too large to convert to C long",
        )),
    }
}

/// `htonl()` / `ntohl()`'s argument: a C `unsigned long` in 32 bits.
pub(crate) fn u32_arg(
    interp: &mut Interpreter,
    name: &str,
    args: &[ExpandedCallArg],
) -> Result<u32> {
    let _ = interp;
    let value = module_one(name, args)?;
    if !crate::builtin_modules::bz2::support::is_int(&value) {
        return Err(type_error(format!(
            "expected int, {} found",
            value_type_name_str(&value)
        )));
    }
    let too_large = || {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C unsigned long",
        )
    };
    match int_i64(&value) {
        Some(n) if n < 0 => Err(PyError::named(
            "OverflowError",
            "can't convert negative value to unsigned int",
        )),
        Some(n) if n <= i64::from(u32::MAX) => Ok(n as u32),
        // `unsigned long` is 32 bits on Windows.
        Some(_) if cfg!(windows) => Err(too_large()),
        Some(_) => Err(PyError::named("OverflowError", "int larger than 32 bits")),
        None => Err(too_large()),
    }
}

/// An `"s"` argument.
fn s_arg(fname: &str, index: usize, value: &Value) -> Result<String> {
    str_text(value).ok_or_else(|| {
        type_error(format!(
            "{fname}() argument {index} must be str, not {}",
            value_type_name_str(value)
        ))
    })
}

/// A `"y*"` argument.
fn y_arg(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    crate::builtin_modules::_bz2::buffer_arg(interp, value).map(|b| b.into_owned())
}

/// `inet_aton(string)`.
pub(crate) fn inet_aton(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [s] = parse_tuple::<1, 1>("inet_aton", args)?;
    let s = s_arg("inet_aton", 1, &s.unwrap_or_else(Value::none))?;
    let octets = super::parse_inet_aton(&s).ok_or_else(|| {
        PyError::named("OSError", "illegal IP address string passed to inet_aton")
    })?;
    Ok(Value::bytes(octets.to_vec()))
}

/// `inet_ntoa(packed_ip)`.
pub(crate) fn inet_ntoa(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [packed] = parse_tuple::<1, 1>("inet_ntoa", args)?;
    let raw = y_arg(interp, &packed.unwrap_or_else(Value::none))?;
    if raw.len() != 4 {
        return Err(PyError::named(
            "OSError",
            "packed IP wrong length for inet_ntoa",
        ));
    }
    Ok(Value::string(
        Ipv4Addr::new(raw[0], raw[1], raw[2], raw[3]).to_string(),
    ))
}

/// `inet_pton(address_family, ip_string)`.
pub(crate) fn inet_pton(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [af, s] = parse_tuple::<2, 2>("inet_pton", args)?;
    let af = i64::from(c_int(interp, &af.unwrap_or_else(Value::none))?);
    let s = s_arg("inet_pton", 2, &s.unwrap_or_else(Value::none))?;
    let illegal = || PyError::named("OSError", "illegal IP address string passed to inet_pton");
    if af == plat::AF_INET {
        let ip = s.parse::<Ipv4Addr>().map_err(|_| illegal())?;
        return Ok(Value::bytes(ip.octets().to_vec()));
    }
    if af == plat::AF_INET6 {
        let ip = s.parse::<Ipv6Addr>().map_err(|_| illegal())?;
        return Ok(Value::bytes(ip.octets().to_vec()));
    }
    // `inet_pton` fails with EAFNOSUPPORT; Windows leaves `errno` at 0.
    if cfg!(windows) {
        Err(os_error(0, "Error"))
    } else {
        Err(os_error_code(plat::EAFNOSUPPORT))
    }
}

/// `inet_ntop(address_family, packed_ip)`.
pub(crate) fn inet_ntop(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [af, packed] = parse_tuple::<2, 2>("inet_ntop", args)?;
    let af = i64::from(c_int(interp, &af.unwrap_or_else(Value::none))?);
    let raw = y_arg(interp, &packed.unwrap_or_else(Value::none))?;
    let bad_length = || PyError::named("ValueError", "invalid length of packed IP address string");
    if af == plat::AF_INET {
        if raw.len() != 4 {
            return Err(bad_length());
        }
        return Ok(Value::string(
            Ipv4Addr::new(raw[0], raw[1], raw[2], raw[3]).to_string(),
        ));
    }
    if af == plat::AF_INET6 {
        let octets: [u8; 16] = raw.as_slice().try_into().map_err(|_| bad_length())?;
        return Ok(Value::string(Ipv6Addr::from(octets).to_string()));
    }
    Err(PyError::named(
        "ValueError",
        format!("unknown address family {af}"),
    ))
}

// ── Network interface lookup functions ───────────────────────────────────────

#[cfg(windows)]
mod iphlp {
    #[repr(C)]
    pub(super) struct MibIfRow2 {
        pub interface_luid: u64,
        pub interface_index: u32,
        _rest: [u8; 1352 - 12],
    }

    #[repr(C)]
    pub(super) struct MibIfTable2 {
        pub num_entries: u32,
        pub table: [MibIfRow2; 1],
    }

    const _: () = assert!(std::mem::size_of::<MibIfRow2>() == 1352);
    const _: () = assert!(std::mem::offset_of!(MibIfTable2, table) == 8);

    /// `NDIS_IF_MAX_STRING_SIZE + 1`.
    pub(super) const IF_NAMESIZE: usize = 257;

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        pub(super) fn GetIfTable2(table: *mut *mut MibIfTable2) -> u32;
        pub(super) fn FreeMibTable(memory: *mut std::ffi::c_void);
        pub(super) fn ConvertInterfaceLuidToNameW(
            interface_luid: *const u64,
            interface_name: *mut u16,
            length: usize,
        ) -> u32;
        pub(super) fn if_nametoindex(interface_name: *const u8) -> u32;
        pub(super) fn if_indextoname(interface_index: u32, interface_name: *mut u8) -> *mut u8;
    }
}

/// `_socket.if_nameindex()` -> `list[tuple[int, str]]`.
pub(crate) fn if_nameindex(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    module_noargs("_socket.if_nameindex", args)?;
    #[cfg(windows)]
    {
        struct TableGuard(*mut iphlp::MibIfTable2);
        impl Drop for TableGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: `self.0` was allocated by `GetIfTable2`.
                    unsafe { iphlp::FreeMibTable(self.0.cast()) };
                }
            }
        }
        let mut table_ptr: *mut iphlp::MibIfTable2 = std::ptr::null_mut();
        // SAFETY: `GetIfTable2` writes an allocated table pointer to `table_ptr`.
        let rc = unsafe { iphlp::GetIfTable2(&mut table_ptr) };
        if rc != 0 {
            return Err(PyError::from_io_error(
                &std::io::Error::from_raw_os_error(rc as i32),
                None,
            ));
        }
        let _guard = TableGuard(table_ptr);
        // SAFETY: `GetIfTable2` succeeded, so `table_ptr` points to a valid
        // `MibIfTable2` with `num_entries` contiguous `MibIfRow2` elements.
        let num_entries = unsafe { (*table_ptr).num_entries as usize };
        let rows_ptr = unsafe { std::ptr::addr_of!((*table_ptr).table).cast::<iphlp::MibIfRow2>() };
        let mut out = Vec::with_capacity(num_entries);
        for i in 0..num_entries {
            // SAFETY: `i < num_entries` is within the OS-allocated table.
            let row = unsafe { &*rows_ptr.add(i) };
            let mut buf = [0u16; iphlp::IF_NAMESIZE];
            // SAFETY: `row.interface_luid` is valid and `buf` has `IF_NAMESIZE` UTF-16 units.
            let conv = unsafe {
                iphlp::ConvertInterfaceLuidToNameW(&row.interface_luid, buf.as_mut_ptr(), buf.len())
            };
            if conv != 0 {
                return Err(PyError::from_io_error(
                    &std::io::Error::from_raw_os_error(conv as i32),
                    None,
                ));
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let name = String::from_utf16_lossy(&buf[..len]);
            out.push(Value::tuple(vec![
                Value::int(i64::from(row.interface_index)),
                Value::string(name),
            ]));
        }
        Ok(Value::list(out))
    }
    #[cfg(unix)]
    {
        struct NameIndexGuard(*mut libc::if_nameindex);
        impl Drop for NameIndexGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: `self.0` was allocated by `libc::if_nameindex`.
                    unsafe { libc::if_freenameindex(self.0) };
                }
            }
        }
        // SAFETY: plain POSIX call returning a NUL-terminated array or NULL.
        let head = unsafe { libc::if_nameindex() };
        if head.is_null() {
            return Err(PyError::from_io_error(
                &std::io::Error::last_os_error(),
                None,
            ));
        }
        let _guard = NameIndexGuard(head);
        let mut out = Vec::new();
        let mut cur = head;
        // SAFETY: `if_nameindex` terminates the array with `{0, NULL}`.
        unsafe {
            while (*cur).if_index != 0 || !(*cur).if_name.is_null() {
                let idx = i64::from((*cur).if_index);
                let name = if (*cur).if_name.is_null() {
                    String::new()
                } else {
                    std::ffi::CStr::from_ptr((*cur).if_name)
                        .to_string_lossy()
                        .into_owned()
                };
                out.push(Value::tuple(vec![Value::int(idx), Value::string(name)]));
                cur = cur.add(1);
            }
        }
        Ok(Value::list(out))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok(Value::list(Vec::new()))
    }
}

/// `_socket.if_nametoindex(if_name)` -> `int`.
pub(crate) fn if_nametoindex(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [name_arg] = parse_tuple::<1, 1>("if_nametoindex", args)?;
    let pv = crate::builtin_modules::genericpath::ops::fspath_resolve(
        interp,
        &name_arg.unwrap_or_else(Value::none),
    )?;
    let raw_bytes: Vec<u8> = match pv {
        crate::builtin_modules::genericpath::ops::PathValue::Str(s) => s.into_bytes(),
        crate::builtin_modules::genericpath::ops::PathValue::Bytes(b) => b,
    };
    let c_name = std::ffi::CString::new(raw_bytes)
        .map_err(|_| PyError::named("ValueError", "embedded null byte"))?;
    #[cfg(windows)]
    let idx: u32 = {
        // SAFETY: `c_name` is a valid NUL-terminated C string.
        unsafe { iphlp::if_nametoindex(c_name.as_ptr().cast::<u8>()) }
    };
    #[cfg(unix)]
    let idx: u32 = {
        // SAFETY: `c_name` is a valid NUL-terminated C string.
        unsafe { libc::if_nametoindex(c_name.as_ptr()) }
    };
    #[cfg(not(any(unix, windows)))]
    let idx: u32 = 0;

    if idx == 0 {
        return Err(PyError::named("OSError", "no interface with this name"));
    }
    Ok(Value::int(i64::from(idx)))
}

/// `_socket.if_indextoname(if_index)` -> `str`.
pub(crate) fn if_indextoname(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let val = module_one("_socket.if_indextoname", args)?;
    if !crate::builtin_modules::bz2::support::is_int(&val) {
        return Err(type_error("an integer is required".to_string()));
    }
    let idx: u32 = match int_i64(&val) {
        Some(n) if n < 0 => {
            return Err(PyError::named(
                "OverflowError",
                "can't convert negative value to unsigned int",
            ));
        }
        Some(n) if n <= i64::from(u32::MAX) => n as u32,
        _ => {
            return Err(PyError::named(
                "OverflowError",
                "Python int too large to convert to C unsigned long",
            ));
        }
    };
    #[cfg(windows)]
    {
        let mut buf = [0u8; iphlp::IF_NAMESIZE];
        // SAFETY: `buf` holds `IF_NAMESIZE` writable bytes.
        let ptr = unsafe { iphlp::if_indextoname(idx, buf.as_mut_ptr()) };
        if ptr.is_null() {
            return Err(os_error(0, "Error"));
        }
        // SAFETY: `ptr` points to a NUL-terminated string inside `buf`.
        let name = unsafe { std::ffi::CStr::from_ptr(ptr.cast::<std::ffi::c_char>()) }
            .to_string_lossy()
            .into_owned();
        Ok(Value::string(name))
    }
    #[cfg(unix)]
    {
        let mut buf = [0 as libc::c_char; libc::IF_NAMESIZE + 1];
        // SAFETY: `buf` holds `IF_NAMESIZE + 1` writable bytes.
        let ptr = unsafe { libc::if_indextoname(idx, buf.as_mut_ptr()) };
        if ptr.is_null() {
            return Err(PyError::from_io_error(
                &std::io::Error::last_os_error(),
                None,
            ));
        }
        // SAFETY: `ptr` points to a NUL-terminated string inside `buf`.
        let name = unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        Ok(Value::string(name))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = idx;
        Err(os_error(0, "Error"))
    }
}
