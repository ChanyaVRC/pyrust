// Native Rust `_overlapped` module (Windows-only, issue #3898).
//
// The overlapped-I/O and I/O completion port primitives behind
// `asyncio.windows_events.IocpProactor`, matching CPython 3.12.3's
// `Modules/overlapped.c`.  An `Overlapped` owns its `OVERLAPPED` block and
// every buffer the kernel may touch at a fixed heap address until the
// operation completes; buffers handed in by the caller (`*Into`) are filled
// from a private copy when the result is collected.

use std::cell::RefCell;
use std::ffi::c_void;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::rc::Rc;
use std::sync::OnceLock;

use pyrust_derive::pyrust_module;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_NOT_FOUND,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED, ERROR_SUCCESS, HANDLE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, CreateIoCompletionPort, GetOverlappedResult, GetQueuedCompletionStatus,
    OVERLAPPED, PostQueuedCompletionStatus,
};
use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
use windows_sys::Win32::System::Threading::{
    CreateEventW, RegisterWaitForSingleObject, ResetEvent, SetEvent, UnregisterWait,
    UnregisterWaitEx, WT_EXECUTEINWAITTHREAD, WT_EXECUTEONLYONCE,
};

use crate::builtin_modules::_winapi::{
    INFINITE, INVALID_HANDLE, as_handle, format_system_message, handle_from_index,
    handle_to_value, has_overlapped_io_completed, last_error, wide, win_error, win_error_as,
};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::interpreter::builtin_args::{PyBool, PyBytesLike, PyIndex, PyStr, PyValue, PyValueRef};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

// ── Winsock ──────────────────────────────────────────────────────────────────

const AF_INET: i32 = 2;
const AF_INET6: i32 = 23;
const SOCK_STREAM: i32 = 1;
const IPPROTO_TCP: i32 = 6;
const SOCKET_ERROR: i32 = -1;
const INVALID_SOCKET: usize = usize::MAX;
const SIO_GET_EXTENSION_FUNCTION_POINTER: u32 = 0xC800_0006;
const ERROR_CONNECTION_REFUSED: u32 = 1225;
const ERROR_CONNECTION_ABORTED: u32 = 1236;
const WSAEINVAL: u32 = 10022;
const SOCKADDR_STORAGE_LEN: usize = 128;
const SOCKADDR_IN_LEN: i32 = 16;
const SOCKADDR_IN6_LEN: i32 = 28;

#[repr(C)]
struct WsaBuf {
    len: u32,
    buf: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

type AcceptExFn = unsafe extern "system" fn(
    usize,
    usize,
    *mut c_void,
    u32,
    u32,
    u32,
    *mut u32,
    *mut OVERLAPPED,
) -> i32;
type ConnectExFn = unsafe extern "system" fn(
    usize,
    *const u8,
    i32,
    *const c_void,
    u32,
    *mut u32,
    *mut OVERLAPPED,
) -> i32;
type DisconnectExFn = unsafe extern "system" fn(usize, *mut OVERLAPPED, u32, u32) -> i32;
type TransmitFileFn =
    unsafe extern "system" fn(usize, HANDLE, u32, u32, *mut OVERLAPPED, *const c_void, u32) -> i32;

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn WSAGetLastError() -> i32;
    #[link_name = "socket"]
    fn ws_socket(af: i32, ty: i32, protocol: i32) -> usize;
    #[link_name = "closesocket"]
    fn ws_closesocket(s: usize) -> i32;
    #[link_name = "bind"]
    fn ws_bind(s: usize, name: *const u8, namelen: i32) -> i32;
    fn WSAIoctl(
        s: usize,
        code: u32,
        inbuf: *const c_void,
        inlen: u32,
        outbuf: *mut c_void,
        outlen: u32,
        returned: *mut u32,
        ov: *mut OVERLAPPED,
        routine: *const c_void,
    ) -> i32;
    fn WSARecv(
        s: usize,
        bufs: *mut WsaBuf,
        count: u32,
        received: *mut u32,
        flags: *mut u32,
        ov: *mut OVERLAPPED,
        routine: *const c_void,
    ) -> i32;
    fn WSASend(
        s: usize,
        bufs: *mut WsaBuf,
        count: u32,
        sent: *mut u32,
        flags: u32,
        ov: *mut OVERLAPPED,
        routine: *const c_void,
    ) -> i32;
    fn WSARecvFrom(
        s: usize,
        bufs: *mut WsaBuf,
        count: u32,
        received: *mut u32,
        flags: *mut u32,
        from: *mut u8,
        fromlen: *mut i32,
        ov: *mut OVERLAPPED,
        routine: *const c_void,
    ) -> i32;
    fn WSASendTo(
        s: usize,
        bufs: *mut WsaBuf,
        count: u32,
        sent: *mut u32,
        flags: u32,
        to: *const u8,
        tolen: i32,
        ov: *mut OVERLAPPED,
        routine: *const c_void,
    ) -> i32;
    fn WSAConnect(
        s: usize,
        name: *const u8,
        namelen: i32,
        caller: *const c_void,
        callee: *mut c_void,
        sqos: *const c_void,
        gqos: *const c_void,
    ) -> i32;
}

fn wsa_last_error() -> u32 {
    // SAFETY: reads the calling thread's Winsock error slot.
    unsafe { WSAGetLastError() as u32 }
}

/// The Winsock extension functions `initialize_function_pointers()` loads.
#[derive(Clone, Copy)]
struct ExtensionFns {
    accept_ex: AcceptExFn,
    connect_ex: ConnectExFn,
    disconnect_ex: DisconnectExFn,
    transmit_file: TransmitFileFn,
}

