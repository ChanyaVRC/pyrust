//! The name-service functions of `_socket` (`Modules/socketmodule.c`):
//! `getaddrinfo()`, `getnameinfo()`, `gethostbyname()`,
//! `gethostbyname_ex()`, `gethostbyaddr()`, `getservbyname()`,
//! `getservbyport()` and `getprotobyname()`.
//!
//! Every lookup calls the platform resolver (`getaddrinfo(3)` and friends on
//! Unix, Winsock on Windows) exactly as CPython does, with the GIL released
//! for the blocking call.  The non-reentrant `netdb` functions run under a
//! process-wide lock, like CPython's `netdb_lock`.

use std::ffi::{CStr, CString, c_char};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::sync::Mutex;

use crate::builtin_modules::bz2::support::{method, str_text};
use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

#[cfg(unix)]
use super::herror;
use super::{gaierror, os_error_msg, sockaddr_to_py};

/// CPython's `netdb_lock`: the `getserv*` / `getproto*` / `gethostby*`
/// functions return pointers into static storage.
static NETDB_LOCK: Mutex<()> = Mutex::new(());

// ── Platform FFI ─────────────────────────────────────────────────────────────

#[cfg(windows)]
mod sys {
    use std::ffi::c_char;

    #[repr(C)]
    pub struct AddrInfo {
        pub ai_flags: i32,
        pub ai_family: i32,
        pub ai_socktype: i32,
        pub ai_protocol: i32,
        pub ai_addrlen: usize,
        pub ai_canonname: *mut c_char,
        pub ai_addr: *mut u8,
        pub ai_next: *mut AddrInfo,
    }

    #[repr(C)]
    pub struct SockAddrIn {
        pub sin_family: u16,
        pub sin_port: u16,
        pub sin_addr: [u8; 4],
        pub sin_zero: [u8; 8],
    }

    #[repr(C)]
    pub struct SockAddrIn6 {
        pub sin6_family: u16,
        pub sin6_port: u16,
        pub sin6_flowinfo: u32,
        pub sin6_addr: [u8; 16],
        pub sin6_scope_id: u32,
    }

    #[repr(C)]
    pub struct HostEnt {
        pub h_name: *mut c_char,
        pub h_aliases: *mut *mut c_char,
        pub h_addrtype: i16,
        pub h_length: i16,
        pub h_addr_list: *mut *mut c_char,
    }

    #[cfg(target_pointer_width = "64")]
    #[repr(C)]
    pub struct ServEnt {
        pub s_name: *mut c_char,
        pub s_aliases: *mut *mut c_char,
        pub s_proto: *mut c_char,
        pub s_port: i16,
    }

    #[cfg(not(target_pointer_width = "64"))]
    #[repr(C)]
    pub struct ServEnt {
        pub s_name: *mut c_char,
        pub s_aliases: *mut *mut c_char,
        pub s_port: i16,
        pub s_proto: *mut c_char,
    }

    #[repr(C)]
    pub struct ProtoEnt {
        pub p_name: *mut c_char,
        pub p_aliases: *mut *mut c_char,
        pub p_proto: i16,
    }

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        pub fn getaddrinfo(
            node: *const c_char,
            service: *const c_char,
            hints: *const AddrInfo,
            res: *mut *mut AddrInfo,
        ) -> i32;
        pub fn freeaddrinfo(res: *mut AddrInfo);
        pub fn getnameinfo(
            sa: *const u8,
            salen: i32,
            host: *mut c_char,
            hostlen: u32,
            serv: *mut c_char,
            servlen: u32,
            flags: i32,
        ) -> i32;
        pub fn gethostbyname(name: *const c_char) -> *mut HostEnt;
        pub fn gethostbyaddr(addr: *const c_char, len: i32, kind: i32) -> *mut HostEnt;
        pub fn getservbyname(name: *const c_char, proto: *const c_char) -> *mut ServEnt;
        pub fn getservbyport(port: i32, proto: *const c_char) -> *mut ServEnt;
        pub fn getprotobyname(name: *const c_char) -> *mut ProtoEnt;
        #[link_name = "WSAGetLastError"]
        pub fn wsa_get_last_error() -> i32;
    }

    pub const AF_INET: i32 = 2;
    pub const AF_INET6: i32 = 23;
}

