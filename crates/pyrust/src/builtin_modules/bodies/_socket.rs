// `_socket` module — 100% native Rust port of CPython 3.12.3's
// `Modules/socketmodule.c` (issues #3205, #3611); `socket` (`Lib/socket.py`)
// is built on top of it in `socket.rs`.
//
// The OS sockets are `std::net` objects (`TcpListener`, `TcpStream`,
// `UdpSocket`) behind an internal `_socket_handle`, plus cross-platform OS
// readiness polling (`libc::poll` on Unix, Winsock2 `select` on Windows)
// shared with `select`, `selectors` and `asyncio`.
//
// `_socket.socket` keeps its state in the instance `__dict__` (`_handle`,
// `_family`, `_type`, `_proto`), the layout `ssl.SSLSocket` (a subclass of
// `socket.socket`) builds directly.  The name-service functions call the
// platform resolver (`_socket/resolver.rs`); the constant tables live in
// `_socket/constants.rs` and the socket object methods in
// `_socket/methods.rs`.
//
// Reference: <https://docs.python.org/3.12/library/socket.html>

#[path = "_socket/constants.rs"]
mod constants;
#[path = "_socket/docs.rs"]
mod docs;
#[path = "_socket/methods.rs"]
mod methods;
#[path = "_socket/resolver.rs"]
mod resolver;

use std::any::Any;
use std::cell::RefCell;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::net::{TcpListener, TcpStream, UdpSocket};
#[cfg(unix)]
use std::os::unix::net::{SocketAddr as UnixSocketAddr, UnixListener, UnixStream};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use pyrust_core::{BuiltinTypeOps, PyErrorKind, builtin_ops_is};
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

pub(crate) use self::methods::{
    close as c_close, detach as c_detach, init as c_init, int_attr, wrap_handle_as_socket,
};

// ── Platform constants ───────────────────────────────────────────────────────

#[cfg(unix)]
mod plat {
    pub const AF_UNIX: i64 = libc::AF_UNIX as i64;
    pub const AF_INET: i64 = libc::AF_INET as i64;
    pub const AF_INET6: i64 = libc::AF_INET6 as i64;
    pub const SOCK_STREAM: i64 = libc::SOCK_STREAM as i64;
    pub const SOCK_DGRAM: i64 = libc::SOCK_DGRAM as i64;
    pub const SOL_SOCKET: i64 = libc::SOL_SOCKET as i64;
    pub const SO_REUSEADDR: i64 = libc::SO_REUSEADDR as i64;
    pub const SO_KEEPALIVE: i64 = libc::SO_KEEPALIVE as i64;
    pub const SO_BROADCAST: i64 = libc::SO_BROADCAST as i64;
    pub const SO_RCVBUF: i64 = libc::SO_RCVBUF as i64;
    pub const SO_SNDBUF: i64 = libc::SO_SNDBUF as i64;
    pub const IPPROTO_TCP: i64 = libc::IPPROTO_TCP as i64;
    pub const IPPROTO_UDP: i64 = libc::IPPROTO_UDP as i64;
    pub const IPPROTO_IPV6: i64 = libc::IPPROTO_IPV6 as i64;
    pub const TCP_NODELAY: i64 = libc::TCP_NODELAY as i64;
    pub const IPV6_V6ONLY: i64 = libc::IPV6_V6ONLY as i64;
    pub const SHUT_RD: i64 = libc::SHUT_RD as i64;
    pub const SHUT_WR: i64 = libc::SHUT_WR as i64;
    pub const SHUT_RDWR: i64 = libc::SHUT_RDWR as i64;
    pub const SOMAXCONN: i64 = libc::SOMAXCONN as i64;
    pub const MSG_PEEK: i64 = libc::MSG_PEEK as i64;
    pub const SO_TYPE: i64 = libc::SO_TYPE as i64;
    pub const SO_ACCEPTCONN: i64 = libc::SO_ACCEPTCONN as i64;
    pub const EISCONN: i64 = libc::EISCONN as i64;
    pub const EOPNOTSUPP: i64 = libc::EOPNOTSUPP as i64;
    pub const EBADF: i64 = libc::EBADF as i64;
    pub const EINVAL: i64 = libc::EINVAL as i64;
    /// `EINVAL` as a socket error (`WSAEINVAL` on Windows).
    pub const SOCK_EINVAL: i64 = libc::EINVAL as i64;
    pub const ENOTCONN: i64 = libc::ENOTCONN as i64;
    pub const EDESTADDRREQ: i64 = libc::EDESTADDRREQ as i64;
    pub const EAFNOSUPPORT: i64 = libc::EAFNOSUPPORT as i64;
    pub const EPROTONOSUPPORT: i64 = libc::EPROTONOSUPPORT as i64;
    pub const ESOCKTNOSUPPORT: i64 = libc::ESOCKTNOSUPPORT as i64;
    pub const ECONNREFUSED: i64 = libc::ECONNREFUSED as i64;
    pub const ETIMEDOUT: i64 = libc::ETIMEDOUT as i64;
    pub const EAGAIN: i64 = libc::EAGAIN as i64;
}

#[cfg(windows)]
mod plat {
    pub const AF_INET: i64 = 2;
    pub const AF_INET6: i64 = 23;
    pub const SOCK_STREAM: i64 = 1;
    pub const SOCK_DGRAM: i64 = 2;
    pub const SOL_SOCKET: i64 = 0xffff;
    pub const SO_REUSEADDR: i64 = 0x0004;
    pub const SO_KEEPALIVE: i64 = 0x0008;
    pub const SO_BROADCAST: i64 = 0x0020;
    pub const SO_RCVBUF: i64 = 0x1002;
    pub const SO_SNDBUF: i64 = 0x1001;
    pub const IPPROTO_TCP: i64 = 6;
    pub const IPPROTO_UDP: i64 = 17;
    pub const IPPROTO_IPV6: i64 = 41;
    pub const TCP_NODELAY: i64 = 1;
    pub const IPV6_V6ONLY: i64 = 27;
    pub const SHUT_RD: i64 = 0;
    pub const SHUT_WR: i64 = 1;
    pub const SHUT_RDWR: i64 = 2;
    pub const SOMAXCONN: i64 = 0x7fffffff;
    pub const MSG_PEEK: i64 = 2;
    pub const SO_TYPE: i64 = 0x1008;
    pub const SO_ACCEPTCONN: i64 = 0x0002;
    pub const EISCONN: i64 = 10056;
    pub const EOPNOTSUPP: i64 = 10045;
    pub const ENOTSOCK: i64 = 10038;
    pub const EBADF: i64 = 9;
    pub const EINVAL: i64 = 22;
    /// `EINVAL` as a socket error (`WSAEINVAL` on Windows).
    pub const SOCK_EINVAL: i64 = 10022;
    pub const ENOTCONN: i64 = 10057;
    pub const EDESTADDRREQ: i64 = 10039;
    pub const EAFNOSUPPORT: i64 = 10047;
    pub const EPROTONOSUPPORT: i64 = 10043;
    pub const ESOCKTNOSUPPORT: i64 = 10044;
    pub const ECONNREFUSED: i64 = 10061;
    pub const ETIMEDOUT: i64 = 10060;
    pub const EAGAIN: i64 = 10035;
    pub const SIO_RCVALL: u32 = 0x9800_0001;
    pub const SIO_KEEPALIVE_VALS: u32 = 0x9800_0004;
    pub const SIO_LOOPBACK_FAST_PATH: u32 = 0x9800_0010;
}

// ── Cross-platform low-level socket FFI ──────────────────────────────────────

#[cfg(windows)]
mod win_ffi {
    #[repr(C)]
    pub struct Timeval {
        pub tv_sec: i32,
        pub tv_usec: i32,
    }

    /// Winsock2 `fd_set` with capacity for up to 1024 handles.
    /// `#[repr(C)]` matches the Windows C ABI alignment of `u_int` + `SOCKET`.
    #[repr(C)]
    pub struct WinFdSet {
        pub fd_count: u32,
        pub fd_array: [usize; 1024],
    }

    impl WinFdSet {
        pub fn new_boxed() -> Box<Self> {
            Box::new(Self {
                fd_count: 0,
                fd_array: [0; 1024],
            })
        }

        pub fn push(&mut self, sock: usize) -> bool {
            let idx = self.fd_count as usize;
            if idx >= self.fd_array.len() {
                return false;
            }
            self.fd_array[idx] = sock;
            self.fd_count += 1;
            true
        }

        pub fn contains(&self, sock: usize) -> bool {
            let count = (self.fd_count as usize).min(self.fd_array.len());
            self.fd_array[..count].contains(&sock)
        }
    }

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        #[link_name = "select"]
        pub fn ws_select(
            nfds: i32,
            readfds: *mut WinFdSet,
            writefds: *mut WinFdSet,
            exceptfds: *mut WinFdSet,
            timeout: *const Timeval,
        ) -> i32;

        #[link_name = "WSAGetLastError"]
        pub fn wsa_get_last_error() -> i32;

        #[link_name = "setsockopt"]
        pub fn ws_setsockopt(
            s: usize,
            level: i32,
            optname: i32,
            optval: *const u8,
            optlen: i32,
        ) -> i32;

        #[link_name = "getsockopt"]
        pub fn ws_getsockopt(
            s: usize,
            level: i32,
            optname: i32,
            optval: *mut u8,
            optlen: *mut i32,
        ) -> i32;

        #[link_name = "gethostname"]
        pub fn ws_gethostname(name: *mut u8, namelen: i32) -> i32;

        #[link_name = "listen"]
        pub fn ws_listen(s: usize, backlog: i32) -> i32;

        #[link_name = "closesocket"]
        pub fn ws_closesocket(s: usize) -> i32;

        #[link_name = "WSAIoctl"]
        pub fn ws_ioctl(
            s: usize,
            dw_io_control_code: u32,
            lpv_in_buffer: *const u8,
            cb_in_buffer: u32,
            lpv_out_buffer: *mut u8,
            cb_out_buffer: u32,
            lpcb_bytes_returned: *mut u32,
            lp_overlapped: *mut u8,
            lp_completion_routine: *const u8,
        ) -> i32;
    }

    #[repr(C)]
    pub struct TcpKeepalive {
        pub onoff: u32,
        pub keepalivetime: u32,
        pub keepaliveinterval: u32,
    }
}