fn extension_fns() -> Result<ExtensionFns> {
    static FNS: OnceLock<Option<ExtensionFns>> = OnceLock::new();
    let fns = FNS.get_or_init(|| {
        // SAFETY: plain Winsock initialisation and ioctl queries on a
        // throwaway socket; each pointer slot is written by `WSAIoctl`.
        unsafe {
            let mut data = [0u8; 1024];
            WSAStartup(0x0202, data.as_mut_ptr());
            let s = ws_socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
            if s == INVALID_SOCKET {
                return None;
            }
            let load = |guid: Guid| -> Option<usize> {
                let mut ptr: usize = 0;
                let mut returned = 0u32;
                let rc = WSAIoctl(
                    s,
                    SIO_GET_EXTENSION_FUNCTION_POINTER,
                    (&raw const guid).cast(),
                    std::mem::size_of::<Guid>() as u32,
                    (&raw mut ptr).cast(),
                    std::mem::size_of::<usize>() as u32,
                    &mut returned,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                (rc != SOCKET_ERROR && ptr != 0).then_some(ptr)
            };
            let wsa_guid = |data1: u32, data2: u16, data3: u16, data4: [u8; 8]| Guid {
                data1,
                data2,
                data3,
                data4,
            };
            let accept = load(wsa_guid(
                0xb536_7df1,
                0xcbac,
                0x11cf,
                [0x95, 0xca, 0x00, 0x80, 0x5f, 0x48, 0xa1, 0x92],
            ));
            let connect = load(wsa_guid(
                0x25a2_07b9,
                0xddf3,
                0x4660,
                [0x8e, 0xe9, 0x76, 0xe5, 0x8c, 0x74, 0x06, 0x3e],
            ));
            let disconnect = load(wsa_guid(
                0x7fda_2e11,
                0x8630,
                0x436f,
                [0xa0, 0x31, 0xf5, 0x36, 0xa6, 0xee, 0xc1, 0x57],
            ));
            let transmit = load(wsa_guid(
                0xb536_7df0,
                0xcbac,
                0x11cf,
                [0x95, 0xca, 0x00, 0x80, 0x5f, 0x48, 0xa1, 0x92],
            ));
            ws_closesocket(s);
            Some(ExtensionFns {
                accept_ex: std::mem::transmute::<usize, AcceptExFn>(accept?),
                connect_ex: std::mem::transmute::<usize, ConnectExFn>(connect?),
                disconnect_ex: std::mem::transmute::<usize, DisconnectExFn>(disconnect?),
                transmit_file: std::mem::transmute::<usize, TransmitFileFn>(transmit?),
            })
        }
    });
    fns.ok_or_else(|| {
        PyError::named(
            "OSError",
            "failed to load the Winsock extension functions",
        )
    })
}

// ── Errors and addresses ─────────────────────────────────────────────────────

/// `SetFromWindowsErr()` of `overlapped.c`: two connection errors get
/// their own classes, everything else the `OSError` errno mapping.
fn ov_error(interp: &mut Interpreter, code: u32) -> PyError {
    let code = if code == 0 { last_error() } else { code };
    match code {
        ERROR_CONNECTION_REFUSED => win_error_as(interp, code, "ConnectionRefusedError"),
        ERROR_CONNECTION_ABORTED => win_error_as(interp, code, "ConnectionAbortedError"),
        _ => win_error(interp, code),
    }
}

/// `parse_address()`: a numeric `(host, port)` / `(host, port, flowinfo,
/// scope_id)` tuple as raw `sockaddr` bytes.
fn parse_address(interp: &mut Interpreter, obj: &Value, fn_name: &str) -> Result<Vec<u8>> {
    let Some(items) = obj.as_tuple() else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{fn_name}() argument 2 must be tuple, not {}",
                crate::interpreter::value_type_name_str(obj)
            ),
        ));
    };
    let items: Vec<Value> = items.to_vec();
    let host_of = |v: &Value| -> Result<String> {
        v.as_str().map(str::to_string).ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!(
                    "argument 1 must be str, not {}",
                    crate::interpreter::value_type_name_str(v)
                ),
            )
        })
    };
    let u64_of = |interp: &mut Interpreter, v: &Value| -> Result<u64> {
        let index = <PyIndex as crate::interpreter::builtin_args::FromValue>::try_from_value_with_interp(
            interp, v, fn_name, "address",
        )?;
        let n = index.expect_i64(fn_name, "address")?;
        u64::try_from(n).map_err(|_| {
            PyError::named(
                "OverflowError",
                "unsigned short is less than minimum",
            )
        })
    };
    match items.len() {
        2 => {
            let host = host_of(&items[0])?;
            let port = u64_of(interp, &items[1])?;
            let port = u16::try_from(port).map_err(|_| {
                PyError::named("OverflowError", "unsigned short is greater than maximum")
            })?;
            let Ok(ip) = host.parse::<Ipv4Addr>() else {
                return Err(win_error(interp, WSAEINVAL));
            };
            let mut raw = vec![0u8; SOCKADDR_IN_LEN as usize];
            raw[0..2].copy_from_slice(&(AF_INET as u16).to_le_bytes());
            raw[2..4].copy_from_slice(&port.to_be_bytes());
            raw[4..8].copy_from_slice(&ip.octets());
            Ok(raw)
        }
        4 => {
            let host = host_of(&items[0])?;
            let port = u64_of(interp, &items[1])?;
            let port = u16::try_from(port).map_err(|_| {
                PyError::named("OverflowError", "unsigned short is greater than maximum")
            })?;
            let flowinfo = u64_of(interp, &items[2])? as u32;
            let scope_id = u64_of(interp, &items[3])? as u32;
            let Ok(ip) = host.parse::<Ipv6Addr>() else {
                return Err(win_error(interp, WSAEINVAL));
            };
            let mut raw = vec![0u8; SOCKADDR_IN6_LEN as usize];
            raw[0..2].copy_from_slice(&(AF_INET6 as u16).to_le_bytes());
            raw[2..4].copy_from_slice(&port.to_be_bytes());
            raw[4..8].copy_from_slice(&flowinfo.to_be_bytes());
            raw[8..24].copy_from_slice(&ip.octets());
            raw[24..28].copy_from_slice(&scope_id.to_le_bytes());
            Ok(raw)
        }
        _ => Err(PyError::named(
            "ValueError",
            "illegal address_as_bytes argument",
        )),
    }
}

/// `unparse_address()`: raw `sockaddr` bytes as CPython's address tuple.
fn unparse_address(raw: &[u8]) -> Result<Value> {
    let family = raw
        .get(0..2)
        .map_or(0, |b| i32::from(u16::from_le_bytes([b[0], b[1]])));
    if family == AF_INET && raw.len() >= 8 {
        let port = u16::from_be_bytes([raw[2], raw[3]]);
        let ip = Ipv4Addr::new(raw[4], raw[5], raw[6], raw[7]);
        return Ok(Value::tuple(vec![
            Value::string(ip.to_string()),
            Value::int(i64::from(port)),
        ]));
    }
    if family == AF_INET6 && raw.len() >= 28 {
        let port = u16::from_be_bytes([raw[2], raw[3]]);
        let flowinfo = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let mut octets = [0u8; 16];
        octets.copy_from_slice(&raw[8..24]);
        let scope_id = u32::from_le_bytes([raw[24], raw[25], raw[26], raw[27]]);
        return Ok(Value::tuple(vec![
            Value::string(Ipv6Addr::from(octets).to_string()),
            Value::int(i64::from(port)),
            Value::int(i64::from(flowinfo)),
            Value::int(i64::from(scope_id)),
        ]));
    }
    Err(PyError::named(
        "ValueError",
        "recvfrom returned unsupported address family",
    ))
}

// ── `Overlapped` state ───────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpType {
    None,
    NotStarted,
    Read,
    ReadInto,
    Write,
    Accept,
    Connect,
    Disconnect,
    ConnectNamedPipe,
    TransmitFile,
    ReadFrom,
    WriteTo,
    ReadFromInto,
}