#[cfg(unix)]
mod sys {
    use std::ffi::c_char;

    pub use libc::{
        AF_INET, AF_INET6, addrinfo as AddrInfo, freeaddrinfo, getaddrinfo, getnameinfo,
        getprotobyname, getservbyname, getservbyport, hostent as HostEnt,
    };

    unsafe extern "C" {
        pub fn gethostbyname(name: *const c_char) -> *mut HostEnt;
        pub fn gethostbyaddr(
            addr: *const libc::c_void,
            len: libc::socklen_t,
            kind: libc::c_int,
        ) -> *mut HostEnt;
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe extern "C" {
        #[link_name = "__h_errno_location"]
        fn h_errno_location() -> *mut libc::c_int;
    }

    /// `h_errno` after a failed `gethostby*` call.
    pub fn h_errno() -> i32 {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            // SAFETY: glibc / bionic return a valid per-thread pointer.
            unsafe { *h_errno_location() }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            1
        }
    }
}

/// Initialise Winsock once (`WSAStartup`); `std::net` does the same lazily,
/// but the resolver functions may run before any socket exists.
pub(crate) fn ensure_winsock() {
    #[cfg(windows)]
    {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            #[link(name = "ws2_32")]
            unsafe extern "system" {
                #[link_name = "WSAStartup"]
                fn wsa_startup(version: u16, data: *mut u8) -> i32;
            }
            let mut data = [0u8; 1024];
            // SAFETY: `data` is larger than `WSADATA` on every target.
            unsafe {
                wsa_startup(0x0202, data.as_mut_ptr());
            }
        });
    }
}

// ── Errors ───────────────────────────────────────────────────────────────────

/// The message CPython pairs with a `getaddrinfo()` / `getnameinfo()` error
/// code (`set_gaierror`): `gai_strerror()` on Unix, a fixed text on Windows
/// (no `HAVE_GAI_STRERROR`).
fn gai_message(code: i32) -> String {
    #[cfg(unix)]
    {
        // SAFETY: `gai_strerror` returns a static NUL-terminated string.
        let ptr = unsafe { libc::gai_strerror(code) };
        if ptr.is_null() {
            return "getaddrinfo failed".to_string();
        }
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(windows)]
    {
        let _ = code;
        "getaddrinfo failed".to_string()
    }
}

/// `set_gaierror(error)`: `EAI_SYSTEM` reports `errno` instead.
fn gai_error(code: i32) -> PyError {
    #[cfg(target_os = "linux")]
    if code == -11 {
        return PyError::from_io_error(&std::io::Error::last_os_error(), None);
    }
    gaierror(i64::from(code), &gai_message(code))
}

// ── Host-name encoding ───────────────────────────────────────────────────────

/// `PyUnicode_AsEncodedString(host, "idna")`: ASCII names pass through when
/// every label is valid; anything else goes through the `idna` codec, which
/// raises CPython's `UnicodeError`.
fn idna_bytes(interp: &mut Interpreter, host: &Value, text: &str) -> Result<Vec<u8>> {
    if text.is_ascii() {
        let labels: Vec<&str> = text.split('.').collect();
        let valid = labels[..labels.len() - 1]
            .iter()
            .all(|label| !label.is_empty() && label.len() < 64)
            && labels[labels.len() - 1].len() < 64;
        if valid || text.is_empty() {
            return Ok(text.as_bytes().to_vec());
        }
    }
    let encoded = method(interp, host, "encode", &[Value::string("idna")])?;
    match encoded.kind() {
        ValueKind::Bytes(bytes) => Ok(bytes.as_slice().to_vec()),
        _ => Err(PyError::named("TypeError", "idna codec returned non-bytes")),
    }
}

fn c_string(bytes: Vec<u8>) -> Result<CString> {
    CString::new(bytes).map_err(|_| PyError::named("ValueError", "embedded null byte"))
}