/// Cross-platform OS readiness check on raw socket handles/fds.
///
/// Used both by `selectors.SelectSelector` / `DefaultSelector` and by
/// `socket.accept()` when a finite timeout is active.
pub(crate) fn select_raw_handles(
    read_fds: &[i64],
    write_fds: &[i64],
    timeout: Option<Duration>,
) -> Result<(Vec<i64>, Vec<i64>)> {
    if read_fds.is_empty() && write_fds.is_empty() {
        if let Some(dur) = timeout
            && !dur.is_zero()
        {
            std::thread::sleep(dur);
        }
        return Ok((Vec::new(), Vec::new()));
    }

    #[cfg(unix)]
    {
        let mut unique: Vec<(i64, i16)> = Vec::new();
        for &fd in read_fds {
            if fd < 0 {
                return Err(os_error(plat::EBADF, "Bad file descriptor"));
            }
            if let Some(entry) = unique.iter_mut().find(|(f, _)| *f == fd) {
                entry.1 |= libc::POLLIN;
            } else {
                unique.push((fd, libc::POLLIN));
            }
        }
        for &fd in write_fds {
            if fd < 0 {
                return Err(os_error(plat::EBADF, "Bad file descriptor"));
            }
            if let Some(entry) = unique.iter_mut().find(|(f, _)| *f == fd) {
                entry.1 |= libc::POLLOUT;
            } else {
                unique.push((fd, libc::POLLOUT));
            }
        }

        let mut pfds: Vec<libc::pollfd> = unique
            .iter()
            .map(|&(fd, events)| libc::pollfd {
                fd: fd as libc::c_int,
                events,
                revents: 0,
            })
            .collect();

        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            for pfd in &mut pfds {
                pfd.revents = 0;
            }
            let timeout_ms: libc::c_int = match (timeout, deadline) {
                (None, _) => -1,
                (Some(d), _) if d.is_zero() => 0,
                (Some(_), Some(dl)) => {
                    let rem = dl.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        0
                    } else {
                        let ms = rem.as_millis();
                        if ms == 0 {
                            1
                        } else {
                            ms.min(libc::c_int::MAX as u128) as libc::c_int
                        }
                    }
                }
                _ => 0,
            };

            let rc =
                unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == ErrorKind::Interrupted {
                    if let Some(dl) = deadline
                        && Instant::now() >= dl
                    {
                        return Ok((Vec::new(), Vec::new()));
                    }
                    continue;
                }
                return Err(PyError::from_io_error(&err, None));
            }
            if rc == 0 {
                return Ok((Vec::new(), Vec::new()));
            }
            for pfd in &pfds {
                if (pfd.revents & libc::POLLNVAL) != 0 {
                    return Err(os_error(plat::EBADF, "Bad file descriptor"));
                }
            }
            let mut ready_r = Vec::new();
            let mut ready_w = Vec::new();
            for &fd in read_fds {
                if let Some(pfd) = pfds.iter().find(|p| p.fd as i64 == fd)
                    && (pfd.revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP)) != 0
                    && !ready_r.contains(&fd)
                {
                    ready_r.push(fd);
                }
            }
            for &fd in write_fds {
                if let Some(pfd) = pfds.iter().find(|p| p.fd as i64 == fd)
                    && (pfd.revents & (libc::POLLOUT | libc::POLLERR | libc::POLLHUP)) != 0
                    && !ready_w.contains(&fd)
                {
                    ready_w.push(fd);
                }
            }
            return Ok((ready_r, ready_w));
        }
    }

    #[cfg(windows)]
    {
        let mut rset = win_ffi::WinFdSet::new_boxed();
        let mut wset = win_ffi::WinFdSet::new_boxed();
        let mut xset = win_ffi::WinFdSet::new_boxed();

        for &fd in read_fds {
            if fd < 0 {
                return Err(os_error(plat::EBADF, "Bad file descriptor"));
            }
            if !rset.push(fd as usize) {
                return Err(PyError::named(
                    "ValueError",
                    "too many file descriptors in select()".to_string(),
                ));
            }
        }
        for &fd in write_fds {
            if fd < 0 {
                return Err(os_error(plat::EBADF, "Bad file descriptor"));
            }
            if !wset.push(fd as usize) || !xset.push(fd as usize) {
                return Err(PyError::named(
                    "ValueError",
                    "too many file descriptors in select()".to_string(),
                ));
            }
        }

        let tv = timeout.map(|d| win_ffi::Timeval {
            tv_sec: d.as_secs().min(i32::MAX as u64) as i32,
            tv_usec: d.subsec_micros() as i32,
        });
        let rptr = if rset.fd_count > 0 {
            &mut *rset as *mut win_ffi::WinFdSet
        } else {
            std::ptr::null_mut()
        };
        let wptr = if wset.fd_count > 0 {
            &mut *wset as *mut win_ffi::WinFdSet
        } else {
            std::ptr::null_mut()
        };
        let xptr = if xset.fd_count > 0 {
            &mut *xset as *mut win_ffi::WinFdSet
        } else {
            std::ptr::null_mut()
        };
        let tvptr = match &tv {
            Some(t) => t as *const win_ffi::Timeval,
            None => std::ptr::null(),
        };

        let rc = unsafe { win_ffi::ws_select(0, rptr, wptr, xptr, tvptr) };
        if rc < 0 {
            let code = unsafe { win_ffi::wsa_get_last_error() };
            let err = std::io::Error::from_raw_os_error(code);
            return Err(PyError::from_io_error(&err, None));
        }
        if rc == 0 {
            return Ok((Vec::new(), Vec::new()));
        }

        let mut ready_r = Vec::new();
        for &fd in read_fds {
            if rset.contains(fd as usize) && !ready_r.contains(&fd) {
                ready_r.push(fd);
            }
        }
        let mut ready_w = Vec::new();
        for &fd in write_fds {
            if (wset.contains(fd as usize) || xset.contains(fd as usize)) && !ready_w.contains(&fd)
            {
                ready_w.push(fd);
            }
        }
        Ok((ready_r, ready_w))
    }
}

/// Cross-platform 3-set OS `select()` on raw socket handles/fds for the
/// `select` stdlib module (`select.select(rlist, wlist, xlist[, timeout])`).
pub(crate) fn select_raw_handles_3(
    read_fds: &[i64],
    write_fds: &[i64],
    except_fds: &[i64],
    timeout: Option<Duration>,
) -> Result<(Vec<i64>, Vec<i64>, Vec<i64>)> {
    #[cfg(unix)]
    {
        let fd_setsize = libc::FD_SETSIZE as i64;
        for &fd in read_fds.iter().chain(write_fds).chain(except_fds) {
            if fd < 0 {
                return Err(PyError::named(
                    "ValueError",
                    format!("file descriptor cannot be a negative integer ({fd})"),
                ));
            }
            if fd >= fd_setsize {
                return Err(PyError::named(
                    "ValueError",
                    "filedescriptor out of range in select()".to_string(),
                ));
            }
        }

        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            let mut rset: libc::fd_set = unsafe { std::mem::zeroed() };
            let mut wset: libc::fd_set = unsafe { std::mem::zeroed() };
            let mut xset: libc::fd_set = unsafe { std::mem::zeroed() };
            unsafe {
                libc::FD_ZERO(&mut rset);
                libc::FD_ZERO(&mut wset);
                libc::FD_ZERO(&mut xset);
            }
            let mut max_fd: libc::c_int = -1;
            for &fd in read_fds {
                let cfd = fd as libc::c_int;
                unsafe { libc::FD_SET(cfd, &mut rset) };
                if cfd > max_fd {
                    max_fd = cfd;
                }
            }
            for &fd in write_fds {
                let cfd = fd as libc::c_int;
                unsafe { libc::FD_SET(cfd, &mut wset) };
                if cfd > max_fd {
                    max_fd = cfd;
                }
            }
            for &fd in except_fds {
                let cfd = fd as libc::c_int;
                unsafe { libc::FD_SET(cfd, &mut xset) };
                if cfd > max_fd {
                    max_fd = cfd;
                }
            }

            let mut tv = match (timeout, deadline) {
                (None, _) => None,
                (Some(d), _) if d.is_zero() => Some(libc::timeval {
                    tv_sec: 0,
                    tv_usec: 0,
                }),
                (Some(_), Some(dl)) => {
                    let rem = dl.saturating_duration_since(Instant::now());
                    Some(libc::timeval {
                        tv_sec: rem.as_secs() as libc::time_t,
                        tv_usec: rem.subsec_micros() as libc::suseconds_t,
                    })
                }
                _ => Some(libc::timeval {
                    tv_sec: 0,
                    tv_usec: 0,
                }),
            };
            let tv_ptr = match tv.as_mut() {
                Some(t) => t as *mut libc::timeval,
                None => std::ptr::null_mut(),
            };
            let rptr = if read_fds.is_empty() {
                std::ptr::null_mut()
            } else {
                &mut rset as *mut libc::fd_set
            };
            let wptr = if write_fds.is_empty() {
                std::ptr::null_mut()
            } else {
                &mut wset as *mut libc::fd_set
            };
            let xptr = if except_fds.is_empty() {
                std::ptr::null_mut()
            } else {
                &mut xset as *mut libc::fd_set
            };

            let rc = unsafe { libc::select(max_fd + 1, rptr, wptr, xptr, tv_ptr) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == ErrorKind::Interrupted {
                    if let Some(dl) = deadline
                        && Instant::now() >= dl
                    {
                        return Ok((Vec::new(), Vec::new(), Vec::new()));
                    }
                    continue;
                }
                return Err(PyError::from_io_error(&err, None));
            }
            if rc == 0 {
                return Ok((Vec::new(), Vec::new(), Vec::new()));
            }
            let ready_r = read_fds
                .iter()
                .copied()
                .filter(|&fd| unsafe { libc::FD_ISSET(fd as libc::c_int, &rset) })
                .collect();
            let ready_w = write_fds
                .iter()
                .copied()
                .filter(|&fd| unsafe { libc::FD_ISSET(fd as libc::c_int, &wset) })
                .collect();
            let ready_x = except_fds
                .iter()
                .copied()
                .filter(|&fd| unsafe { libc::FD_ISSET(fd as libc::c_int, &xset) })
                .collect();
            return Ok((ready_r, ready_w, ready_x));
        }
    }

    #[cfg(windows)]
    {
        let mut rset = win_ffi::WinFdSet::new_boxed();
        let mut wset = win_ffi::WinFdSet::new_boxed();
        let mut xset = win_ffi::WinFdSet::new_boxed();

        for &fd in read_fds {
            if fd < 0 {
                return Err(PyError::named(
                    "ValueError",
                    format!("file descriptor cannot be a negative integer ({fd})"),
                ));
            }
            if !rset.push(fd as usize) {
                return Err(PyError::named(
                    "ValueError",
                    "too many file descriptors in select()".to_string(),
                ));
            }
        }
        for &fd in write_fds {
            if fd < 0 {
                return Err(PyError::named(
                    "ValueError",
                    format!("file descriptor cannot be a negative integer ({fd})"),
                ));
            }
            if !wset.push(fd as usize) {
                return Err(PyError::named(
                    "ValueError",
                    "too many file descriptors in select()".to_string(),
                ));
            }
        }
        for &fd in except_fds {
            if fd < 0 {
                return Err(PyError::named(
                    "ValueError",
                    format!("file descriptor cannot be a negative integer ({fd})"),
                ));
            }
            if !xset.push(fd as usize) {
                return Err(PyError::named(
                    "ValueError",
                    "too many file descriptors in select()".to_string(),
                ));
            }
        }

        let tv = timeout.map(|d| win_ffi::Timeval {
            tv_sec: d.as_secs().min(i32::MAX as u64) as i32,
            tv_usec: d.subsec_micros() as i32,
        });
        let rptr = if rset.fd_count > 0 {
            &mut *rset as *mut win_ffi::WinFdSet
        } else {
            std::ptr::null_mut()
        };
        let wptr = if wset.fd_count > 0 {
            &mut *wset as *mut win_ffi::WinFdSet
        } else {
            std::ptr::null_mut()
        };
        let xptr = if xset.fd_count > 0 {
            &mut *xset as *mut win_ffi::WinFdSet
        } else {
            std::ptr::null_mut()
        };
        let tvptr = match &tv {
            Some(t) => t as *const win_ffi::Timeval,
            None => std::ptr::null(),
        };

        let rc = unsafe { win_ffi::ws_select(0, rptr, wptr, xptr, tvptr) };
        if rc < 0 {
            let code = unsafe { win_ffi::wsa_get_last_error() };
            let err = std::io::Error::from_raw_os_error(code);
            return Err(PyError::from_io_error(&err, None));
        }
        if rc == 0 {
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        }

        let ready_r = read_fds
            .iter()
            .copied()
            .filter(|&fd| rset.contains(fd as usize))
            .collect();
        let ready_w = write_fds
            .iter()
            .copied()
            .filter(|&fd| wset.contains(fd as usize))
            .collect();
        let ready_x = except_fds
            .iter()
            .copied()
            .filter(|&fd| xset.contains(fd as usize))
            .collect();
        Ok((ready_r, ready_w, ready_x))
    }
}