/// `OverlappedObject`: the `OVERLAPPED` block plus everything the kernel
/// reads or writes while the operation is in flight, all boxed so the
/// addresses stay put.
pub(crate) struct OverlappedState {
    ov: Box<OVERLAPPED>,
    handle: isize,
    error: u32,
    ty: OpType,
    /// Bytes the kernel fills (`Read`, `ReadFrom`, `Accept`, `*Into` copies).
    read_buf: Box<[u8]>,
    /// Bytes the kernel reads (`Write`, `WriteTo`).
    write_buf: Box<[u8]>,
    /// The caller's buffer of a `*Into` operation.
    user_buffer: Option<Value>,
    /// `WSARecvFrom`'s source address, written on completion.
    from_addr: Box<[u8; SOCKADDR_STORAGE_LEN]>,
    from_len: Box<i32>,
    /// The cached `(data, address)` / `(nbytes, address)` result.
    result: Option<Value>,
    /// Bytes already copied into `user_buffer`.
    copied: bool,
}

impl OverlappedState {
    fn new(event: isize) -> Self {
        // SAFETY: `OVERLAPPED` is plain data; all-zero is its initial state.
        let mut ov: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
        ov.hEvent = as_handle(event);
        Self {
            ov,
            handle: 0,
            error: 0,
            ty: OpType::None,
            read_buf: Box::new([]),
            write_buf: Box::new([]),
            user_buffer: None,
            from_addr: Box::new([0; SOCKADDR_STORAGE_LEN]),
            from_len: Box::new(SOCKADDR_STORAGE_LEN as i32),
            result: None,
            copied: false,
        }
    }

    fn ov_ptr(&mut self) -> *mut OVERLAPPED {
        &mut *self.ov
    }

    fn start(&mut self, ty: OpType, handle: isize) -> Result<()> {
        if self.ty != OpType::None {
            return Err(PyError::named(
                "ValueError",
                "operation already attempted",
            ));
        }
        self.ty = ty;
        self.handle = handle;
        Ok(())
    }

    /// `mark_as_completed()`.
    fn mark_as_completed(&mut self) {
        self.ov.Internal = 0;
        if !self.ov.hEvent.is_null() {
            // SAFETY: signalling the operation's own event.
            unsafe { SetEvent(self.ov.hEvent) };
        }
    }
}

impl Drop for OverlappedState {
    fn drop(&mut self) {
        if !has_overlapped_io_completed(&self.ov) && self.ty != OpType::NotStarted {
            let mut bytes = 0u32;
            // SAFETY: `ov` is the live OVERLAPPED of the pending operation.
            let wait = unsafe { CancelIoEx(as_handle(self.handle), &*self.ov) } != 0;
            // SAFETY: as above.
            let ok = unsafe {
                GetOverlappedResult(as_handle(self.handle), &*self.ov, &mut bytes, i32::from(wait))
            };
            let err = if ok != 0 { ERROR_SUCCESS } else { last_error() };
            if !matches!(err, ERROR_SUCCESS | ERROR_NOT_FOUND | ERROR_OPERATION_ABORTED) {
                // The kernel may still write into this memory: leak it
                // rather than let it be reused.
                let ov = std::mem::replace(&mut self.ov, Box::new(unsafe { std::mem::zeroed() }));
                std::mem::forget(ov);
                std::mem::forget(std::mem::take(&mut self.read_buf));
                std::mem::forget(std::mem::take(&mut self.write_buf));
                let addr = std::mem::replace(&mut self.from_addr, Box::new([0; SOCKADDR_STORAGE_LEN]));
                std::mem::forget(addr);
                let len = std::mem::replace(&mut self.from_len, Box::new(0));
                std::mem::forget(len);
            }
        }
        if !self.ov.hEvent.is_null() {
            // SAFETY: the event belongs to this object.
            unsafe { CloseHandle(self.ov.hEvent) };
        }
    }
}

fn with_ov<R>(ov: &Value, f: impl FnOnce(&mut OverlappedState) -> Result<R>) -> Result<R> {
    crate::builtin_modules::macros::native_state::with_native_state_mut::<OverlappedState, _>(
        ov,
        "Overlapped",
        f,
    )
}

/// The common tail of the read-like operations (`ReadFile`, `WSARecv`,
/// `WSARecvFrom` and their `Into` forms).
fn finish_read_start(interp: &mut Interpreter, ov: &Value, err: u32) -> Result<Value> {
    with_ov(ov, |st| {
        st.error = err;
        Ok(())
    })?;
    match err {
        ERROR_BROKEN_PIPE => {
            with_ov(ov, |st| {
                st.mark_as_completed();
                Ok(())
            })?;
            Err(ov_error(interp, err))
        }
        ERROR_SUCCESS | ERROR_MORE_DATA | ERROR_IO_PENDING => Ok(Value::none()),
        _ => {
            with_ov(ov, |st| {
                st.ty = OpType::NotStarted;
                Ok(())
            })?;
            Err(ov_error(interp, err))
        }
    }
}

/// The common tail of the write-like operations.
fn finish_write_start(interp: &mut Interpreter, ov: &Value, err: u32) -> Result<Value> {
    with_ov(ov, |st| {
        st.error = err;
        Ok(())
    })?;
    match err {
        ERROR_SUCCESS | ERROR_IO_PENDING => Ok(Value::none()),
        _ => {
            with_ov(ov, |st| {
                st.ty = OpType::NotStarted;
                Ok(())
            })?;
            Err(ov_error(interp, err))
        }
    }
}

/// The caller's writable buffer: its length, checked against `ULONG_MAX`.
fn user_buffer_len(buf: &Value) -> Result<usize> {
    let (_, _, len) = crate::builtin_modules::_socket::extract_writable_buffer_pub(buf)?;
    if len > u32::MAX as usize {
        return Err(PyError::named("ValueError", "buffer too large"));
    }
    Ok(len)
}

/// Copy the completed bytes of a `*Into` operation into the caller's buffer.
fn copy_into_user_buffer(st: &mut OverlappedState, transferred: usize) -> Result<()> {
    if st.copied {
        return Ok(());
    }
    let Some(buf) = st.user_buffer.clone() else {
        return Ok(());
    };
    let (rc, offset, len) = crate::builtin_modules::_socket::extract_writable_buffer_pub(&buf)?;
    let n = transferred.min(len).min(st.read_buf.len());
    let mut target = rc.borrow_mut();
    if offset + n <= target.len() {
        target[offset..offset + n].copy_from_slice(&st.read_buf[..n]);
    }
    st.copied = true;
    Ok(())
}