/// A host argument of `getaddrinfo()` (`str` → IDNA, `bytes`, `None`).
fn host_arg(interp: &mut Interpreter, host: &Value) -> Result<Option<CString>> {
    if host.is_none() {
        return Ok(None);
    }
    if let Some(text) = str_text(host) {
        return idna_bytes(interp, host, &text).and_then(c_string).map(Some);
    }
    if let ValueKind::Bytes(bytes) = host.kind() {
        return c_string(bytes.as_slice().to_vec()).map(Some);
    }
    Err(PyError::named(
        "TypeError",
        "getaddrinfo() argument 1 must be string or None",
    ))
}

/// A `"et"` / `"s"` host argument of the `gethostby*` functions: `str`
/// (IDNA-encoded), `bytes` or `bytearray`.
fn et_host(interp: &mut Interpreter, fname: &str, host: &Value) -> Result<CString> {
    if let Some(text) = str_text(host) {
        return idna_bytes(interp, host, &text).and_then(c_string);
    }
    if let ValueKind::Bytes(bytes) = host.kind() {
        return c_string(bytes.as_slice().to_vec());
    }
    if let Some(bytes) = pyrust_builtins::bytearray::as_bytearray_snapshot(host) {
        return c_string(bytes);
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "{fname}() argument 1 must be str, bytes or bytearray, not {}",
            value_type_name_str(host)
        ),
    ))
}

// ── getaddrinfo ──────────────────────────────────────────────────────────────

/// One `addrinfo` entry, copied out of the resolver's list.
pub(crate) struct AddrEntry {
    pub family: i64,
    pub socktype: i64,
    pub protocol: i64,
    pub canonname: String,
    pub addr: Option<SocketAddr>,
}

/// Decode the socket address `ptr` of family `family`.
///
/// # Safety
/// `ptr` must point at a `sockaddr_in` / `sockaddr_in6` of that family.
unsafe fn read_sockaddr(family: i32, ptr: *const u8) -> Option<SocketAddr> {
    if ptr.is_null() {
        return None;
    }
    #[cfg(windows)]
    {
        if family == sys::AF_INET {
            let sa = unsafe { &*ptr.cast::<sys::SockAddrIn>() };
            return Some(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::from(sa.sin_addr),
                u16::from_be(sa.sin_port),
            )));
        }
        if family == sys::AF_INET6 {
            let sa = unsafe { &*ptr.cast::<sys::SockAddrIn6>() };
            return Some(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::from(sa.sin6_addr),
                u16::from_be(sa.sin6_port),
                u32::from_be(sa.sin6_flowinfo),
                sa.sin6_scope_id,
            )));
        }
        None
    }
    #[cfg(unix)]
    {
        if family == sys::AF_INET {
            let sa = unsafe { &*ptr.cast::<libc::sockaddr_in>() };
            return Some(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::from(u32::from_be(sa.sin_addr.s_addr)),
                u16::from_be(sa.sin_port),
            )));
        }
        if family == sys::AF_INET6 {
            let sa = unsafe { &*ptr.cast::<libc::sockaddr_in6>() };
            return Some(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::from(sa.sin6_addr.s6_addr),
                u16::from_be(sa.sin6_port),
                u32::from_be(sa.sin6_flowinfo),
                sa.sin6_scope_id,
            )));
        }
        None
    }
}

/// `getaddrinfo(host, port, &hints, &res)` with the GIL released.  `Err`
/// carries the resolver's error code.
pub(crate) fn resolve(
    interp: &mut Interpreter,
    host: Option<&CString>,
    port: Option<&CString>,
    hints: (i32, i32, i32, i32),
) -> std::result::Result<Vec<AddrEntry>, i32> {
    ensure_winsock();
    let (family, socktype, protocol, flags) = hints;
    interp.release_gil_during(|| {
        // SAFETY: an all-zero `addrinfo` is a valid hints value.
        let mut hint: sys::AddrInfo = unsafe { std::mem::zeroed() };
        hint.ai_family = family;
        hint.ai_socktype = socktype;
        hint.ai_protocol = protocol;
        hint.ai_flags = flags;
        let mut res: *mut sys::AddrInfo = std::ptr::null_mut();
        // SAFETY: the C strings and the hints outlive the call; `res` is
        // freed below.
        let rc = unsafe {
            sys::getaddrinfo(
                host.map_or(std::ptr::null(), |h| h.as_ptr()),
                port.map_or(std::ptr::null(), |p| p.as_ptr()),
                &hint,
                &mut res,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        let mut out = Vec::new();
        let mut cur = res;
        while !cur.is_null() {
            // SAFETY: `cur` walks the list `getaddrinfo` returned.
            let ai = unsafe { &*cur };
            let canonname = if ai.ai_canonname.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(ai.ai_canonname) }
                    .to_string_lossy()
                    .into_owned()
            };
            out.push(AddrEntry {
                family: i64::from(ai.ai_family),
                socktype: i64::from(ai.ai_socktype),
                protocol: i64::from(ai.ai_protocol),
                canonname,
                addr: unsafe { read_sockaddr(ai.ai_family, ai.ai_addr.cast::<u8>()) },
            });
            cur = ai.ai_next;
        }
        // SAFETY: `res` came from `getaddrinfo`.
        unsafe { sys::freeaddrinfo(res) };
        Ok(out)
    })
}