fn raw_setsockopt_int(raw: i64, level: i32, optname: i32, val: i32) -> std::io::Result<()> {
    let bytes = val.to_ne_bytes();
    raw_setsockopt_buf(raw, level, optname, Some(&bytes), bytes.len())
}

fn raw_getsockopt_int(raw: i64, level: i32, optname: i32) -> std::io::Result<i32> {
    let bytes = raw_getsockopt_buf(raw, level, optname, std::mem::size_of::<i32>())?;
    let mut word = [0u8; 4];
    let n = bytes.len().min(4);
    word[..n].copy_from_slice(&bytes[..n]);
    Ok(i32::from_ne_bytes(word))
}

/// The last socket error of the calling thread (`errno` / `WSAGetLastError`).
fn last_socket_error() -> std::io::Error {
    #[cfg(windows)]
    {
        // SAFETY: plain Winsock error query.
        let code = unsafe { win_ffi::wsa_get_last_error() };
        std::io::Error::from_raw_os_error(code)
    }
    #[cfg(not(windows))]
    {
        std::io::Error::last_os_error()
    }
}

/// `getsockopt(raw, level, optname)` into a `buflen`-byte buffer.
fn raw_getsockopt_buf(
    raw: i64,
    level: i32,
    optname: i32,
    buflen: usize,
) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![0u8; buflen];
    #[cfg(unix)]
    let rc = {
        let mut len = buflen as libc::socklen_t;
        // SAFETY: `buf` holds `len` writable bytes.
        let rc = unsafe {
            libc::getsockopt(
                raw as libc::c_int,
                level,
                optname,
                buf.as_mut_ptr().cast::<libc::c_void>(),
                &mut len,
            )
        };
        buf.truncate(len as usize);
        rc
    };
    #[cfg(windows)]
    let rc = {
        let mut len = buflen as i32;
        // SAFETY: as above.
        let rc = unsafe {
            win_ffi::ws_getsockopt(raw as usize, level, optname, buf.as_mut_ptr(), &mut len)
        };
        buf.truncate(len.max(0) as usize);
        rc
    };
    if rc == 0 {
        Ok(buf)
    } else {
        Err(last_socket_error())
    }
}

/// `setsockopt(raw, level, optname, buf, len)`; `buf == None` passes `NULL`.
fn raw_setsockopt_buf(
    raw: i64,
    level: i32,
    optname: i32,
    buf: Option<&[u8]>,
    len: usize,
) -> std::io::Result<()> {
    let ptr = buf.map_or(std::ptr::null(), <[u8]>::as_ptr);
    #[cfg(unix)]
    // SAFETY: `ptr` is NULL or points at `len` readable bytes.
    let rc = unsafe {
        libc::setsockopt(
            raw as libc::c_int,
            level,
            optname,
            ptr.cast::<libc::c_void>(),
            len as libc::socklen_t,
        )
    };
    #[cfg(windows)]
    // SAFETY: as above.
    let rc = unsafe { win_ffi::ws_setsockopt(raw as usize, level, optname, ptr, len as i32) };
    if rc == 0 {
        Ok(())
    } else {
        Err(last_socket_error())
    }
}

/// `listen(raw, backlog)`.
fn raw_listen(raw: i64, backlog: i32) -> std::io::Result<()> {
    #[cfg(unix)]
    // SAFETY: plain syscall on a descriptor.
    let rc = unsafe { libc::listen(raw as libc::c_int, backlog) };
    #[cfg(windows)]
    // SAFETY: plain Winsock call on a socket.
    let rc = unsafe { win_ffi::ws_listen(raw as usize, backlog) };
    if rc == 0 {
        Ok(())
    } else {
        Err(last_socket_error())
    }
}

/// `close(raw)` / `closesocket(raw)`.
fn raw_close(raw: i64) -> std::io::Result<()> {
    #[cfg(unix)]
    // SAFETY: the caller owns `raw`.
    let rc = unsafe { libc::close(raw as libc::c_int) };
    #[cfg(windows)]
    // SAFETY: as above.
    let rc = unsafe { win_ffi::ws_closesocket(raw as usize) };
    if rc == 0 {
        Ok(())
    } else {
        Err(last_socket_error())
    }
}

#[cfg(windows)]
fn raw_wsaioctl_u32(raw: i64, cmd: u32, val: u32) -> std::io::Result<u32> {
    let mut bytes_returned: u32 = 0;
    // SAFETY: `val` is a 4-byte POD input buffer and `bytes_returned` is writable.
    let rc = unsafe {
        win_ffi::ws_ioctl(
            raw as usize,
            cmd,
            (&val as *const u32).cast::<u8>(),
            std::mem::size_of::<u32>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if rc == 0 {
        Ok(bytes_returned)
    } else {
        Err(last_socket_error())
    }
}

#[cfg(windows)]
fn raw_wsaioctl_keepalive(
    raw: i64,
    onoff: u32,
    keepalivetime: u32,
    keepaliveinterval: u32,
) -> std::io::Result<u32> {
    let ka = win_ffi::TcpKeepalive {
        onoff,
        keepalivetime,
        keepaliveinterval,
    };
    let mut bytes_returned: u32 = 0;
    // SAFETY: `ka` is a `#[repr(C)]` `tcp_keepalive` input buffer.
    let rc = unsafe {
        win_ffi::ws_ioctl(
            raw as usize,
            plat::SIO_KEEPALIVE_VALS,
            (&ka as *const win_ffi::TcpKeepalive).cast::<u8>(),
            std::mem::size_of::<win_ffi::TcpKeepalive>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if rc == 0 {
        Ok(bytes_returned)
    } else {
        Err(last_socket_error())
    }
}

#[cfg(unix)]
fn tcp_listener_raw(l: &TcpListener) -> i64 {
    use std::os::unix::io::AsRawFd;
    l.as_raw_fd() as i64
}

#[cfg(windows)]
fn tcp_listener_raw(l: &TcpListener) -> i64 {
    use std::os::windows::io::AsRawSocket;
    l.as_raw_socket() as i64
}

#[cfg(unix)]
fn tcp_stream_raw(s: &TcpStream) -> i64 {
    use std::os::unix::io::AsRawFd;
    s.as_raw_fd() as i64
}

#[cfg(windows)]
fn tcp_stream_raw(s: &TcpStream) -> i64 {
    use std::os::windows::io::AsRawSocket;
    s.as_raw_socket() as i64
}

#[cfg(unix)]
fn udp_socket_raw(u: &UdpSocket) -> i64 {
    use std::os::unix::io::AsRawFd;
    u.as_raw_fd() as i64
}

#[cfg(windows)]
fn udp_socket_raw(u: &UdpSocket) -> i64 {
    use std::os::windows::io::AsRawSocket;
    u.as_raw_socket() as i64
}

// ── Error helpers ────────────────────────────────────────────────────────────

fn os_error(errno: i64, strerror: &str) -> PyError {
    PyError::new(PyErrorKind::OsError {
        class_name: "OSError",
        errno,
        strerror: strerror.to_string(),
        filename: None,
        filename2: None,
        winerror: None,
    })
}

/// The error of an operation on a closed socket (`fd == -1`): `EBADF` on
/// Unix, `WSAENOTSOCK` on Windows.
fn closed_socket_error() -> PyError {
    #[cfg(windows)]
    let code = plat::ENOTSOCK;
    #[cfg(not(windows))]
    let code = plat::EBADF;
    PyError::from_io_error(&std::io::Error::from_raw_os_error(code as i32), None)
}

fn io_error_to_socket_py(err: &std::io::Error, timeout: Option<Duration>) -> PyError {
    match err.kind() {
        ErrorKind::TimedOut => PyError::named("TimeoutError", "timed out".to_string()),
        ErrorKind::WouldBlock => {
            if matches!(timeout, Some(d) if !d.is_zero()) {
                PyError::named("TimeoutError", "timed out".to_string())
            } else {
                PyError::from_io_error(err, None)
            }
        }
        ErrorKind::ConnectionRefused => {
            if err.raw_os_error().is_some() {
                PyError::from_io_error(err, None)
            } else {
                PyError::new(PyErrorKind::OsError {
                    class_name: "ConnectionRefusedError",
                    errno: plat::ECONNREFUSED,
                    strerror: "Connection refused".to_string(),
                    filename: None,
                    filename2: None,
                    winerror: None,
                })
            }
        }
        ErrorKind::ConnectionReset => {
            if err.raw_os_error().is_some() {
                PyError::from_io_error(err, None)
            } else {
                PyError::new(PyErrorKind::OsError {
                    class_name: "ConnectionResetError",
                    errno: 104,
                    strerror: "Connection reset by peer".to_string(),
                    filename: None,
                    filename2: None,
                    winerror: None,
                })
            }
        }
        ErrorKind::ConnectionAborted => {
            if err.raw_os_error().is_some() {
                PyError::from_io_error(err, None)
            } else {
                PyError::new(PyErrorKind::OsError {
                    class_name: "ConnectionAbortedError",
                    errno: 103,
                    strerror: "Software caused connection abort".to_string(),
                    filename: None,
                    filename2: None,
                    winerror: None,
                })
            }
        }
        ErrorKind::BrokenPipe => {
            if err.raw_os_error().is_some() {
                PyError::from_io_error(err, None)
            } else {
                PyError::new(PyErrorKind::OsError {
                    class_name: "BrokenPipeError",
                    errno: 32,
                    strerror: "Broken pipe".to_string(),
                    filename: None,
                    filename2: None,
                    winerror: None,
                })
            }
        }
        _ => PyError::from_io_error(err, None),
    }
}

fn io_error_to_errno(err: &std::io::Error) -> i64 {
    if let Some(code) = err.raw_os_error() {
        return i64::from(code);
    }
    match err.kind() {
        ErrorKind::ConnectionRefused => plat::ECONNREFUSED,
        ErrorKind::TimedOut => plat::ETIMEDOUT,
        ErrorKind::WouldBlock => plat::EAGAIN,
        _ => plat::EINVAL,
    }
}

// ── Native socket handle state ───────────────────────────────────────────────

static NEXT_SYNTHETIC_FD: AtomicI64 = AtomicI64::new(100_000);

#[derive(Default)]
struct SocketOptions {
    reuse_addr: i32,
    tcp_nodelay: i32,
    keepalive: i32,
    broadcast: i32,
    v6only: i32,
    rcvbuf: Option<i32>,
    sndbuf: Option<i32>,
    #[cfg(windows)]
    keepalive_vals: Option<(u32, u32, u32)>,
    #[cfg(windows)]
    loopback_fast_path: Option<i32>,
}

/// Live OS socket of a `_socket_handle`.
///
/// The OS objects sit behind `Arc` so a blocking call can take a shared
/// reference out of the `Rc`-owned handle state (an atomic increment, no
/// `dup()` / `WSADuplicateSocketW`) and run the syscall with the GIL released,
/// the way CPython wraps every `sock_call` in `Py_BEGIN_ALLOW_THREADS`.  If
/// another Python thread closes the socket meanwhile, the in-flight call's
/// clone keeps the OS socket open until it returns, so a released syscall
/// never touches a recycled descriptor.
enum SocketBackend {
    UnboundTcp,
    BoundTcp {
        listener: Arc<TcpListener>,
        listening: bool,
    },
    ConnectedTcp {
        stream: Arc<TcpStream>,
    },
    UnboundUdp,
    BoundUdp {
        sock: Arc<UdpSocket>,
        connected_peer: Option<SocketAddr>,
    },
    #[cfg(unix)]
    UnboundUnix,
    #[cfg(unix)]
    BoundUnix {
        listener: Arc<UnixListener>,
        listening: bool,
    },
    #[cfg(unix)]
    ConnectedUnix {
        stream: Arc<UnixStream>,
    },
    Closed,
}

enum PeerAddr {
    Ip(SocketAddr),
    #[cfg(unix)]
    Unix(String),
}

fn peer_addr_to_py(peer: PeerAddr) -> Value {
    match peer {
        PeerAddr::Ip(addr) => sockaddr_to_py(addr),
        #[cfg(unix)]
        PeerAddr::Unix(path) => Value::string(path),
    }
}

#[cfg(unix)]
fn unix_listener_raw(l: &UnixListener) -> i64 {
    use std::os::fd::AsRawFd;
    i64::from(l.as_raw_fd())
}

#[cfg(unix)]
fn unix_stream_raw(s: &UnixStream) -> i64 {
    use std::os::fd::AsRawFd;
    i64::from(s.as_raw_fd())
}

#[cfg(unix)]
fn unix_sockaddr_to_string(addr: &UnixSocketAddr) -> String {
    addr.as_pathname()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(unix)]
fn unix_sockaddr_to_py(addr: &UnixSocketAddr) -> Value {
    Value::string(unix_sockaddr_to_string(addr))
}

#[cfg(unix)]
fn unix_peek(stream: &UnixStream, buf: &mut [u8]) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd;
    // SAFETY: `buf` is writable for `buf.len()` bytes and `stream` holds an open fd.
    let rc = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            libc::MSG_PEEK,
        )
    };
    if rc < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(rc as usize)
    }
}