fn ov_getresult(interp: &mut Interpreter, self_val: &Value, wait: bool) -> Result<Value> {
    let (ty, handle, ov_ptr) = with_ov(self_val, |st| Ok((st.ty, st.handle, st.ov_ptr())))?;
    match ty {
        OpType::None => {
            return Err(PyError::named(
                "ValueError",
                "operation not yet attempted",
            ));
        }
        OpType::NotStarted => {
            return Err(PyError::named(
                "ValueError",
                "operation failed to start",
            ));
        }
        _ => {}
    }
    let mut transferred = 0u32;
    let err = interp.release_gil_during(|| {
        // SAFETY: `ov_ptr` stays valid while `self_val` is alive.
        let ok = unsafe {
            GetOverlappedResult(as_handle(handle), ov_ptr, &mut transferred, i32::from(wait))
        };
        if ok != 0 { ERROR_SUCCESS } else { last_error() }
    });
    let has_result = with_ov(self_val, |st| {
        st.error = err;
        Ok(st.result.is_some())
    })?;
    match err {
        ERROR_SUCCESS | ERROR_MORE_DATA => {}
        ERROR_BROKEN_PIPE
            if matches!(ty, OpType::Read | OpType::ReadInto)
                || (matches!(ty, OpType::ReadFrom | OpType::ReadFromInto)) && has_result => {}
        ERROR_BROKEN_PIPE if ty == OpType::ReadFrom => {}
        _ => return Err(ov_error(interp, err)),
    }
    let transferred_usize = transferred as usize;
    match ty {
        OpType::Read => with_ov(self_val, |st| {
            let n = transferred_usize.min(st.read_buf.len());
            Ok(Value::bytes(st.read_buf[..n].to_vec()))
        }),
        OpType::ReadInto => {
            with_ov(self_val, |st| copy_into_user_buffer(st, transferred_usize))?;
            Ok(Value::int(i64::from(transferred)))
        }
        OpType::ReadFrom => {
            if let Some(cached) = with_ov(self_val, |st| Ok(st.result.clone()))? {
                return Ok(cached);
            }
            let (data, raw) = with_ov(self_val, |st| {
                let n = transferred_usize.min(st.read_buf.len());
                let len = (*st.from_len).clamp(0, SOCKADDR_STORAGE_LEN as i32) as usize;
                Ok((st.read_buf[..n].to_vec(), st.from_addr[..len].to_vec()))
            })?;
            let addr = unparse_address(&raw)?;
            let result = Value::tuple(vec![Value::bytes(data), addr]);
            with_ov(self_val, |st| {
                st.result = Some(result.clone());
                Ok(())
            })?;
            Ok(result)
        }
        OpType::ReadFromInto => {
            if let Some(cached) = with_ov(self_val, |st| Ok(st.result.clone()))? {
                return Ok(cached);
            }
            let raw = with_ov(self_val, |st| {
                copy_into_user_buffer(st, transferred_usize)?;
                let len = (*st.from_len).clamp(0, SOCKADDR_STORAGE_LEN as i32) as usize;
                Ok(st.from_addr[..len].to_vec())
            })?;
            let addr = unparse_address(&raw)?;
            let result = Value::tuple(vec![Value::int(i64::from(transferred)), addr]);
            with_ov(self_val, |st| {
                st.result = Some(result.clone());
                Ok(())
            })?;
            Ok(result)
        }
        _ => Ok(Value::int(i64::from(transferred))),
    }
}

fn u32_of(index: &PyIndex, fn_name: &str, arg: &str) -> Result<u32> {
    let n = index.expect_i64(fn_name, arg)?;
    u32::try_from(n).or_else(|_| i32::try_from(n).map(|v| v as u32)).map_err(|_| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C unsigned long",
        )
    })
}

// ── `RegisterWaitWithQueue` ──────────────────────────────────────────────────

/// `struct PostCallbackData`.
struct PostCallbackData {
    port: isize,
    overlapped: usize,
}

/// `PostToQueueCallback()`: runs on a thread-pool thread when the waited
/// object is signalled (or the wait times out).
unsafe extern "system" fn post_to_queue_callback(param: *mut c_void, timer_or_wait_fired: u8) {
    // SAFETY: `param` is the `Box<PostCallbackData>` leaked by
    // `RegisterWaitWithQueue`; the wait runs only once.
    let data = unsafe { Box::from_raw(param.cast::<PostCallbackData>()) };
    // SAFETY: posting a packet to the caller's completion port.
    unsafe {
        PostQueuedCompletionStatus(
            as_handle(data.port),
            u32::from(timer_or_wait_fired),
            0,
            data.overlapped as *mut OVERLAPPED,
        );
    }
}

fn new_overlapped_instance(class: &Rc<RefCell<crate::value::PyClass>>, event: isize) -> Result<Value> {
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs: InstanceAttrs::new(),
    })));
    crate::builtin_modules::macros::native_state::set_native_state(
        &inst,
        OverlappedState::new(event),
    )?;
    Ok(inst)
}

/// `_overlapped.Overlapped(NULL)` from Rust (used by `IocpProactor`).
pub(crate) fn new_overlapped(interp: &mut Interpreter) -> Result<Value> {
    let module = interp.load_module("_overlapped")?;
    let class = interp.get_attr(&module, "Overlapped")?;
    let ValueKind::PyClass(class_rc) = class.kind() else {
        return Err(PyError::runtime(
            "_overlapped.Overlapped is not a class".to_string(),
        ));
    };
    new_overlapped_instance(class_rc, 0)
}

/// `GetQueuedCompletionStatus(port, ms)` returning the raw status, or
/// `None` on a timeout.  `Ok(Some((err, transferred, key, address)))`.
pub(crate) fn get_queued_completion_status(
    interp: &mut Interpreter,
    port: isize,
    ms: u32,
) -> std::result::Result<Option<(u32, u32, usize, usize)>, u32> {
    let mut transferred = 0u32;
    let mut key: usize = 0;
    let mut overlapped: *mut OVERLAPPED = std::ptr::null_mut();
    let (ok, err, address) = interp.release_gil_during(|| {
        // SAFETY: all out-pointers are valid locals.
        let ok = unsafe {
            GetQueuedCompletionStatus(
                as_handle(port),
                &mut transferred,
                &mut key,
                &mut overlapped,
                ms,
            )
        };
        let err = if ok != 0 { ERROR_SUCCESS } else { last_error() };
        (ok, err, overlapped as usize)
    });
    let _ = ok;
    if address == 0 {
        if err == WAIT_TIMEOUT {
            return Ok(None);
        }
        return Err(err);
    }
    Ok(Some((err, transferred, key, address)))
}

/// `PostQueuedCompletionStatus(port, 0, 0, NULL)`: wakes a thread blocked
/// in `GetQueuedCompletionStatus()` on `port`.
pub(crate) fn post_wakeup(port: isize) {
    // SAFETY: posting an empty packet to a live completion port.
    unsafe { PostQueuedCompletionStatus(as_handle(port), 0, 0, std::ptr::null_mut()) };
}

// ── Module ───────────────────────────────────────────────────────────────────