/// The C `int` of an `"i"` argument.
fn c_int(interp: &mut Interpreter, value: &Value) -> Result<i32> {
    let n = crate::builtin_modules::bz2::support::ssize_of(interp, value)?;
    i32::try_from(n).map_err(|_| {
        PyError::named(
            "OverflowError",
            if n > 0 {
                "signed integer is greater than maximum"
            } else {
                "signed integer is less than minimum"
            },
        )
    })
}

/// `_socket.getaddrinfo(host, port, family=0, type=0, proto=0, flags=0)`:
/// the raw integer 5-tuples.
pub(crate) fn getaddrinfo(
    interp: &mut Interpreter,
    args: &[crate::interpreter::ExpandedCallArg],
) -> Result<Value> {
    let mut slots = crate::builtin_modules::json::args::parse_c(
        "getaddrinfo",
        &["host", "port", "family", "type", "proto", "flags"],
        2,
        args,
    )?;
    let host_val = slots[0].take().unwrap_or_else(Value::none);
    let port_val = slots[1].take().unwrap_or_else(Value::none);
    let mut ints = [0i32; 4];
    for (i, slot) in slots.iter_mut().skip(2).enumerate() {
        if let Some(v) = slot.take() {
            ints[i] = c_int(interp, &v)?;
        }
    }
    let host = host_arg(interp, &host_val)?;
    let port = match port_val.kind() {
        ValueKind::Int(n) => Some(c_string(n.to_string().into_bytes())?),
        ValueKind::BigInt(_) => {
            return Err(PyError::named(
                "OverflowError",
                "Python int too large to convert to C long",
            ));
        }
        ValueKind::Str(s) => Some(c_string(s.as_bytes().to_vec())?),
        ValueKind::Bytes(b) => Some(c_string(b.as_slice().to_vec())?),
        ValueKind::None => None,
        _ => match str_text(&port_val) {
            Some(text) => Some(c_string(text.into_bytes())?),
            None => return Err(os_error_msg("Int or String expected")),
        },
    };
    interp.emit_audit_event_with("socket.getaddrinfo", |_| {
        Ok([
            host_val.clone(),
            port_val.clone(),
            Value::int(i64::from(ints[0])),
            Value::int(i64::from(ints[1])),
            Value::int(i64::from(ints[2])),
        ])
    })?;
    let entries = resolve(
        interp,
        host.as_ref(),
        port.as_ref(),
        (ints[0], ints[1], ints[2], ints[3]),
    )
    .map_err(gai_error)?;
    let out = entries
        .into_iter()
        .map(|e| {
            Value::tuple(vec![
                Value::int(e.family),
                Value::int(e.socktype),
                Value::int(e.protocol),
                Value::string(e.canonname),
                e.addr.map_or_else(Value::none, sockaddr_to_py),
            ])
        })
        .collect();
    Ok(Value::list(out))
}

// ── setipaddr / gethostbyname ────────────────────────────────────────────────