/// Data-carrying OS socket shared out of a `_socket_handle` for one blocking
/// call made with the GIL released (see [`SocketBackend`]).
///
/// Every method retries `EINTR` (PEP 475) and touches no Python object, so it
/// is safe to call inside [`Interpreter::release_gil_during`].
enum DataIo {
    Tcp(Arc<TcpStream>),
    Udp(Arc<UdpSocket>),
    #[cfg(unix)]
    Unix(Arc<UnixStream>),
}

fn retry_eintr<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    loop {
        match op() {
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            res => return res,
        }
    }
}

impl DataIo {
    fn recv(&self, buf: &mut [u8], peek: bool) -> std::io::Result<usize> {
        retry_eintr(|| match (self, peek) {
            (Self::Tcp(stream), true) => stream.peek(buf),
            (Self::Tcp(stream), false) => (&**stream).read(buf),
            (Self::Udp(udp), true) => udp.peek(buf),
            (Self::Udp(udp), false) => udp.recv(buf),
            #[cfg(unix)]
            (Self::Unix(stream), true) => unix_peek(stream, buf),
            #[cfg(unix)]
            (Self::Unix(stream), false) => (&**stream).read(buf),
        })
    }

    /// `recvfrom`: the peer is the datagram source for UDP and the connected
    /// peer (when still known) for TCP/UNIX streams.
    fn recv_from(&self, buf: &mut [u8], peek: bool) -> std::io::Result<(usize, Option<PeerAddr>)> {
        match self {
            Self::Udp(udp) => retry_eintr(|| {
                if peek {
                    udp.peek_from(buf)
                } else {
                    udp.recv_from(buf)
                }
            })
            .map(|(n, peer)| (n, Some(PeerAddr::Ip(peer)))),
            Self::Tcp(stream) => {
                let n = self.recv(buf, peek)?;
                Ok((n, stream.peer_addr().ok().map(PeerAddr::Ip)))
            }
            #[cfg(unix)]
            Self::Unix(stream) => {
                let n = self.recv(buf, peek)?;
                Ok((
                    n,
                    stream
                        .peer_addr()
                        .ok()
                        .map(|a| PeerAddr::Unix(unix_sockaddr_to_string(&a))),
                ))
            }
        }
    }

    fn send(&self, buf: &[u8]) -> std::io::Result<usize> {
        retry_eintr(|| match self {
            Self::Tcp(stream) => (&**stream).write(buf),
            Self::Udp(udp) => udp.send(buf),
            #[cfg(unix)]
            Self::Unix(stream) => (&**stream).write(buf),
        })
    }

    fn send_to(&self, buf: &[u8], target: SocketAddr) -> std::io::Result<usize> {
        retry_eintr(|| match self {
            Self::Tcp(stream) => (&**stream).write(buf),
            Self::Udp(udp) => udp.send_to(buf, target),
            #[cfg(unix)]
            Self::Unix(stream) => (&**stream).write(buf),
        })
    }

    /// `sendall`: a stream that accepts zero bytes is a broken pipe; a
    /// datagram is sent whole or not at all.
    fn send_all(&self, buf: &[u8]) -> std::io::Result<()> {
        let is_stream = !matches!(self, Self::Udp(_));
        let mut written = 0;
        while written < buf.len() {
            match self.send(&buf[written..])? {
                0 if is_stream => {
                    return Err(std::io::Error::from(ErrorKind::BrokenPipe));
                }
                0 => break,
                n => written += n,
            }
        }
        Ok(())
    }
}

struct SocketHandleState {
    family: i64,
    sock_type: i64,
    proto: i64,
    synthetic_fd: i64,
    /// `None` = blocking; `Some(Duration::ZERO)` = non-blocking; `Some(d)` = timed.
    timeout: Option<Duration>,
    opts: SocketOptions,
    backend: SocketBackend,
}

impl SocketHandleState {
    fn raw_handle(&self) -> Option<i64> {
        match &self.backend {
            SocketBackend::BoundTcp { listener, .. } => Some(tcp_listener_raw(listener)),
            SocketBackend::ConnectedTcp { stream } => Some(tcp_stream_raw(stream)),
            SocketBackend::BoundUdp { sock, .. } => Some(udp_socket_raw(sock)),
            #[cfg(unix)]
            SocketBackend::BoundUnix { listener, .. } => Some(unix_listener_raw(listener)),
            #[cfg(unix)]
            SocketBackend::ConnectedUnix { stream } => Some(unix_stream_raw(stream)),
            #[cfg(unix)]
            SocketBackend::UnboundUnix => None,
            SocketBackend::UnboundTcp | SocketBackend::UnboundUdp | SocketBackend::Closed => None,
        }
    }

    fn fileno(&self) -> i64 {
        match &self.backend {
            SocketBackend::Closed => -1,
            _ => self.raw_handle().unwrap_or(self.synthetic_fd),
        }
    }

    fn apply_timeout_to_backend(&self) -> Result<()> {
        let nonblocking = matches!(self.timeout, Some(d) if d.is_zero());
        let io_timeout = match self.timeout {
            None => None,
            Some(d) if d.is_zero() => None,
            Some(d) => Some(d),
        };
        match &self.backend {
            SocketBackend::BoundTcp { listener, .. } => {
                listener
                    .set_nonblocking(nonblocking)
                    .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
            }
            SocketBackend::ConnectedTcp { stream } => {
                stream
                    .set_nonblocking(nonblocking)
                    .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
                if !nonblocking {
                    stream
                        .set_read_timeout(io_timeout)
                        .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
                    stream
                        .set_write_timeout(io_timeout)
                        .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
                }
            }
            SocketBackend::BoundUdp { sock, .. } => {
                sock.set_nonblocking(nonblocking)
                    .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
                if !nonblocking {
                    sock.set_read_timeout(io_timeout)
                        .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
                    sock.set_write_timeout(io_timeout)
                        .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
                }
            }
            #[cfg(unix)]
            SocketBackend::BoundUnix { listener, .. } => {
                listener
                    .set_nonblocking(nonblocking)
                    .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
            }
            #[cfg(unix)]
            SocketBackend::ConnectedUnix { stream } => {
                stream
                    .set_nonblocking(nonblocking)
                    .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
                if !nonblocking {
                    stream
                        .set_read_timeout(io_timeout)
                        .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
                    stream
                        .set_write_timeout(io_timeout)
                        .map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
                }
            }
            #[cfg(unix)]
            SocketBackend::UnboundUnix => {}
            SocketBackend::UnboundTcp | SocketBackend::UnboundUdp | SocketBackend::Closed => {}
        }
        Ok(())
    }

    fn apply_saved_options_to_backend(&self) {
        if let Some(raw) = self.raw_handle() {
            if self.opts.reuse_addr != 0 {
                let _ = raw_setsockopt_int(
                    raw,
                    plat::SOL_SOCKET as i32,
                    plat::SO_REUSEADDR as i32,
                    self.opts.reuse_addr,
                );
            }
            if self.opts.keepalive != 0 {
                let _ = raw_setsockopt_int(
                    raw,
                    plat::SOL_SOCKET as i32,
                    plat::SO_KEEPALIVE as i32,
                    self.opts.keepalive,
                );
            }
            if self.opts.broadcast != 0 {
                let _ = raw_setsockopt_int(
                    raw,
                    plat::SOL_SOCKET as i32,
                    plat::SO_BROADCAST as i32,
                    self.opts.broadcast,
                );
            }
            if let Some(sz) = self.opts.rcvbuf {
                let _ =
                    raw_setsockopt_int(raw, plat::SOL_SOCKET as i32, plat::SO_RCVBUF as i32, sz);
            }
            if let Some(sz) = self.opts.sndbuf {
                let _ =
                    raw_setsockopt_int(raw, plat::SOL_SOCKET as i32, plat::SO_SNDBUF as i32, sz);
            }
            #[cfg(windows)]
            {
                if let Some((onoff, time, interval)) = self.opts.keepalive_vals {
                    let _ = raw_wsaioctl_keepalive(raw, onoff, time, interval);
                }
                if let Some(val) = self.opts.loopback_fast_path {
                    let _ = raw_wsaioctl_u32(raw, plat::SIO_LOOPBACK_FAST_PATH, val as u32);
                }
            }
        }
        if let SocketBackend::ConnectedTcp { stream } = &self.backend
            && self.opts.tcp_nodelay != 0
        {
            let _ = stream.set_nodelay(true);
        }
    }