pyrust_module! {
    constants {
        "ERROR_IO_PENDING" => Value::int(i64::from(ERROR_IO_PENDING)),
        "ERROR_NETNAME_DELETED" => Value::int(64),
        "ERROR_OPERATION_ABORTED" => Value::int(i64::from(ERROR_OPERATION_ABORTED)),
        "ERROR_SEM_TIMEOUT" => Value::int(121),
        "ERROR_PIPE_BUSY" => Value::int(231),
        "ERROR_PORT_UNREACHABLE" => Value::int(1234),
        "INFINITE" => Value::int(i64::from(INFINITE)),
        "INVALID_HANDLE_VALUE" => handle_to_value(INVALID_HANDLE),
        "NULL" => Value::int(0),
        "SO_UPDATE_ACCEPT_CONTEXT" => Value::int(0x700B),
        "SO_UPDATE_CONNECT_CONTEXT" => Value::int(0x7010),
        "TF_REUSE_SOCKET" => Value::int(2),
    }

    #[native_state(OverlappedState)]
    class Overlapped {
        constants {
            "__doc__" => Value::string("OVERLAPPED structure wrapper."),
        }

        fn __new__(
            #[positional_only] cls: PyValueRef<'_>,
            #[default((-1_i64).into())] event: PyIndex,
        ) -> Result<Value> {
            let ValueKind::PyClass(class_rc) = cls.0.kind() else {
                return Err(PyError::named("TypeError", "Overlapped.__new__(X): X is not a type object"));
            };
            let mut event = handle_from_index(&event)?;
            if event == INVALID_HANDLE {
                // SAFETY: an unnamed manual-reset event.
                let created = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
                if created.is_null() {
                    return Err(ov_error(_interp, 0));
                }
                event = created as isize;
            }
            new_overlapped_instance(class_rc, event)
        }

        fn cancel(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (ty, done, handle, ov_ptr) = with_state_mut(self_val.0, |st| {
                Ok((st.ty, has_overlapped_io_completed(&st.ov), st.handle, st.ov_ptr()))
            })?;
            if ty == OpType::NotStarted {
                return Ok(Value::none());
            }
            let mut ok = 1;
            let mut err = ERROR_SUCCESS;
            if !done {
                // SAFETY: cancelling this object's own operation.
                ok = _interp.release_gil_during(|| unsafe { CancelIoEx(as_handle(handle), ov_ptr) });
                if ok == 0 {
                    err = last_error();
                }
            }
            if ok == 0 && err != ERROR_NOT_FOUND {
                return Err(ov_error(_interp, err));
            }
            Ok(Value::none())
        }

        fn getresult(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(false.into())] wait: PyBool,
        ) -> Result<Value> {
            ov_getresult(_interp, self_val.0, wait.0)
        }

        #[py_name = "ReadFile"]
        fn read_file(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            size: PyIndex,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let size = u32_of(&size, FN_NAME, "size")?;
            let (buf_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::Read, h)?;
                st.read_buf = vec![0u8; size.max(1) as usize].into_boxed_slice();
                Ok((st.read_buf.as_mut_ptr(), st.ov_ptr()))
            })?;
            let mut nread = 0u32;
            // SAFETY: the buffer and OVERLAPPED live in this object's state.
            let ok = _interp.release_gil_during(|| unsafe {
                ReadFile(as_handle(h), buf_ptr, size, &mut nread, ov_ptr)
            });
            let err = if ok != 0 { ERROR_SUCCESS } else { last_error() };
            finish_read_start(_interp, self_val.0, err)
        }

        #[py_name = "ReadFileInto"]
        fn read_file_into(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            buf: PyValue,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let len = user_buffer_len(&buf.0)?;
            let (buf_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::ReadInto, h)?;
                st.read_buf = vec![0u8; len].into_boxed_slice();
                st.user_buffer = Some(buf.0.clone());
                Ok((st.read_buf.as_mut_ptr(), st.ov_ptr()))
            })?;
            let mut nread = 0u32;
            // SAFETY: the buffer and OVERLAPPED live in this object's state.
            let ok = _interp.release_gil_during(|| unsafe {
                ReadFile(as_handle(h), buf_ptr, len as u32, &mut nread, ov_ptr)
            });
            let err = if ok != 0 { ERROR_SUCCESS } else { last_error() };
            finish_read_start(_interp, self_val.0, err)
        }

        #[py_name = "WSARecv"]
        fn wsa_recv(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            size: PyIndex,
            #[default(0_i64.into())] flags: PyIndex,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let size = u32_of(&size, FN_NAME, "size")?;
            let mut flags = u32_of(&flags, FN_NAME, "flags")?;
            let (buf_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::Read, h)?;
                st.read_buf = vec![0u8; size.max(1) as usize].into_boxed_slice();
                Ok((st.read_buf.as_mut_ptr(), st.ov_ptr()))
            })?;
            let mut wsabuf = WsaBuf { len: size, buf: buf_ptr };
            let mut nread = 0u32;
            // SAFETY: the buffer and OVERLAPPED live in this object's state.
            let ret = _interp.release_gil_during(|| unsafe {
                WSARecv(h as usize, &mut wsabuf, 1, &mut nread, &mut flags, ov_ptr, std::ptr::null())
            });
            let err = if ret < 0 { wsa_last_error() } else { ERROR_SUCCESS };
            finish_read_start(_interp, self_val.0, err)
        }

        #[py_name = "WSARecvInto"]
        fn wsa_recv_into(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            buf: PyValue,
            flags: PyIndex,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let mut flags = u32_of(&flags, FN_NAME, "flags")?;
            let len = user_buffer_len(&buf.0)?;
            let (buf_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::ReadInto, h)?;
                st.read_buf = vec![0u8; len].into_boxed_slice();
                st.user_buffer = Some(buf.0.clone());
                Ok((st.read_buf.as_mut_ptr(), st.ov_ptr()))
            })?;
            let mut wsabuf = WsaBuf { len: len as u32, buf: buf_ptr };
            let mut nread = 0u32;
            // SAFETY: the buffer and OVERLAPPED live in this object's state.
            let ret = _interp.release_gil_during(|| unsafe {
                WSARecv(h as usize, &mut wsabuf, 1, &mut nread, &mut flags, ov_ptr, std::ptr::null())
            });
            let err = if ret < 0 { wsa_last_error() } else { ERROR_SUCCESS };
            finish_read_start(_interp, self_val.0, err)
        }

        #[py_name = "WriteFile"]
        fn write_file(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            buf: PyBytesLike<'_>,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let data = buf.as_bytes();
            if data.len() > u32::MAX as usize {
                return Err(PyError::named("ValueError", "buffer too large"));
            }
            let len = data.len() as u32;
            let (buf_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::Write, h)?;
                st.write_buf = data.to_vec().into_boxed_slice();
                Ok((st.write_buf.as_ptr(), st.ov_ptr()))
            })?;
            let mut written = 0u32;
            // SAFETY: the buffer and OVERLAPPED live in this object's state.
            let ok = _interp.release_gil_during(|| unsafe {
                WriteFile(as_handle(h), buf_ptr, len, &mut written, ov_ptr)
            });
            let err = if ok != 0 { ERROR_SUCCESS } else { last_error() };
            finish_write_start(_interp, self_val.0, err)
        }

        #[py_name = "WSASend"]
        fn wsa_send(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            buf: PyBytesLike<'_>,
            flags: PyIndex,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let flags = u32_of(&flags, FN_NAME, "flags")?;
            let data = buf.as_bytes();
            if data.len() > u32::MAX as usize {
                return Err(PyError::named("ValueError", "buffer too large"));
            }
            let len = data.len() as u32;
            let (buf_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::Write, h)?;
                st.write_buf = data.to_vec().into_boxed_slice();
                Ok((st.write_buf.as_mut_ptr(), st.ov_ptr()))
            })?;
            let mut wsabuf = WsaBuf { len, buf: buf_ptr };
            let mut written = 0u32;
            // SAFETY: the buffer and OVERLAPPED live in this object's state.
            let ret = _interp.release_gil_during(|| unsafe {
                WSASend(h as usize, &mut wsabuf, 1, &mut written, flags, ov_ptr, std::ptr::null())
            });
            let err = if ret < 0 { wsa_last_error() } else { ERROR_SUCCESS };
            finish_write_start(_interp, self_val.0, err)
        }

        #[py_name = "AcceptEx"]
        fn accept_ex(
            #[positional_only] self_val: PyValueRef<'_>,
            listen_handle: PyIndex,
            accept_handle: PyIndex,
        ) -> Result<Value> {
            let listen = handle_from_index(&listen_handle)? as usize;
            let accept = handle_from_index(&accept_handle)? as usize;
            let fns = extension_fns()?;
            // `sizeof(struct sockaddr_in6) + 16`, twice.
            let size: u32 = SOCKADDR_IN6_LEN as u32 + 16;
            let (buf_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::Accept, listen as isize)?;
                st.read_buf = vec![0u8; size as usize * 2].into_boxed_slice();
                Ok((st.read_buf.as_mut_ptr(), st.ov_ptr()))
            })?;
            let mut received = 0u32;
            // SAFETY: the buffer and OVERLAPPED live in this object's state.
            let ok = _interp.release_gil_during(|| unsafe {
                (fns.accept_ex)(listen, accept, buf_ptr.cast(), 0, size, size, &mut received, ov_ptr)
            });
            let err = if ok != 0 { ERROR_SUCCESS } else { wsa_last_error() };
            finish_write_start(_interp, self_val.0, err)
        }

        #[py_name = "ConnectEx"]
        fn connect_ex(
            #[positional_only] self_val: PyValueRef<'_>,
            client_handle: PyIndex,
            address_as_bytes: PyValue,
        ) -> Result<Value> {
            let s = handle_from_index(&client_handle)? as usize;
            let addr = parse_address(_interp, &address_as_bytes.0, "ConnectEx")?;
            let fns = extension_fns()?;
            let (addr_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::Connect, s as isize)?;
                st.write_buf = addr.clone().into_boxed_slice();
                Ok((st.write_buf.as_ptr(), st.ov_ptr()))
            })?;
            let len = addr.len() as i32;
            // SAFETY: the address and OVERLAPPED live in this object's state.
            let ok = _interp.release_gil_during(|| unsafe {
                (fns.connect_ex)(s, addr_ptr, len, std::ptr::null(), 0, std::ptr::null_mut(), ov_ptr)
            });
            let err = if ok != 0 { ERROR_SUCCESS } else { wsa_last_error() };
            finish_write_start(_interp, self_val.0, err)
        }

        #[py_name = "DisconnectEx"]
        fn disconnect_ex(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            flags: PyIndex,
        ) -> Result<Value> {
            let s = handle_from_index(&handle)? as usize;
            let flags = u32_of(&flags, FN_NAME, "flags")?;
            let fns = extension_fns()?;
            let ov_ptr = with_state_mut(self_val.0, |st| {
                st.start(OpType::Disconnect, s as isize)?;
                Ok(st.ov_ptr())
            })?;
            // SAFETY: the OVERLAPPED lives in this object's state.
            let ok = _interp.release_gil_during(|| unsafe { (fns.disconnect_ex)(s, ov_ptr, flags, 0) });
            let err = if ok != 0 { ERROR_SUCCESS } else { wsa_last_error() };
            finish_write_start(_interp, self_val.0, err)
        }

        #[py_name = "TransmitFile"]
        fn transmit_file(
            #[positional_only] self_val: PyValueRef<'_>,
            socket: PyIndex,
            file: PyIndex,
            offset: PyIndex,
            offset_high: PyIndex,
            count_to_write: PyIndex,
            count_per_send: PyIndex,
            flags: PyIndex,
        ) -> Result<Value> {
            let s = handle_from_index(&socket)? as usize;
            let f = handle_from_index(&file)?;
            let offset = u32_of(&offset, FN_NAME, "offset")?;
            let offset_high = u32_of(&offset_high, FN_NAME, "offset_high")?;
            let count = u32_of(&count_to_write, FN_NAME, "count_to_write")?;
            let per_send = u32_of(&count_per_send, FN_NAME, "count_per_send")?;
            let flags = u32_of(&flags, FN_NAME, "flags")?;
            let fns = extension_fns()?;
            let ov_ptr = with_state_mut(self_val.0, |st| {
                st.start(OpType::TransmitFile, s as isize)?;
                st.ov.Anonymous.Anonymous.Offset = offset;
                st.ov.Anonymous.Anonymous.OffsetHigh = offset_high;
                Ok(st.ov_ptr())
            })?;
            // SAFETY: the OVERLAPPED lives in this object's state.
            let ok = _interp.release_gil_during(|| unsafe {
                (fns.transmit_file)(s, as_handle(f), count, per_send, ov_ptr, std::ptr::null(), flags)
            });
            let err = if ok != 0 { ERROR_SUCCESS } else { wsa_last_error() };
            finish_write_start(_interp, self_val.0, err)
        }

        #[py_name = "ConnectNamedPipe"]
        fn connect_named_pipe(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let ov_ptr = with_state_mut(self_val.0, |st| {
                st.start(OpType::ConnectNamedPipe, h)?;
                Ok(st.ov_ptr())
            })?;
            // SAFETY: the OVERLAPPED lives in this object's state.
            let ok = _interp.release_gil_during(|| unsafe { ConnectNamedPipe(as_handle(h), ov_ptr) });
            let err = if ok != 0 { ERROR_SUCCESS } else { last_error() };
            with_state_mut(self_val.0, |st| {
                st.error = err;
                Ok(())
            })?;
            match err {
                ERROR_PIPE_CONNECTED => {
                    with_state_mut(self_val.0, |st| {
                        st.mark_as_completed();
                        Ok(())
                    })?;
                    Ok(Value::bool_(true))
                }
                ERROR_SUCCESS | ERROR_IO_PENDING => Ok(Value::bool_(false)),
                _ => {
                    with_state_mut(self_val.0, |st| {
                        st.ty = OpType::NotStarted;
                        Ok(())
                    })?;
                    Err(ov_error(_interp, err))
                }
            }
        }

        #[py_name = "WSARecvFrom"]
        fn wsa_recv_from(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            size: PyIndex,
            #[default(0_i64.into())] flags: PyIndex,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let size = u32_of(&size, FN_NAME, "size")?;
            let mut flags = u32_of(&flags, FN_NAME, "flags")?;
            let (buf_ptr, addr_ptr, len_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::ReadFrom, h)?;
                st.read_buf = vec![0u8; size.max(1) as usize].into_boxed_slice();
                *st.from_len = SOCKADDR_STORAGE_LEN as i32;
                Ok((
                    st.read_buf.as_mut_ptr(),
                    st.from_addr.as_mut_ptr(),
                    &mut *st.from_len as *mut i32,
                    st.ov_ptr(),
                ))
            })?;
            let mut wsabuf = WsaBuf { len: size, buf: buf_ptr };
            let mut nread = 0u32;
            // SAFETY: buffers, address slots and OVERLAPPED live in this
            // object's state.
            let ret = _interp.release_gil_during(|| unsafe {
                WSARecvFrom(
                    h as usize, &mut wsabuf, 1, &mut nread, &mut flags, addr_ptr, len_ptr, ov_ptr,
                    std::ptr::null(),
                )
            });
            let err = if ret < 0 { wsa_last_error() } else { ERROR_SUCCESS };
            finish_read_start(_interp, self_val.0, err)
        }

        #[py_name = "WSARecvFromInto"]
        fn wsa_recv_from_into(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            buf: PyValue,
            size: PyIndex,
            #[default(0_i64.into())] flags: PyIndex,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let size = u32_of(&size, FN_NAME, "size")?;
            let mut flags = u32_of(&flags, FN_NAME, "flags")?;
            let len = user_buffer_len(&buf.0)?;
            let n = (size as usize).min(len);
            let (buf_ptr, addr_ptr, len_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::ReadFromInto, h)?;
                st.read_buf = vec![0u8; n].into_boxed_slice();
                st.user_buffer = Some(buf.0.clone());
                *st.from_len = SOCKADDR_STORAGE_LEN as i32;
                Ok((
                    st.read_buf.as_mut_ptr(),
                    st.from_addr.as_mut_ptr(),
                    &mut *st.from_len as *mut i32,
                    st.ov_ptr(),
                ))
            })?;
            let mut wsabuf = WsaBuf { len: n as u32, buf: buf_ptr };
            let mut nread = 0u32;
            // SAFETY: buffers, address slots and OVERLAPPED live in this
            // object's state.
            let ret = _interp.release_gil_during(|| unsafe {
                WSARecvFrom(
                    h as usize, &mut wsabuf, 1, &mut nread, &mut flags, addr_ptr, len_ptr, ov_ptr,
                    std::ptr::null(),
                )
            });
            let err = if ret < 0 { wsa_last_error() } else { ERROR_SUCCESS };
            finish_read_start(_interp, self_val.0, err)
        }

        #[py_name = "WSASendTo"]
        fn wsa_send_to(
            #[positional_only] self_val: PyValueRef<'_>,
            handle: PyIndex,
            buf: PyBytesLike<'_>,
            flags: PyIndex,
            address_as_bytes: PyValue,
        ) -> Result<Value> {
            let h = handle_from_index(&handle)?;
            let flags = u32_of(&flags, FN_NAME, "flags")?;
            let addr = parse_address(_interp, &address_as_bytes.0, "WSASendTo")?;
            let data = buf.as_bytes();
            if data.len() > u32::MAX as usize {
                return Err(PyError::named("ValueError", "buffer too large"));
            }
            let len = data.len() as u32;
            let addr_len = addr.len() as i32;
            let (buf_ptr, addr_ptr, ov_ptr) = with_state_mut(self_val.0, |st| {
                st.start(OpType::WriteTo, h)?;
                st.write_buf = data.to_vec().into_boxed_slice();
                st.from_addr[..addr.len()].copy_from_slice(&addr);
                Ok((st.write_buf.as_mut_ptr(), st.from_addr.as_ptr(), st.ov_ptr()))
            })?;
            let mut wsabuf = WsaBuf { len, buf: buf_ptr };
            let mut written = 0u32;
            // SAFETY: buffers, address and OVERLAPPED live in this object's
            // state.
            let ret = _interp.release_gil_during(|| unsafe {
                WSASendTo(
                    h as usize, &mut wsabuf, 1, &mut written, flags, addr_ptr, addr_len, ov_ptr,
                    std::ptr::null(),
                )
            });
            let err = if ret < 0 { wsa_last_error() } else { ERROR_SUCCESS };
            finish_write_start(_interp, self_val.0, err)
        }

        #[getter]
        fn address(#[state] st: &OverlappedState) -> Result<Value> {
            let _ = _interp;
            Ok(handle_to_value(&*st.ov as *const OVERLAPPED as isize))
        }

        #[getter]
        fn error(#[state] st: &OverlappedState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(i64::from(st.error)))
        }

        #[getter]
        fn event(#[state] st: &OverlappedState) -> Result<Value> {
            let _ = _interp;
            Ok(handle_to_value(st.ov.hEvent as isize))
        }

        #[getter]
        fn pending(#[state] st: &OverlappedState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(
                !has_overlapped_io_completed(&st.ov) && st.ty != OpType::NotStarted,
            ))
        }
    }

    #[py_name = "BindLocal"]
    fn bind_local(handle: PyIndex, family: PyIndex) -> Result<Value> {
        let s = handle_from_index(&handle)? as usize;
        let family = family.expect_i64(FN_NAME, "family")?;
        let ret = if family == i64::from(AF_INET) {
            let mut raw = [0u8; SOCKADDR_IN_LEN as usize];
            raw[0..2].copy_from_slice(&(AF_INET as u16).to_le_bytes());
            // SAFETY: a complete `sockaddr_in`.
            unsafe { ws_bind(s, raw.as_ptr(), SOCKADDR_IN_LEN) }
        } else if family == i64::from(AF_INET6) {
            let mut raw = [0u8; SOCKADDR_IN6_LEN as usize];
            raw[0..2].copy_from_slice(&(AF_INET6 as u16).to_le_bytes());
            // SAFETY: a complete `sockaddr_in6`.
            unsafe { ws_bind(s, raw.as_ptr(), SOCKADDR_IN6_LEN) }
        } else {
            return Err(PyError::named(
                "ValueError",
                "expected tuple of length 2 or 4",
            ));
        };
        if ret == SOCKET_ERROR {
            return Err(ov_error(_interp, wsa_last_error()));
        }
        Ok(Value::none())
    }

    #[py_name = "ConnectPipe"]
    fn connect_pipe(address: PyStr<'_>) -> Result<Value> {
        let name = wide(&address.0);
        // SAFETY: NUL-terminated name, default security.
        let h = _interp.release_gil_during(|| unsafe {
            CreateFileW(
                name.as_ptr(),
                0x8000_0000 | 0x4000_0000,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        });
        if h as isize == INVALID_HANDLE {
            return Err(ov_error(_interp, 0));
        }
        Ok(handle_to_value(h as isize))
    }

    #[py_name = "CreateEvent"]
    fn create_event(
        event_attributes: PyValue,
        manual_reset: PyBool,
        initial_state: PyBool,
        name: PyValue,
    ) -> Result<Value> {
        if !event_attributes.0.is_none() {
            return Err(PyError::named(
                "ValueError",
                "EventAttributes must be None",
            ));
        }
        let name_w = if name.0.is_none() {
            None
        } else {
            let Some(s) = name.0.as_str() else {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "CreateEvent() argument 4 must be str or None, not {}",
                        crate::interpreter::value_type_name_str(&name.0)
                    ),
                ));
            };
            Some(wide(s))
        };
        let name_ptr = name_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());
        // SAFETY: optional NUL-terminated name, default security.
        let event = unsafe {
            CreateEventW(
                std::ptr::null(),
                i32::from(manual_reset.0),
                i32::from(initial_state.0),
                name_ptr,
            )
        };
        if event.is_null() {
            return Err(ov_error(_interp, 0));
        }
        Ok(handle_to_value(event as isize))
    }

    #[py_name = "CreateIoCompletionPort"]
    fn create_io_completion_port(
        file_handle: PyIndex,
        existing_completion_port: PyIndex,
        completion_key: PyIndex,
        number_of_concurrent_threads: PyIndex,
    ) -> Result<Value> {
        let file = handle_from_index(&file_handle)?;
        let port = handle_from_index(&existing_completion_port)?;
        let key = handle_from_index(&completion_key)? as usize;
        let threads = u32_of(&number_of_concurrent_threads, FN_NAME, "NumberOfConcurrentThreads")?;
        // SAFETY: plain call on the caller's handles.
        let ret = _interp.release_gil_during(|| unsafe {
            CreateIoCompletionPort(as_handle(file), as_handle(port), key, threads)
        });
        if ret.is_null() {
            return Err(ov_error(_interp, 0));
        }
        Ok(handle_to_value(ret as isize))
    }

    #[py_name = "FormatMessage"]
    fn format_message(error_code: PyIndex) -> Result<Value> {
        let _ = _interp;
        let code = u32_of(&error_code, FN_NAME, "error_code")?;
        let message = format_system_message(code, false)
            .unwrap_or_else(|| format!("unknown error code {code}"));
        Ok(Value::string(message))
    }

    #[py_name = "GetQueuedCompletionStatus"]
    fn get_queued_completion_status_fn(port: PyIndex, msecs: PyIndex) -> Result<Value> {
        let port = handle_from_index(&port)?;
        let ms = u32_of(&msecs, FN_NAME, "msecs")?;
        match get_queued_completion_status(_interp, port, ms) {
            Ok(None) => Ok(Value::none()),
            Ok(Some((err, transferred, key, address))) => Ok(Value::tuple(vec![
                Value::int(i64::from(err)),
                Value::int(i64::from(transferred)),
                handle_to_value(key as isize),
                handle_to_value(address as isize),
            ])),
            Err(err) => Err(ov_error(_interp, err)),
        }
    }

    #[py_name = "PostQueuedCompletionStatus"]
    fn post_queued_completion_status(
        port: PyIndex,
        number_of_bytes: PyIndex,
        completion_key: PyIndex,
        overlapped: PyIndex,
    ) -> Result<Value> {
        let port = handle_from_index(&port)?;
        let bytes = u32_of(&number_of_bytes, FN_NAME, "NumberOfBytes")?;
        let key = handle_from_index(&completion_key)? as usize;
        let address = handle_from_index(&overlapped)? as usize;
        // SAFETY: the packet carries `address` back unchanged; it is never
        // dereferenced by the kernel.
        let ok = _interp.release_gil_during(|| unsafe {
            PostQueuedCompletionStatus(as_handle(port), bytes, key, address as *mut OVERLAPPED)
        });
        if ok == 0 {
            return Err(ov_error(_interp, 0));
        }
        Ok(Value::none())
    }

    #[py_name = "RegisterWaitWithQueue"]
    fn register_wait_with_queue(
        object: PyIndex,
        completion_port: PyIndex,
        overlapped: PyIndex,
        timeout: PyIndex,
    ) -> Result<Value> {
        let object = handle_from_index(&object)?;
        let port = handle_from_index(&completion_port)?;
        let address = handle_from_index(&overlapped)? as usize;
        let ms = u32_of(&timeout, FN_NAME, "Timeout")?;
        let data = Box::into_raw(Box::new(PostCallbackData {
            port,
            overlapped: address,
        }));
        let mut wait: HANDLE = std::ptr::null_mut();
        // SAFETY: `data` is handed to the one-shot callback, which frees it.
        let ok = unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                as_handle(object),
                Some(post_to_queue_callback),
                data.cast(),
                ms,
                WT_EXECUTEINWAITTHREAD | WT_EXECUTEONLYONCE,
            )
        };
        if ok == 0 {
            // SAFETY: the callback was never registered; reclaim `data`.
            drop(unsafe { Box::from_raw(data) });
            return Err(ov_error(_interp, 0));
        }
        Ok(handle_to_value(wait as isize))
    }

    #[py_name = "ResetEvent"]
    fn reset_event(handle: PyIndex) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        // SAFETY: plain call on the caller's event.
        if unsafe { ResetEvent(as_handle(h)) } == 0 {
            return Err(ov_error(_interp, 0));
        }
        Ok(Value::none())
    }

    #[py_name = "SetEvent"]
    fn set_event(handle: PyIndex) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        // SAFETY: plain call on the caller's event.
        if unsafe { SetEvent(as_handle(h)) } == 0 {
            return Err(ov_error(_interp, 0));
        }
        Ok(Value::none())
    }

    #[py_name = "UnregisterWait"]
    fn unregister_wait(wait_handle: PyIndex) -> Result<Value> {
        let h = handle_from_index(&wait_handle)?;
        // SAFETY: plain call on the caller's wait handle.
        let ok = _interp.release_gil_during(|| unsafe { UnregisterWait(as_handle(h)) });
        if ok == 0 {
            return Err(ov_error(_interp, 0));
        }
        Ok(Value::none())
    }

    #[py_name = "UnregisterWaitEx"]
    fn unregister_wait_ex(wait_handle: PyIndex, event: PyIndex) -> Result<Value> {
        let h = handle_from_index(&wait_handle)?;
        let ev = handle_from_index(&event)?;
        // SAFETY: plain call on the caller's handles.
        let ok =
            _interp.release_gil_during(|| unsafe { UnregisterWaitEx(as_handle(h), as_handle(ev)) });
        if ok == 0 {
            return Err(ov_error(_interp, 0));
        }
        Ok(Value::none())
    }

    #[py_name = "WSAConnect"]
    fn wsa_connect(client_handle: PyIndex, address_as_bytes: PyValue) -> Result<Value> {
        let s = handle_from_index(&client_handle)? as usize;
        let addr = parse_address(_interp, &address_as_bytes.0, "WSAConnect")?;
        let len = addr.len() as i32;
        // SAFETY: a complete sockaddr of `len` bytes.
        let ret = _interp.release_gil_during(|| unsafe {
            WSAConnect(
                s,
                addr.as_ptr(),
                len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        });
        if ret == 0 {
            return Ok(Value::none());
        }
        Err(win_error(_interp, wsa_last_error()))
    }
}