/// CPython's `setipaddr(name, family)`: the address `name` designates
/// (`""` = any, `"<broadcast>"`, a numeric address, or a resolved name).
pub(crate) fn setipaddr(interp: &mut Interpreter, name: &CString, family: i32) -> Result<IpAddr> {
    let text = name.to_string_lossy();
    if text.is_empty() {
        let entries = resolve(interp, None, Some(&CString::from(c"0")), (family, 2, 0, 1))
            .map_err(gai_error)?;
        return entries
            .into_iter()
            .find_map(|e| e.addr)
            .map(|a| a.ip())
            .ok_or_else(|| os_error_msg("wildcard resolved to multiple address"));
    }
    if text == "255.255.255.255" || text == "<broadcast>" {
        if family != sys::AF_INET && family != 0 {
            return Err(os_error_msg("address family mismatched"));
        }
        return Ok(IpAddr::V4(Ipv4Addr::BROADCAST));
    }
    if (family == sys::AF_INET || family == 0)
        && let Ok(v4) = text.parse::<Ipv4Addr>()
    {
        return Ok(IpAddr::V4(v4));
    }
    if (family == sys::AF_INET6 || family == 0)
        && let Ok(v6) = text.parse::<Ipv6Addr>()
    {
        return Ok(IpAddr::V6(v6));
    }
    let entries = resolve(interp, Some(name), None, (family, 0, 0, 0)).map_err(gai_error)?;
    entries
        .into_iter()
        .find_map(|e| e.addr)
        .map(|a| a.ip())
        .ok_or_else(|| gai_error(-2))
}

/// `gethostbyname(hostname)`.
pub(crate) fn gethostbyname(interp: &mut Interpreter, host: &Value) -> Result<Value> {
    let name = et_host(interp, "gethostbyname", host)?;
    interp.emit_audit_event_with("socket.gethostbyname", |_| Ok([host.clone()]))?;
    let ip = setipaddr(interp, &name, sys::AF_INET)?;
    Ok(Value::string(ip.to_string()))
}

/// `gethost_common`: `(name, aliases, addresses)` from a `hostent`.
///
/// # Safety
/// `h` must be a live `hostent` (under `NETDB_LOCK` on Unix).
unsafe fn hostent_tuple(h: *const sys::HostEnt) -> (String, Vec<String>, Vec<String>) {
    let h = unsafe { &*h };
    let name = if h.h_name.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(h.h_name) }
            .to_string_lossy()
            .into_owned()
    };
    let mut aliases = Vec::new();
    if !h.h_aliases.is_null() {
        let mut p = h.h_aliases;
        while !unsafe { *p }.is_null() {
            aliases.push(unsafe { CStr::from_ptr(*p) }.to_string_lossy().into_owned());
            p = unsafe { p.add(1) };
        }
    }
    let mut addrs = Vec::new();
    if !h.h_addr_list.is_null() {
        let mut p = h.h_addr_list;
        let len = h.h_length as usize;
        while !unsafe { *p }.is_null() {
            let raw = unsafe { std::slice::from_raw_parts((*p).cast::<u8>(), len) };
            let text = match len {
                4 => Ipv4Addr::new(raw[0], raw[1], raw[2], raw[3]).to_string(),
                16 => {
                    let mut octets = [0u8; 16];
                    octets.copy_from_slice(raw);
                    Ipv6Addr::from(octets).to_string()
                }
                _ => String::new(),
            };
            addrs.push(text);
            p = unsafe { p.add(1) };
        }
    }
    (name, aliases, addrs)
}

fn hostent_value(entry: (String, Vec<String>, Vec<String>)) -> Value {
    let (name, aliases, addrs) = entry;
    Value::tuple(vec![
        Value::string(name),
        Value::list(aliases.into_iter().map(Value::string).collect()),
        Value::list(addrs.into_iter().map(Value::string).collect()),
    ])
}

/// The `herror` of a failed `gethostby*` call.
fn host_error() -> PyError {
    #[cfg(unix)]
    {
        let code = sys::h_errno();
        let msg = match code {
            1 => "Unknown host",
            2 => "Host name lookup failure",
            3 => "Unknown server error",
            4 => "No address associated with name",
            _ => "Resolver internal error",
        };
        herror(i64::from(code), msg)
    }
    #[cfg(windows)]
    {
        // SAFETY: plain Winsock error query.
        let code = unsafe { sys::wsa_get_last_error() };
        PyError::from_io_error(&std::io::Error::from_raw_os_error(code), None)
    }
}