    fn ensure_bound_udp(&mut self) -> Result<()> {
        if matches!(self.backend, SocketBackend::UnboundUdp) {
            let bind_addr: SocketAddr = if self.family == plat::AF_INET6 {
                SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0))
            } else {
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
            };
            let sock =
                UdpSocket::bind(bind_addr).map_err(|e| io_error_to_socket_py(&e, self.timeout))?;
            self.backend = SocketBackend::BoundUdp {
                sock: Arc::new(sock),
                connected_peer: None,
            };
            self.apply_saved_options_to_backend();
            self.apply_timeout_to_backend()?;
        }
        Ok(())
    }

    /// Socket that `recv` / `recv_into` / `recvfrom` read from: a connected
    /// stream or any bound datagram socket.
    fn recv_io(&self) -> Result<DataIo> {
        match &self.backend {
            SocketBackend::Closed => Err(closed_socket_error()),
            SocketBackend::ConnectedTcp { stream } => Ok(DataIo::Tcp(Arc::clone(stream))),
            SocketBackend::BoundUdp { sock, .. } => Ok(DataIo::Udp(Arc::clone(sock))),
            #[cfg(unix)]
            SocketBackend::ConnectedUnix { stream } => Ok(DataIo::Unix(Arc::clone(stream))),
            _ => Err(os_error(
                plat::ENOTCONN,
                "Transport endpoint is not connected",
            )),
        }
    }

    /// Socket that `send` / `sendall` write to: a connected stream or a
    /// connected datagram socket.
    fn send_io(&self) -> Result<DataIo> {
        match &self.backend {
            SocketBackend::Closed => Err(closed_socket_error()),
            SocketBackend::ConnectedTcp { stream } => Ok(DataIo::Tcp(Arc::clone(stream))),
            #[cfg(unix)]
            SocketBackend::ConnectedUnix { stream } => Ok(DataIo::Unix(Arc::clone(stream))),
            SocketBackend::BoundUdp {
                sock,
                connected_peer: Some(_),
            } => Ok(DataIo::Udp(Arc::clone(sock))),
            SocketBackend::BoundUdp {
                connected_peer: None,
                ..
            }
            | SocketBackend::UnboundUdp => {
                Err(os_error(plat::EDESTADDRREQ, "Destination address required"))
            }
            #[cfg(unix)]
            SocketBackend::UnboundUnix | SocketBackend::BoundUnix { .. } => Err(os_error(
                plat::ENOTCONN,
                "Transport endpoint is not connected",
            )),
            SocketBackend::UnboundTcp | SocketBackend::BoundTcp { .. } => Err(os_error(
                plat::ENOTCONN,
                "Transport endpoint is not connected",
            )),
        }
    }
}

struct SocketHandleOps;
const SOCKET_HANDLE_OPS: &SocketHandleOps = &SocketHandleOps;

impl BuiltinTypeOps for SocketHandleOps {
    fn type_name(&self) -> &'static str {
        "_socket_handle"
    }

    fn is_internal_storage(&self) -> bool {
        true
    }
}

fn wrap_socket_handle(state: SocketHandleState) -> Value {
    let boxed: Box<dyn Any> = Box::new(state);
    Value::builtin_object(SOCKET_HANDLE_OPS, boxed)
}

fn with_socket<R>(val: &Value, f: impl FnOnce(&SocketHandleState) -> Result<R>) -> Result<R> {
    let ValueKind::BuiltinObject { ops, state } = val.kind() else {
        return Err(PyError::named(
            "TypeError",
            "expected internal socket handle".to_string(),
        ));
    };
    if !builtin_ops_is::<SocketHandleOps>(ops) {
        return Err(PyError::named(
            "TypeError",
            "expected internal socket handle".to_string(),
        ));
    }
    let borrowed = state.borrow();
    let sock = borrowed
        .downcast_ref::<SocketHandleState>()
        .ok_or_else(|| PyError::runtime("corrupt internal socket handle".to_string()))?;
    f(sock)
}

fn with_socket_mut<R>(
    val: &Value,
    f: impl FnOnce(&mut SocketHandleState) -> Result<R>,
) -> Result<R> {
    let ValueKind::BuiltinObject { ops, state } = val.kind() else {
        return Err(PyError::named(
            "TypeError",
            "expected internal socket handle".to_string(),
        ));
    };
    if !builtin_ops_is::<SocketHandleOps>(ops) {
        return Err(PyError::named(
            "TypeError",
            "expected internal socket handle".to_string(),
        ));
    }
    let mut borrowed = state.borrow_mut();
    let sock = borrowed
        .downcast_mut::<SocketHandleState>()
        .ok_or_else(|| PyError::runtime("corrupt internal socket handle".to_string()))?;
    f(sock)
}

// ── Cross-module helpers for native `ssl.SSLSocket` ──────────────────────────

/// Move the live `SocketBackend` (and socket metadata/options/timeout) out of
/// `handle_val` into a fresh `_socket_handle`, leaving `handle_val` closed
/// (matching CPython's `sock.detach()` inside `SSLContext.wrap_socket`).
pub(crate) fn detach_socket_handle(handle_val: &Value) -> Result<Value> {
    with_socket_mut(handle_val, |sock| {
        let backend = std::mem::replace(&mut sock.backend, SocketBackend::Closed);
        let opts = std::mem::take(&mut sock.opts);
        let new_state = SocketHandleState {
            family: sock.family,
            sock_type: sock.sock_type,
            proto: sock.proto,
            synthetic_fd: sock.synthetic_fd,
            timeout: sock.timeout,
            opts,
            backend,
        };
        Ok(wrap_socket_handle(new_state))
    })
}

pub(crate) fn is_tcp_connected(handle_val: &Value) -> Result<bool> {
    with_socket(handle_val, |sock| {
        #[cfg(unix)]
        if matches!(sock.backend, SocketBackend::ConnectedUnix { .. }) {
            return Ok(true);
        }
        Ok(matches!(sock.backend, SocketBackend::ConnectedTcp { .. }))
    })
}

pub(crate) fn is_closed_handle(handle_val: &Value) -> bool {
    with_socket(handle_val, |sock| {
        Ok(matches!(sock.backend, SocketBackend::Closed))
    })
    .unwrap_or(true)
}

pub(crate) fn handle_timeout(handle_val: &Value) -> Option<Duration> {
    with_socket(handle_val, |sock| Ok(sock.timeout))
        .ok()
        .flatten()
}

pub(crate) fn handle_is_nonblocking(handle_val: &Value) -> bool {
    matches!(handle_timeout(handle_val), Some(d) if d.is_zero())
}

pub(crate) fn handle_read_raw(
    handle_val: &Value,
    buf: &mut [u8],
) -> std::result::Result<usize, std::io::Error> {
    let mut out_err: Option<std::io::Error> = None;
    let res = with_socket_mut(handle_val, |sock| match &mut sock.backend {
        SocketBackend::ConnectedTcp { stream } => loop {
            match (&**stream).read(buf) {
                Ok(n) => return Ok(Some(n)),
                Err(ref e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    out_err = Some(e);
                    return Ok(None);
                }
            }
        },
        #[cfg(unix)]
        SocketBackend::ConnectedUnix { stream } => loop {
            match (&**stream).read(buf) {
                Ok(n) => return Ok(Some(n)),
                Err(ref e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    out_err = Some(e);
                    return Ok(None);
                }
            }
        },
        SocketBackend::Closed => {
            out_err = Some(std::io::Error::from_raw_os_error(plat::EBADF as i32));
            Ok(None)
        }
        _ => {
            out_err = Some(std::io::Error::from_raw_os_error(plat::ENOTCONN as i32));
            Ok(None)
        }
    });
    match (res, out_err) {
        (Ok(Some(n)), _) => Ok(n),
        (_, Some(e)) => Err(e),
        _ => Err(std::io::Error::from_raw_os_error(plat::SOCK_EINVAL as i32)),
    }
}

pub(crate) fn handle_write_raw(
    handle_val: &Value,
    buf: &[u8],
) -> std::result::Result<usize, std::io::Error> {
    let mut out_err: Option<std::io::Error> = None;
    let res = with_socket_mut(handle_val, |sock| match &mut sock.backend {
        SocketBackend::ConnectedTcp { stream } => loop {
            match (&**stream).write(buf) {
                Ok(n) => return Ok(Some(n)),
                Err(ref e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    out_err = Some(e);
                    return Ok(None);
                }
            }
        },
        #[cfg(unix)]
        SocketBackend::ConnectedUnix { stream } => loop {
            match (&**stream).write(buf) {
                Ok(n) => return Ok(Some(n)),
                Err(ref e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    out_err = Some(e);
                    return Ok(None);
                }
            }
        },
        SocketBackend::Closed => {
            out_err = Some(std::io::Error::from_raw_os_error(plat::EBADF as i32));
            Ok(None)
        }
        _ => {
            out_err = Some(std::io::Error::from_raw_os_error(plat::ENOTCONN as i32));
            Ok(None)
        }
    });
    match (res, out_err) {
        (Ok(Some(n)), _) => Ok(n),
        (_, Some(e)) => Err(e),
        _ => Err(std::io::Error::from_raw_os_error(plat::SOCK_EINVAL as i32)),
    }
}

pub(crate) fn handle_connect_raw(
    interp: &mut Interpreter,
    handle_val: &Value,
    addr: &Value,
) -> Result<()> {
    let timeout = with_socket(handle_val, |sock| Ok(sock.timeout))?;
    connect_handle(interp, handle_val, addr, "connect")?
        .map_err(|e| io_error_to_socket_py(&e, timeout))
}

pub(crate) fn handle_connect_ex_raw(
    interp: &mut Interpreter,
    handle_val: &Value,
    addr: &Value,
) -> Result<i64> {
    let errno = match connect_handle(interp, handle_val, addr, "connect_ex")? {
        Ok(()) => 0,
        Err(e) => io_error_to_errno(&e),
    };
    Ok(errno)
}

pub(crate) fn handle_accept_raw(
    interp: &mut Interpreter,
    handle_val: &Value,
    default_timeout_val: &Value,
) -> Result<(Value, Value)> {
    accept_handle(interp, handle_val, default_timeout_val)
}

pub(crate) fn handle_shutdown_raw(handle_val: &Value, how: i64) -> Result<()> {
    let mode = match how {
        x if x == plat::SHUT_RD => Shutdown::Read,
        x if x == plat::SHUT_WR => Shutdown::Write,
        x if x == plat::SHUT_RDWR => Shutdown::Both,
        _ => return Err(os_error(plat::EINVAL, "Invalid argument")),
    };
    with_socket(handle_val, |sock| match &sock.backend {
        SocketBackend::Closed => Err(closed_socket_error()),
        SocketBackend::ConnectedTcp { stream } => stream
            .shutdown(mode)
            .map_err(|e| io_error_to_socket_py(&e, sock.timeout)),
        #[cfg(unix)]
        SocketBackend::ConnectedUnix { stream } => stream
            .shutdown(mode)
            .map_err(|e| io_error_to_socket_py(&e, sock.timeout)),
        _ => Err(os_error(
            plat::ENOTCONN,
            "Transport endpoint is not connected",
        )),
    })
}