/// `gethostbyname_ex(hostname)`.
pub(crate) fn gethostbyname_ex(interp: &mut Interpreter, host: &Value) -> Result<Value> {
    let name = et_host(interp, "gethostbyname_ex", host)?;
    interp.emit_audit_event_with("socket.gethostbyname", |_| Ok([host.clone()]))?;
    setipaddr(interp, &name, sys::AF_INET)?;
    let entry = interp.release_gil_during(|| {
        let _guard = NETDB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: `name` is NUL-terminated; the result is copied before the
        // lock is released.
        let h = unsafe { sys::gethostbyname(name.as_ptr()) };
        if h.is_null() {
            None
        } else {
            Some(unsafe { hostent_tuple(h) })
        }
    });
    entry.map(hostent_value).ok_or_else(host_error)
}

/// `gethostbyaddr(ip_address)`.
pub(crate) fn gethostbyaddr(interp: &mut Interpreter, host: &Value) -> Result<Value> {
    let name = et_host(interp, "gethostbyaddr", host)?;
    interp.emit_audit_event_with("socket.gethostbyaddr", |_| Ok([host.clone()]))?;
    let ip = setipaddr(interp, &name, 0)?;
    let entry = interp.release_gil_during(|| {
        let _guard = NETDB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (bytes, kind): (Vec<u8>, i32) = match ip {
            IpAddr::V4(v4) => (v4.octets().to_vec(), sys::AF_INET),
            IpAddr::V6(v6) => (v6.octets().to_vec(), sys::AF_INET6),
        };
        // SAFETY: `bytes` holds an `in_addr` / `in6_addr` of `kind`.
        #[cfg(windows)]
        let h = unsafe {
            sys::gethostbyaddr(bytes.as_ptr().cast::<c_char>(), bytes.len() as i32, kind)
        };
        #[cfg(unix)]
        let h = unsafe {
            sys::gethostbyaddr(
                bytes.as_ptr().cast::<libc::c_void>(),
                bytes.len() as libc::socklen_t,
                kind,
            )
        };
        if h.is_null() {
            None
        } else {
            Some(unsafe { hostent_tuple(h) })
        }
    });
    entry.map(hostent_value).ok_or_else(host_error)
}

// ── getnameinfo ─────────────────────────────────────────────────────────────

/// `getnameinfo(sockaddr, flags)`.
pub(crate) fn getnameinfo(interp: &mut Interpreter, sa: &Value, flags: i32) -> Result<Value> {
    let ValueKind::Tuple(items) = sa.kind() else {
        return Err(PyError::named(
            "TypeError",
            "getnameinfo() argument 1 must be a tuple",
        ));
    };
    let illegal = || PyError::named("TypeError", "getnameinfo(): illegal sockaddr argument");
    if !(2..=4).contains(&items.len()) {
        return Err(illegal());
    }
    let Some(host) = str_text(&items[0]) else {
        return Err(illegal());
    };
    let port = c_int(interp, &items[1])?;
    interp.emit_audit_event_with("socket.getnameinfo", |_| Ok([sa.clone()]))?;
    let mut unsigned = [0u32; 2];
    for (i, item) in items.iter().skip(2).enumerate() {
        let n = crate::builtin_modules::bz2::support::ssize_of(interp, item)?;
        unsigned[i] = u32::try_from(n).map_err(|_| {
            PyError::named(
                "OverflowError",
                if n < 0 {
                    "can't convert negative int to unsigned"
                } else {
                    "Python int too large to convert to C unsigned long"
                },
            )
        })?;
    }
    let (flowinfo, scope_id) = (unsigned[0], unsigned[1]);
    if flowinfo > 0xfffff {
        return Err(PyError::named(
            "OverflowError",
            "getnameinfo(): flowinfo must be 0-1048575.",
        ));
    }
    let host_c = c_string(host.into_bytes())?;
    let port_c = c_string(port.to_string().into_bytes())?;
    // AF_UNSPEC, SOCK_DGRAM, AI_NUMERICHOST.
    #[cfg(windows)]
    let numeric_host = 4;
    #[cfg(unix)]
    let numeric_host = libc::AI_NUMERICHOST;
    let entries = resolve(
        interp,
        Some(&host_c),
        Some(&port_c),
        (0, 2, 0, numeric_host),
    )
    .map_err(gai_error)?;
    if entries.len() > 1 {
        return Err(os_error_msg("sockaddr resolved to multiple addresses"));
    }
    let Some(addr) = entries.into_iter().next().and_then(|e| e.addr) else {
        return Err(gai_error(-2));
    };
    let addr = match addr {
        SocketAddr::V4(v4) => {
            if items.len() != 2 {
                return Err(os_error_msg("IPv4 sockaddr must be 2 tuple"));
            }
            SocketAddr::V4(v4)
        }
        SocketAddr::V6(v6) => {
            SocketAddr::V6(SocketAddrV6::new(*v6.ip(), v6.port(), flowinfo, scope_id))
        }
    };
    let result = interp.release_gil_during(|| name_info(addr, flags));
    let (h, s) = result.map_err(gai_error)?;
    Ok(Value::tuple(vec![Value::string(h), Value::string(s)]))
}