pub(crate) fn handle_close_raw(handle_val: &Value) -> Result<()> {
    with_socket_mut(handle_val, |sock| {
        sock.backend = SocketBackend::Closed;
        Ok(())
    })
}

pub(crate) fn io_error_to_socket_py_pub(
    err: &std::io::Error,
    timeout: Option<Duration>,
) -> PyError {
    io_error_to_socket_py(err, timeout)
}

pub(crate) fn extract_writable_buffer_pub(val: &Value) -> Result<WritableBufferRange> {
    extract_writable_buffer(val)
}

// ── Address / argument conversion helpers ────────────────────────────────────

fn extract_bytes_like(val: &Value) -> Option<Vec<u8>> {
    if let ValueKind::Bytes(rc) = val.kind() {
        return Some(rc.as_ref().clone());
    }
    if let Some(snap) = pyrust_builtins::bytearray::as_bytearray_snapshot(val) {
        return Some(snap);
    }
    if pyrust_builtins::memoryview::is_memoryview(val) {
        return pyrust_builtins::memoryview::to_bytes_checked(val).ok();
    }
    if let Some(snap) = super::array::buffer_snapshot(val) {
        return Some(snap);
    }
    None
}

type WritableBufferRange = (Rc<RefCell<Vec<u8>>>, usize, usize);

fn extract_writable_buffer(val: &Value) -> Result<WritableBufferRange> {
    if let Some(rc) = pyrust_builtins::bytearray::as_bytearray_rc(val) {
        let len = rc.borrow().len();
        return Ok((rc, 0, len));
    }
    if pyrust_builtins::memoryview::is_memoryview(val) {
        return pyrust_builtins::memoryview::writable_contiguous_range(val);
    }
    if let Some(rc) = super::array::writable_buffer(val) {
        let len = rc.borrow().len();
        return Ok((rc, 0, len));
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "recv_into() argument 1 must be read-write bytes-like object, not {}",
            value_type_name_str(val)
        ),
    ))
}

fn sockaddr_to_py(addr: SocketAddr) -> Value {
    match addr {
        SocketAddr::V4(v4) => Value::tuple(vec![
            Value::string(v4.ip().to_string()),
            Value::int(i64::from(v4.port())),
        ]),
        SocketAddr::V6(v6) => Value::tuple(vec![
            Value::string(v6.ip().to_string()),
            Value::int(i64::from(v6.port())),
            Value::int(i64::from(v6.flowinfo())),
            Value::int(i64::from(v6.scope_id())),
        ]),
    }
}

/// An `idna_converter` host (`str` → IDNA, `bytes`, `bytearray`).
fn idna_host(interp: &mut Interpreter, host: &Value) -> Result<std::ffi::CString> {
    let bytes = if let Some(text) = crate::builtin_modules::bz2::support::str_text(host) {
        if text.is_ascii() {
            text.into_bytes()
        } else {
            let encoded = crate::builtin_modules::bz2::support::method(
                interp,
                host,
                "encode",
                &[Value::string("idna")],
            )?;
            match encoded.kind() {
                ValueKind::Bytes(b) => b.as_slice().to_vec(),
                _ => return Err(PyError::named("TypeError", "idna codec returned non-bytes")),
            }
        }
    } else if let ValueKind::Bytes(b) = host.kind() {
        b.as_slice().to_vec()
    } else if let Some(b) = pyrust_builtins::bytearray::as_bytearray_snapshot(host) {
        b
    } else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "str, bytes or bytearray expected, not {}",
                value_type_name_str(host)
            ),
        ));
    };
    std::ffi::CString::new(bytes)
        .map_err(|_| PyError::named("TypeError", "host name must not contain null character"))
}

/// `getsockaddrarg()` for `AF_INET` / `AF_INET6`: the socket address an
/// address tuple designates (host names resolve through `setipaddr`).
fn resolve_socket_addr(
    interp: &mut Interpreter,
    family: i64,
    addr_val: &Value,
    caller: &str,
) -> Result<SocketAddr> {
    let (family_name, shape) = if family == plat::AF_INET {
        ("AF_INET", "a pair (host, port)")
    } else if family == plat::AF_INET6 {
        ("AF_INET6", "a tuple (host, port[, flowinfo[, scopeid]])")
    } else {
        return Err(os_error_msg(&format!("{caller}(): bad family")));
    };
    let ValueKind::Tuple(items) = addr_val.kind() else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{caller}(): {family_name} address must be tuple, not {}",
                value_type_name_str(addr_val)
            ),
        ));
    };
    let shape_error = || {
        PyError::named(
            "TypeError",
            format!("{family_name} address must be {shape}"),
        )
    };
    let max_len = if family == plat::AF_INET { 2 } else { 4 };
    if items.len() < 2 || items.len() > max_len {
        return Err(shape_error());
    }
    let host = idna_host(interp, &items[0])?;
    let port_overflow = || {
        PyError::named(
            "OverflowError",
            format!("{caller}(): port must be 0-65535."),
        )
    };
    let port = match methods::c_int(interp, &items[1]) {
        Ok(port) => port,
        Err(err)
            if crate::builtin_modules::bz2::support::is_exception(
                interp,
                &err,
                "OverflowError",
            ) =>
        {
            return Err(port_overflow());
        }
        Err(_) => return Err(shape_error()),
    };
    let mut extra = [0u32; 2];
    for (i, item) in items.iter().skip(2).enumerate() {
        let n = crate::builtin_modules::bz2::support::ssize_of(interp, item)
            .map_err(|_| shape_error())?;
        extra[i] = u32::try_from(n).map_err(|_| port_overflow())?;
    }
    let family_c = if family == plat::AF_INET {
        plat::AF_INET as i32
    } else {
        plat::AF_INET6 as i32
    };
    let ip = resolver::setipaddr(interp, &host, family_c)?;
    if !(0..=0xffff).contains(&port) {
        return Err(port_overflow());
    }
    if extra[0] > 0xfffff {
        return Err(PyError::named(
            "OverflowError",
            format!("{caller}(): flowinfo must be 0-1048575."),
        ));
    }
    Ok(match ip {
        std::net::IpAddr::V4(v4) => SocketAddr::V4(SocketAddrV4::new(v4, port as u16)),
        std::net::IpAddr::V6(v6) => {
            SocketAddr::V6(SocketAddrV6::new(v6, port as u16, extra[0], extra[1]))
        }
    })
}

/// `_PyTime_AsSecondsDouble`: the `float` seconds of a socket timeout.
fn timeout_to_py(timeout: Option<Duration>) -> Value {
    match timeout {
        None => Value::none(),
        Some(d) => {
            let ns = d.as_nanos();
            Value::float(if ns % 1_000_000_000 == 0 {
                (ns / 1_000_000_000) as f64
            } else {
                ns as f64 / 1e9
            })
        }
    }
}

/// Parse BSD `inet_aton` dotted-notation IPv4 (1, 2, 3, or 4 parts; decimal,
/// octal `0...`, or hex `0x...`).
fn parse_inet_aton(s: &str) -> Option<[u8; 4]> {
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut vals = [0u64; 4];
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            return None;
        }
        let val = if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u64::from_str_radix(hex, 16).ok()?
        } else if part.starts_with('0') && part.len() > 1 {
            if !part.bytes().all(|b| matches!(b, b'0'..=b'7')) {
                return None;
            }
            u64::from_str_radix(part, 8).ok()?
        } else {
            if !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()?
        };
        vals[i] = val;
    }
    let ip: u32 = match parts.len() {
        1 => {
            if vals[0] > 0xFFFF_FFFF {
                return None;
            }
            vals[0] as u32
        }
        2 => {
            if vals[0] > 0xFF || vals[1] > 0xFF_FFFF {
                return None;
            }
            ((vals[0] << 24) | vals[1]) as u32
        }
        3 => {
            if vals[0] > 0xFF || vals[1] > 0xFF || vals[2] > 0xFFFF {
                return None;
            }
            ((vals[0] << 24) | (vals[1] << 16) | vals[2]) as u32
        }
        4 => {
            if vals[0] > 0xFF || vals[1] > 0xFF || vals[2] > 0xFF || vals[3] > 0xFF {
                return None;
            }
            ((vals[0] << 24) | (vals[1] << 16) | (vals[2] << 8) | vals[3]) as u32
        }
        _ => return None,
    };
    Some(ip.to_be_bytes())
}

/// `gethostname()`.
fn native_gethostname_impl() -> Result<Value> {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: `buf` holds `buf.len()` writable bytes.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast::<libc::c_char>(), buf.len()) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            return Err(PyError::from_io_error(&err, None));
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Ok(Value::string(String::from_utf8_lossy(&buf[..end]).as_ref()))
    }
    #[cfg(windows)]
    {
        resolver::ensure_winsock();
        let mut buf = [0u8; 256];
        // SAFETY: as above.
        let rc = unsafe { win_ffi::ws_gethostname(buf.as_mut_ptr(), buf.len() as i32) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            return Ok(Value::string(String::from_utf8_lossy(&buf[..end]).as_ref()));
        }
        if let Ok(name) = std::env::var("COMPUTERNAME") {
            return Ok(Value::string(name));
        }
        Ok(Value::string("localhost"))
    }
}

// ── Blocking operations shared with `ssl` ────────────────────────────────────

enum AcceptedStream {
    Tcp(TcpStream, SocketAddr),
    #[cfg(unix)]
    Unix(UnixStream, UnixSocketAddr),
}

#[cfg(unix)]
fn parse_unix_addr(
    interp: &mut Interpreter,
    val: &Value,
    caller: &str,
) -> Result<std::ffi::OsString> {
    use std::os::unix::ffi::OsStrExt;
    let path_val = match val.kind() {
        ValueKind::Str(_) | ValueKind::Bytes(_) => val.clone(),
        _ => {
            let os_mod = interp.load_module("os")?;
            let fspath = interp.get_attr(&os_mod, "fspath")?;
            let expanded = [ExpandedCallArg {
                name: None,
                value: val.clone(),
            }];
            interp
                .call_function_expanded(fspath, &expanded)
                .map_err(|_| {
                    PyError::named(
                        "TypeError",
                        format!(
                            "{caller}(): AF_UNIX path must be str, bytes, or path-like, not {}",
                            value_type_name_str(val)
                        ),
                    )
                })?
        }
    };
    match path_val.kind() {
        ValueKind::Str(s) => Ok(std::ffi::OsString::from(s)),
        ValueKind::Bytes(b) => Ok(std::ffi::OsStr::from_bytes(b.as_slice()).to_os_string()),
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "{caller}(): AF_UNIX path must be str, bytes, or path-like, not {}",
                value_type_name_str(&path_val)
            ),
        )),
    }
}

/// Wait for a connection on the listening socket `handle_val` (honouring its
/// timeout) and accept it with the GIL released.
fn accept_stream(
    interp: &mut Interpreter,
    handle_val: &Value,
) -> Result<(AcceptedStream, i64, i64, i64)> {
    enum ListenerKind {
        Tcp(Arc<TcpListener>),
        #[cfg(unix)]
        Unix(Arc<UnixListener>),
    }
    let (listener, family, sock_type, proto, timeout) = with_socket(handle_val, |sock| {
        let kind = match &sock.backend {
            SocketBackend::BoundTcp {
                listener,
                listening: true,
            } => ListenerKind::Tcp(Arc::clone(listener)),
            #[cfg(unix)]
            SocketBackend::BoundUnix {
                listener,
                listening: true,
            } => ListenerKind::Unix(Arc::clone(listener)),
            SocketBackend::Closed => return Err(closed_socket_error()),
            _ => return Err(os_error(plat::EINVAL, "Invalid argument")),
        };
        Ok((kind, sock.family, sock.sock_type, sock.proto, sock.timeout))
    })?;
    let accepted = interp.release_gil_during(|| {
        if let Some(dur) = timeout
            && !dur.is_zero()
        {
            let raw = match &listener {
                ListenerKind::Tcp(l) => tcp_listener_raw(l),
                #[cfg(unix)]
                ListenerKind::Unix(l) => unix_listener_raw(l),
            };
            let (ready_r, _) = select_raw_handles(&[raw], &[], Some(dur))?;
            if ready_r.is_empty() {
                return Err(PyError::named("TimeoutError", "timed out".to_string()));
            }
        }
        match listener {
            ListenerKind::Tcp(l) => retry_eintr(|| l.accept())
                .map(|(s, a)| AcceptedStream::Tcp(s, a))
                .map_err(|e| io_error_to_socket_py(&e, timeout)),
            #[cfg(unix)]
            ListenerKind::Unix(l) => retry_eintr(|| l.accept())
                .map(|(s, a)| AcceptedStream::Unix(s, a))
                .map_err(|e| io_error_to_socket_py(&e, timeout)),
        }
    })?;
    Ok((accepted, family, sock_type, proto))
}

/// `accept()` for `ssl.SSLSocket`: the accepted connection as a fresh
/// `_socket_handle` using `default_timeout_val`, plus the peer address.
fn accept_handle(
    interp: &mut Interpreter,
    handle_val: &Value,
    default_timeout_val: &Value,
) -> Result<(Value, Value)> {
    let default_timeout = if default_timeout_val.is_none() {
        None
    } else {
        methods::parse_timeout(interp, default_timeout_val)?
    };
    let (accepted, family, sock_type, proto) = accept_stream(interp, handle_val)?;
    let (backend, peer_py) = match accepted {
        AcceptedStream::Tcp(stream, peer_addr) => (
            SocketBackend::ConnectedTcp {
                stream: Arc::new(stream),
            },
            sockaddr_to_py(peer_addr),
        ),
        #[cfg(unix)]
        AcceptedStream::Unix(stream, peer_addr) => (
            SocketBackend::ConnectedUnix {
                stream: Arc::new(stream),
            },
            unix_sockaddr_to_py(&peer_addr),
        ),
    };
    let new_state = SocketHandleState {
        family,
        sock_type,
        proto,
        synthetic_fd: NEXT_SYNTHETIC_FD.fetch_add(1, Ordering::Relaxed),
        timeout: default_timeout,
        opts: SocketOptions::default(),
        backend,
    };
    new_state.apply_timeout_to_backend()?;
    Ok((wrap_socket_handle(new_state), peer_py))
}

/// `connect()` / `connect_ex()`.
///
/// Python-level failures (closed socket, malformed address, `gaierror`) are
/// the outer `Err`; the OS connect result is the inner one, so `connect_ex`
/// can report it as an errno.  The handshake, the only step that waits on
/// the network, runs with the GIL released.
fn connect_handle(
    interp: &mut Interpreter,
    handle_val: &Value,
    addr_val: &Value,
    caller: &str,
) -> Result<std::io::Result<()>> {
    let family = with_socket(handle_val, |sock| {
        if matches!(sock.backend, SocketBackend::Closed) {
            return Err(closed_socket_error());
        }
        Ok(sock.family)
    })?;
    #[cfg(unix)]
    if family == plat::AF_UNIX {
        let path = parse_unix_addr(interp, addr_val, caller)?;
        let can_connect = with_socket(handle_val, |sock| match &sock.backend {
            SocketBackend::Closed => Err(closed_socket_error()),
            SocketBackend::UnboundUnix => Ok(Ok(())),
            SocketBackend::ConnectedUnix { .. } => {
                Ok(Err(std::io::Error::from_raw_os_error(plat::EISCONN as i32)))
            }
            _ => Ok(Err(std::io::Error::from_raw_os_error(
                plat::SOCK_EINVAL as i32,
            ))),
        })?;
        if let Err(e) = can_connect {
            return Ok(Err(e));
        }
        let connected =
            interp.release_gil_during(|| UnixStream::connect(std::path::Path::new(&path)));
        let stream = match connected {
            Ok(stream) => stream,
            Err(e) => return Ok(Err(e)),
        };
        return with_socket_mut(handle_val, |sock| match sock.backend {
            SocketBackend::UnboundUnix => {
                sock.backend = SocketBackend::ConnectedUnix {
                    stream: Arc::new(stream),
                };
                sock.apply_saved_options_to_backend();
                let _ = sock.apply_timeout_to_backend();
                Ok(Ok(()))
            }
            SocketBackend::Closed => Err(closed_socket_error()),
            _ => Ok(Err(std::io::Error::from_raw_os_error(
                plat::SOCK_EINVAL as i32,
            ))),
        });
    }
    let addr = resolve_socket_addr(interp, family, addr_val, caller)?;
    // `Some((addr, timeout))` = TCP handshake still to run; `None` = done.
    let pending_tcp = with_socket_mut(handle_val, |sock| {
        if matches!(sock.backend, SocketBackend::Closed) {
            return Err(closed_socket_error());
        }
        Ok(match &mut sock.backend {
            // A `bind()` followed by `connect()` (e.g. `create_connection(...,
            // source_address=...)`) connects from a fresh socket.
            SocketBackend::UnboundTcp
            | SocketBackend::BoundTcp {
                listening: false, ..
            } => {
                sock.backend = SocketBackend::UnboundTcp;
                Ok(Some((addr, sock.timeout)))
            }
            SocketBackend::UnboundUdp => {
                let bind_addr: SocketAddr = if sock.family == plat::AF_INET6 {
                    SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0))
                } else {
                    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
                };
                UdpSocket::bind(bind_addr)
                    .and_then(|udp| udp.connect(addr).map(|()| udp))
                    .map(|udp| {
                        sock.backend = SocketBackend::BoundUdp {
                            sock: Arc::new(udp),
                            connected_peer: Some(addr),
                        };
                        sock.apply_saved_options_to_backend();
                        let _ = sock.apply_timeout_to_backend();
                        None
                    })
            }
            SocketBackend::BoundUdp {
                sock: udp,
                connected_peer,
            } => udp.connect(addr).map(|()| {
                *connected_peer = Some(addr);
                None
            }),
            SocketBackend::ConnectedTcp { .. } => {
                Err(std::io::Error::from_raw_os_error(plat::EISCONN as i32))
            }
            _ => Err(std::io::Error::from_raw_os_error(plat::SOCK_EINVAL as i32)),
        })
    })?;
    let (addr, timeout) = match pending_tcp {
        Ok(Some(pending)) => pending,
        Ok(None) => return Ok(Ok(())),
        Err(e) => return Ok(Err(e)),
    };
    let connected = interp.release_gil_during(|| match timeout {
        None => TcpStream::connect(addr),
        Some(d) if d.is_zero() => TcpStream::connect_timeout(&addr, Duration::from_millis(50)),
        Some(d) => TcpStream::connect_timeout(&addr, d),
    });
    let stream = match connected {
        Ok(stream) => stream,
        Err(e) => return Ok(Err(e)),
    };
    with_socket_mut(handle_val, |sock| match sock.backend {
        SocketBackend::UnboundTcp => {
            sock.backend = SocketBackend::ConnectedTcp {
                stream: Arc::new(stream),
            };
            sock.apply_saved_options_to_backend();
            let _ = sock.apply_timeout_to_backend();
            Ok(Ok(()))
        }
        // Another thread closed (or connected) the socket during the handshake.
        SocketBackend::Closed => Err(closed_socket_error()),
        _ => Ok(Err(std::io::Error::from_raw_os_error(
            plat::SOCK_EINVAL as i32,
        ))),
    })
}

/// Run `op` on the socket's [`DataIo`] (chosen by `pick`) with the GIL
/// released, mapping OS errors the way the socket's timeout mode expects.
fn blocking_io<T>(
    interp: &mut Interpreter,
    handle_val: &Value,
    pick: impl FnOnce(&SocketHandleState) -> Result<DataIo>,
    op: impl FnOnce(&DataIo) -> std::io::Result<T>,
) -> Result<T> {
    let (io, timeout) = with_socket(handle_val, |sock| Ok((pick(sock)?, sock.timeout)))?;
    interp
        .release_gil_during(|| op(&io))
        .map_err(|e| io_error_to_socket_py(&e, timeout))
}

// ── Module state ─────────────────────────────────────────────────────────────

/// The exception classes the native code raises.
struct ModuleState {
    gaierror: Rc<RefCell<crate::value::PyClass>>,
    herror: Rc<RefCell<crate::value::PyClass>>,
}