/// `getnameinfo(3)` on `addr`.
fn name_info(addr: SocketAddr, flags: i32) -> std::result::Result<(String, String), i32> {
    let mut host = [0 as c_char; 1025];
    let mut serv = [0 as c_char; 32];
    #[cfg(windows)]
    let rc = {
        let (storage, len): (Vec<u8>, i32) = match addr {
            SocketAddr::V4(v4) => {
                let sa = sys::SockAddrIn {
                    sin_family: sys::AF_INET as u16,
                    sin_port: v4.port().to_be(),
                    sin_addr: v4.ip().octets(),
                    sin_zero: [0; 8],
                };
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        (&sa as *const sys::SockAddrIn).cast::<u8>(),
                        std::mem::size_of::<sys::SockAddrIn>(),
                    )
                };
                (
                    bytes.to_vec(),
                    std::mem::size_of::<sys::SockAddrIn>() as i32,
                )
            }
            SocketAddr::V6(v6) => {
                let sa = sys::SockAddrIn6 {
                    sin6_family: sys::AF_INET6 as u16,
                    sin6_port: v6.port().to_be(),
                    sin6_flowinfo: v6.flowinfo().to_be(),
                    sin6_addr: v6.ip().octets(),
                    sin6_scope_id: v6.scope_id(),
                };
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        (&sa as *const sys::SockAddrIn6).cast::<u8>(),
                        std::mem::size_of::<sys::SockAddrIn6>(),
                    )
                };
                (
                    bytes.to_vec(),
                    std::mem::size_of::<sys::SockAddrIn6>() as i32,
                )
            }
        };
        // SAFETY: `storage` holds a sockaddr of `len` bytes; the buffers are
        // sized as passed.
        unsafe {
            sys::getnameinfo(
                storage.as_ptr(),
                len,
                host.as_mut_ptr(),
                host.len() as u32,
                serv.as_mut_ptr(),
                serv.len() as u32,
                flags,
            )
        }
    };
    #[cfg(unix)]
    let rc = {
        let (storage, len) = unix_sockaddr(addr);
        // SAFETY: as above.
        unsafe {
            sys::getnameinfo(
                (&storage as *const libc::sockaddr_storage).cast::<libc::sockaddr>(),
                len,
                host.as_mut_ptr(),
                host.len() as libc::socklen_t,
                serv.as_mut_ptr(),
                serv.len() as libc::socklen_t,
                flags,
            )
        }
    };
    if rc != 0 {
        return Err(rc);
    }
    // SAFETY: `getnameinfo` NUL-terminates both buffers on success.
    let h = unsafe { CStr::from_ptr(host.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let s = unsafe { CStr::from_ptr(serv.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    Ok((h, s))
}

/// A `sockaddr_storage` holding `addr`.
#[cfg(unix)]
fn unix_sockaddr(addr: SocketAddr) -> (libc::sockaddr_storage, libc::socklen_t) {
    // SAFETY: all-zero is a valid `sockaddr_storage`.
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let len = match addr {
        SocketAddr::V4(v4) => {
            // SAFETY: `sockaddr_storage` is large and aligned enough.
            let sa = unsafe {
                &mut *(&mut storage as *mut libc::sockaddr_storage).cast::<libc::sockaddr_in>()
            };
            sa.sin_family = libc::AF_INET as libc::sa_family_t;
            sa.sin_port = v4.port().to_be();
            sa.sin_addr = libc::in_addr {
                s_addr: u32::from(*v4.ip()).to_be(),
            };
            std::mem::size_of::<libc::sockaddr_in>()
        }
        SocketAddr::V6(v6) => {
            // SAFETY: as above.
            let sa = unsafe {
                &mut *(&mut storage as *mut libc::sockaddr_storage).cast::<libc::sockaddr_in6>()
            };
            sa.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            sa.sin6_port = v6.port().to_be();
            sa.sin6_flowinfo = v6.flowinfo().to_be();
            sa.sin6_addr = libc::in6_addr {
                s6_addr: v6.ip().octets(),
            };
            sa.sin6_scope_id = v6.scope_id();
            std::mem::size_of::<libc::sockaddr_in6>()
        }
    };
    (storage, len as libc::socklen_t)
}

// ── getservbyname / getservbyport / getprotobyname ───────────────────────────

/// An `"s"` argument (`str` only).
fn s_arg(fname: &str, index: usize, value: &Value) -> Result<CString> {
    match str_text(value) {
        Some(text) => c_string(text.into_bytes()),
        None => Err(PyError::named(
            "TypeError",
            format!(
                "{fname}() argument {index} must be str, not {}",
                value_type_name_str(value)
            ),
        )),
    }
}

/// `getservbyname(servicename[, protocolname])`.
pub(crate) fn getservbyname(
    interp: &mut Interpreter,
    name: &Value,
    proto: Option<&Value>,
) -> Result<Value> {
    ensure_winsock();
    let name = s_arg("getservbyname", 1, name)?;
    let proto = proto.map(|p| s_arg("getservbyname", 2, p)).transpose()?;
    let port = interp.release_gil_during(|| {
        let _guard = NETDB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: NUL-terminated arguments; the entry is read under the lock.
        let sp = unsafe {
            sys::getservbyname(
                name.as_ptr(),
                proto.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            )
        };
        if sp.is_null() {
            None
        } else {
            Some(i64::from(u16::from_be(unsafe { (*sp).s_port } as u16)))
        }
    });
    port.map(Value::int)
        .ok_or_else(|| os_error_msg("service/proto not found"))
}

/// `getservbyport(port[, protocolname])`.
pub(crate) fn getservbyport(
    interp: &mut Interpreter,
    port: &Value,
    proto: Option<&Value>,
) -> Result<Value> {
    ensure_winsock();
    let port = c_int(interp, port)?;
    let proto = proto.map(|p| s_arg("getservbyport", 2, p)).transpose()?;
    if !(0..=0xffff).contains(&port) {
        return Err(PyError::named(
            "OverflowError",
            "getservbyport: port must be 0-65535.",
        ));
    }
    let name = interp.release_gil_during(|| {
        let _guard = NETDB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let net_port = i32::from((port as u16).to_be());
        // SAFETY: as in `getservbyname`.
        let sp = unsafe {
            sys::getservbyport(
                net_port,
                proto.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            )
        };
        if sp.is_null() || unsafe { (*sp).s_name }.is_null() {
            None
        } else {
            Some(
                unsafe { CStr::from_ptr((*sp).s_name) }
                    .to_string_lossy()
                    .into_owned(),
            )
        }
    });
    name.map(Value::string)
        .ok_or_else(|| os_error_msg("port/proto not found"))
}

/// `getprotobyname(name)`.
pub(crate) fn getprotobyname(interp: &mut Interpreter, name: &Value) -> Result<Value> {
    ensure_winsock();
    let name = s_arg("getprotobyname", 1, name)?;
    let proto = interp.release_gil_during(|| {
        let _guard = NETDB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: as in `getservbyname`.
        let sp = unsafe { sys::getprotobyname(name.as_ptr()) };
        if sp.is_null() {
            None
        } else {
            Some(i64::from(unsafe { (*sp).p_proto }))
        }
    });
    proto
        .map(Value::int)
        .ok_or_else(|| os_error_msg("protocol not found"))
}