pyrust_core::gil_local! {
    static STATE: RefCell<Option<ModuleState>> = const { RefCell::new(None) };
    /// `defaulttimeout` (`None` = blocking sockets).
    static DEFAULT_TIMEOUT: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

/// The timeout new sockets start with (`socket.setdefaulttimeout`).
pub(crate) fn default_timeout() -> Option<Duration> {
    DEFAULT_TIMEOUT.with(std::cell::Cell::get)
}

fn set_default_timeout(timeout: Option<Duration>) {
    DEFAULT_TIMEOUT.with(|cell| cell.set(timeout));
}

fn raise_class(
    class: Option<Rc<RefCell<crate::value::PyClass>>>,
    errno: i64,
    msg: &str,
) -> PyError {
    match class {
        Some(class) => PyError::raised(crate::interpreter::instantiate_exception(
            class,
            vec![Value::int(errno), Value::string(msg)],
        )),
        None => os_error(errno, msg),
    }
}

/// `socket.gaierror(errno, msg)`.
fn gaierror(errno: i64, msg: &str) -> PyError {
    let class = STATE.with(|s| s.borrow().as_ref().map(|st| Rc::clone(&st.gaierror)));
    raise_class(class, errno, msg)
}

/// `socket.herror(errno, msg)`.
#[cfg_attr(windows, allow(dead_code))]
fn herror(errno: i64, msg: &str) -> PyError {
    let class = STATE.with(|s| s.borrow().as_ref().map(|st| Rc::clone(&st.herror)));
    raise_class(class, errno, msg)
}

/// `OSError(msg)` (no errno).
fn os_error_msg(msg: &str) -> PyError {
    PyError::named("OSError", msg.to_string())
}

/// Finish the module the way `socketmodule.c`'s `socket_exec` does: the
/// platform constants, `error` / `timeout` aliases, `has_ipv6`,
/// `SocketType`, and the `socket.`-qualified exception classes.
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<crate::value::PyModule>>,
) -> Result<()> {
    let class_of = |name: &str| -> Result<Rc<RefCell<crate::value::PyClass>>> {
        let value = module.borrow().get_attr_value(name);
        match value.as_ref().map(Value::kind) {
            Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
            _ => Err(PyError::runtime(format!("_socket: missing class {name}"))),
        }
    };
    let gaierror_cls = class_of("gaierror")?;
    let herror_cls = class_of("herror")?;
    let socket_cls = class_of("socket")?;
    for (class, error_name) in [
        (&gaierror_cls, "socket.gaierror"),
        (&herror_cls, "socket.herror"),
    ] {
        let mut class = class.borrow_mut();
        class
            .attrs
            .insert("__module__".to_string(), Value::string("socket"));
        class.error_name = Some(error_name);
        class.bump_mutation_version();
    }
    {
        let mut class = socket_cls.borrow_mut();
        class
            .attrs
            .insert("__doc__".to_string(), Value::string(docs::SOCKET_DOC));
        class.bump_mutation_version();
    }
    let os_error_cls = crate::interpreter::lookup_exc_class("OSError")
        .ok_or_else(|| PyError::runtime("_socket: OSError is missing".into()))?;
    let timeout_cls = crate::interpreter::lookup_exc_class("TimeoutError")
        .ok_or_else(|| PyError::runtime("_socket: TimeoutError is missing".into()))?;
    {
        let mut m = module.borrow_mut();
        m.insert_attr("__doc__".to_string(), Value::string(docs::MODULE_DOC));
        m.insert_attr(
            "SocketType".to_string(),
            Value::py_class(Rc::clone(&socket_cls)),
        );
        m.insert_attr("error".to_string(), Value::py_class(os_error_cls));
        m.insert_attr("timeout".to_string(), Value::py_class(timeout_cls));
        m.insert_attr("has_ipv6".to_string(), Value::bool_(true));
        for &(name, value) in constants::CONSTANTS {
            let value = match value {
                constants::C::Int(n) => Value::int(n),
                constants::C::Str(s) => Value::string(s),
            };
            m.insert_attr(name.to_string(), value);
        }
        reorder_namespace(&mut m.attrs, &MODULE_ORDER, true);
    }
    STATE.with(|s| {
        *s.borrow_mut() = Some(ModuleState {
            gaierror: gaierror_cls,
            herror: herror_cls,
        });
    });
    Ok(())
}

/// `_socket`'s namespace in `socketmodule.c`'s order (the method table, then
/// the module-level objects); the constants follow.
const MODULE_ORDER: [&str; 31] = [
    "gethostbyname",
    "gethostbyname_ex",
    "gethostbyaddr",
    "gethostname",
    "getservbyname",
    "getservbyport",
    "getprotobyname",
    "close",
    "dup",
    "ntohs",
    "ntohl",
    "htons",
    "htonl",
    "inet_aton",
    "inet_ntoa",
    "inet_pton",
    "inet_ntop",
    "getaddrinfo",
    "getnameinfo",
    "getdefaulttimeout",
    "setdefaulttimeout",
    "if_nameindex",
    "if_nametoindex",
    "if_indextoname",
    "herror",
    "gaierror",
    "error",
    "timeout",
    "SocketType",
    "socket",
    "has_ipv6",
];

/// Move the entries named in `order` to the front (after the dunders not in
/// `order` when `after_dunders`), in that order.
pub(crate) fn reorder_namespace<S: std::hash::BuildHasher + Default>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[&str],
    after_dunders: bool,
) {
    let entries: Vec<(String, Value)> = attrs.drain(..).collect();
    let (mut head, mut rest): (Vec<_>, Vec<_>) = entries.into_iter().partition(|(name, _)| {
        after_dunders && name.starts_with("__") && !order.contains(&&**name)
    });
    for name in order {
        if let Some(pos) = rest.iter().position(|(n, _)| n == name) {
            head.push(rest.remove(pos));
        }
    }
    head.append(&mut rest);
    attrs.extend(head);
}

/// `socket.errorTab`'s entries (Windows).
#[cfg(windows)]
pub(crate) fn error_tab() -> &'static [(i64, &'static str)] {
    constants::ERROR_TAB
}

/// The docstring of a native `_socket` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

pyrust_module! {
    exception herror(OSError);

    exception gaierror(OSError);

    class socket {
        fn __init__(args) -> Result<Value> {
            methods::init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            methods::repr(_interp, args)
        }

        fn _accept(args) -> Result<Value> {
            methods::accept(_interp, args)
        }

        fn bind(args) -> Result<Value> {
            methods::bind(_interp, args)
        }

        fn close(args) -> Result<Value> {
            methods::close(_interp, args)
        }

        fn connect(args) -> Result<Value> {
            methods::connect(_interp, args)
        }

        fn connect_ex(args) -> Result<Value> {
            methods::connect_ex(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            methods::detach(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            methods::fileno(_interp, args)
        }

        fn getblocking(args) -> Result<Value> {
            methods::getblocking(_interp, args)
        }

        fn getpeername(args) -> Result<Value> {
            methods::getpeername(_interp, args)
        }

        fn getsockname(args) -> Result<Value> {
            methods::getsockname(_interp, args)
        }

        fn getsockopt(args) -> Result<Value> {
            methods::getsockopt(_interp, args)
        }

        fn gettimeout(args) -> Result<Value> {
            methods::gettimeout(_interp, args)
        }

        #[cfg(windows)]
        fn ioctl(args) -> Result<Value> {
            methods::ioctl(_interp, args)
        }

        fn listen(args) -> Result<Value> {
            methods::listen(_interp, args)
        }

        fn recv(args) -> Result<Value> {
            methods::recv(_interp, args)
        }

        fn recv_into(args) -> Result<Value> {
            methods::recv_into(_interp, args)
        }

        fn recvfrom(args) -> Result<Value> {
            methods::recvfrom(_interp, args)
        }

        fn recvfrom_into(args) -> Result<Value> {
            methods::recvfrom_into(_interp, args)
        }

        fn send(args) -> Result<Value> {
            methods::send(_interp, args)
        }

        fn sendall(args) -> Result<Value> {
            methods::sendall(_interp, args)
        }

        fn sendto(args) -> Result<Value> {
            methods::sendto(_interp, args)
        }

        fn setblocking(args) -> Result<Value> {
            methods::setblocking(_interp, args)
        }

        fn setsockopt(args) -> Result<Value> {
            methods::setsockopt(_interp, args)
        }

        fn settimeout(args) -> Result<Value> {
            methods::settimeout(_interp, args)
        }

        fn shutdown(args) -> Result<Value> {
            methods::shutdown(_interp, args)
        }

        #[cfg(windows)]
        fn share(args) -> Result<Value> {
            methods::share(_interp, args)
        }

        #[getter]
        fn family(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            methods::int_attr(_interp, self_val.0, "_family")
        }

        #[getter("type")]
        fn sock_type(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            methods::int_attr(_interp, self_val.0, "_type")
        }

        #[getter]
        fn proto(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            methods::int_attr(_interp, self_val.0, "_proto")
        }

        #[getter]
        fn timeout(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            methods::timeout_of(_interp, self_val.0)
        }
    }

    fn close(args) -> Result<Value> {
        methods::close_fd(_interp, args)
    }

    fn dup(args) -> Result<Value> {
        methods::dup_fd(_interp, args)
    }

    fn getaddrinfo(args) -> Result<Value> {
        resolver::getaddrinfo(_interp, args)
    }

    fn getdefaulttimeout(args) -> Result<Value> {
        methods::module_noargs("getdefaulttimeout", args)?;
        Ok(timeout_to_py(default_timeout()))
    }

    fn gethostbyaddr(args) -> Result<Value> {
        let [host] = methods::parse_tuple::<1, 1>("gethostbyaddr", args)?;
        resolver::gethostbyaddr(_interp, &host.unwrap_or_else(Value::none))
    }

    fn gethostbyname(args) -> Result<Value> {
        let [host] = methods::parse_tuple::<1, 1>("gethostbyname", args)?;
        resolver::gethostbyname(_interp, &host.unwrap_or_else(Value::none))
    }

    fn gethostbyname_ex(args) -> Result<Value> {
        let [host] = methods::parse_tuple::<1, 1>("gethostbyname_ex", args)?;
        resolver::gethostbyname_ex(_interp, &host.unwrap_or_else(Value::none))
    }

    fn gethostname(args) -> Result<Value> {
        methods::module_noargs("gethostname", args)?;
        _interp.emit_audit_event("socket.gethostname", &[])?;
        native_gethostname_impl()
    }

    fn getnameinfo(args) -> Result<Value> {
        let [sa, flags] = methods::parse_tuple::<2, 2>("getnameinfo", args)?;
        let flags = methods::c_int(_interp, &flags.unwrap_or_else(Value::none))?;
        resolver::getnameinfo(_interp, &sa.unwrap_or_else(Value::none), flags)
    }

    fn getprotobyname(args) -> Result<Value> {
        let [name] = methods::parse_tuple::<1, 1>("getprotobyname", args)?;
        resolver::getprotobyname(_interp, &name.unwrap_or_else(Value::none))
    }

    fn getservbyname(args) -> Result<Value> {
        let [name, proto] = methods::parse_tuple::<1, 2>("getservbyname", args)?;
        resolver::getservbyname(_interp, &name.unwrap_or_else(Value::none), proto.as_ref())
    }

    fn getservbyport(args) -> Result<Value> {
        let [port, proto] = methods::parse_tuple::<1, 2>("getservbyport", args)?;
        resolver::getservbyport(_interp, &port.unwrap_or_else(Value::none), proto.as_ref())
    }

    fn htonl(args) -> Result<Value> {
        let x = methods::u32_arg(_interp, "htonl", args)?;
        Ok(Value::int(i64::from(x.to_be())))
    }

    fn htons(args) -> Result<Value> {
        let x = methods::u16_arg(_interp, "htons", args)?;
        Ok(Value::int(i64::from(x.to_be())))
    }

    fn if_indextoname(args) -> Result<Value> {
        methods::if_indextoname(_interp, args)
    }

    fn if_nameindex(args) -> Result<Value> {
        methods::if_nameindex(_interp, args)
    }

    fn if_nametoindex(args) -> Result<Value> {
        methods::if_nametoindex(_interp, args)
    }

    fn inet_aton(args) -> Result<Value> {
        methods::inet_aton(_interp, args)
    }

    fn inet_ntoa(args) -> Result<Value> {
        methods::inet_ntoa(_interp, args)
    }

    fn inet_ntop(args) -> Result<Value> {
        methods::inet_ntop(_interp, args)
    }

    fn inet_pton(args) -> Result<Value> {
        methods::inet_pton(_interp, args)
    }

    fn ntohl(args) -> Result<Value> {
        let x = methods::u32_arg(_interp, "ntohl", args)?;
        Ok(Value::int(i64::from(u32::from_be(x))))
    }

    fn ntohs(args) -> Result<Value> {
        let x = methods::u16_arg(_interp, "ntohs", args)?;
        Ok(Value::int(i64::from(u16::from_be(x))))
    }

    fn setdefaulttimeout(args) -> Result<Value> {
        let timeout = methods::module_one("setdefaulttimeout", args)?;
        let parsed = methods::parse_timeout(_interp, &timeout)?;
        set_default_timeout(parsed);
        Ok(Value::none())
    }
}
