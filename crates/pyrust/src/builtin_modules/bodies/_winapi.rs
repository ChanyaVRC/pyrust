// Native Rust `_winapi` module (Windows-only, issue #3898).
//
// The Win32 primitives that `subprocess`, `multiprocessing` and `asyncio`'s
// Windows event loops build on, matching CPython 3.12.3's
// `Modules/_winapi.c`: handles are plain (unsigned) ints, failures raise
// `OSError` subclasses carrying `winerror`, and `overlapped=True` I/O returns
// an `_winapi.Overlapped` object.

use std::cell::RefCell;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::rc::Rc;

use pyrust_derive::pyrust_module;
use windows_sys::Win32::Foundation::{
    CloseHandle, DUPLICATE_HANDLE_OPTIONS, DuplicateHandle, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING,
    ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_NOT_FOUND, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_CONNECTED, ERROR_SUCCESS, GetLastError, HANDLE, HMODULE,
};
use windows_sys::Win32::Globalization::{GetACP, LCMapStringEx};
use windows_sys::Win32::Storage::FileSystem::{
    COPYFILE2_EXTENDED_PARAMETERS, CopyFile2, CreateDirectoryW, CreateFileW,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, GetFileAttributesW, GetFileType,
    GetFullPathNameW, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING as WIN_OPEN_EXISTING, ReadFile,
    RemoveDirectoryW, WriteFile,
};
use windows_sys::Win32::System::Console::GetStdHandle;
use windows_sys::Win32::System::Diagnostics::Debug::{
    FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS, FormatMessageW,
};
use windows_sys::Win32::System::Environment::NeedCurrentDirectoryForExePathW;
use windows_sys::Win32::System::IO::{
    CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    OpenFileMappingW, UnmapViewOfFile, VirtualQuery,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, CreatePipe, PeekNamedPipe, SetNamedPipeHandleState,
    WaitNamedPipeW,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, KEY_READ, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
    RegGetValueW, RegOpenKeyExW,
};
use windows_sys::Win32::System::SystemInformation::GetVersion;
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, ExitProcess, GetCurrentProcess, GetExitCodeProcess,
    InitializeProcThreadAttributeList, OpenProcess, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROCESS_INFORMATION, STARTUPINFOEXW, STARTUPINFOW, SetEvent, TerminateProcess,
    UpdateProcThreadAttribute, WaitForMultipleObjects, WaitForSingleObject,
};

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    FromValue, OptValueRef, OptionalArg, PyBool, PyBytesLike, PyIndex, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{PyBigInt, Value, ValueKind};

// ── Constants ────────────────────────────────────────────────────────────────

pub(crate) const NULL: i64 = 0;
pub(crate) const INFINITE: u32 = 0xFFFF_FFFF;
/// `INVALID_HANDLE_VALUE` as the raw pointer-sized value.
pub(crate) const INVALID_HANDLE: isize = -1;

const STILL_ACTIVE: u32 = 259;
const WAIT_TIMEOUT: u32 = 258;
const WAIT_ABANDONED_0: u32 = 0x80;
const MAXIMUM_WAIT_OBJECTS: usize = 64;
const STATUS_PENDING: usize = 0x103;
const ERROR_DIRECTORY: u32 = 267;
const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

// ── Handles and Windows errors (shared with `_overlapped` / asyncio) ────────

/// `HANDLE_TO_PYNUM`: a handle as Python's unsigned pointer-sized int.
pub(crate) fn handle_to_value(handle: isize) -> Value {
    let raw = handle as usize as u64;
    match i64::try_from(raw) {
        Ok(small) => Value::int(small),
        Err(_) => Value::bigint(PyBigInt::from(raw)),
    }
}

/// `PyLong_AsVoidPtr`: any int in `[-2**63, 2**64)` as a pointer-sized handle.
pub(crate) fn handle_from_index(index: &PyIndex) -> Result<isize> {
    if let Some(small) = index.as_i64() {
        return Ok(small as isize);
    }
    let big = index.to_bigint();
    if let Some(unsigned) = num_traits::ToPrimitive::to_u64(&big) {
        return Ok(unsigned as usize as isize);
    }
    Err(PyError::named(
        "OverflowError",
        "Python int too large to convert to C unsigned long",
    ))
}

/// A handle argument given as an arbitrary value (`obj.fileno()` results).
pub(crate) fn handle_from_value(interp: &mut Interpreter, value: &Value) -> Result<isize> {
    let index = <PyIndex as FromValue>::try_from_value_with_interp(interp, value, "", "handle")?;
    handle_from_index(&index)
}

pub(crate) fn as_handle(raw: isize) -> HANDLE {
    raw as HANDLE
}

/// `winerror_to_errno()` of CPython's `PC/errmap.h`.
pub(crate) fn winerror_to_errno(winerror: u32) -> i64 {
    let winerror = if winerror & 0xFFFF_0000 == 0x8007_0000 {
        winerror & 0xFFFF
    } else {
        winerror
    };
    if (10000..12000).contains(&winerror) {
        return match winerror {
            10004 | 10009 | 10013 | 10014 | 10022 | 10024 => i64::from(winerror - 10000),
            _ => i64::from(winerror),
        };
    }
    match winerror {
        2 | 3 | 15 | 18 | 53 | 67 | 161 | 206 => 2,
        10 => 7,
        11 | 188..=202 => 8,
        6 | 114 | 130 => 9,
        128 | 129 => 10,
        89 | 164 | 215 => 11,
        7 | 8 | 9 | 1816 => 12,
        5 | 16 | 19..=34 | 35 | 36 | 65 | 82 | 83 | 108 | 132 | 158 | 167 => 13,
        80 | 183 => 17,
        17 => 18,
        267 => 20,
        4 => 24,
        112 => 28,
        109 | 232 => 32,
        145 => 41,
        1113 => 42,
        _ => 22,
    }
}

/// The `OSError` subclass CPython picks for a (Windows) `errno`.
pub(crate) fn errno_exception_class(errno: i64) -> &'static str {
    match errno {
        11 | 10035 | 10036 | 10037 => "BlockingIOError",
        10 => "ChildProcessError",
        32 | 10058 => "BrokenPipeError",
        10053 => "ConnectionAbortedError",
        10061 => "ConnectionRefusedError",
        10054 => "ConnectionResetError",
        17 => "FileExistsError",
        2 => "FileNotFoundError",
        21 => "IsADirectoryError",
        20 => "NotADirectoryError",
        4 => "InterruptedError",
        1 | 13 => "PermissionError",
        3 => "ProcessLookupError",
        10060 => "TimeoutError",
        _ => "OSError",
    }
}

/// The system message for `code`, as `FormatMessageW` gives it, with
/// trailing whitespace stripped and, when `strip_dots`, trailing dots too
/// (`PyErr_SetFromWindowsErr` strips both; `_overlapped.FormatMessage`
/// only whitespace).
pub(crate) fn format_system_message(code: u32, strip_dots: bool) -> Option<String> {
    let mut buf = vec![0u16; 2048];
    // SAFETY: `buf` is a writable buffer of the advertised length; no
    // inserts are expanded.
    let len = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            std::ptr::null(),
            code,
            0x0400,
            buf.as_mut_ptr(),
            buf.len() as u32,
            std::ptr::null(),
        )
    };
    if len == 0 {
        return None;
    }
    let mut end = len as usize;
    while end > 0 {
        let unit = buf[end - 1];
        let is_space = char::from_u32(u32::from(unit)).is_some_and(char::is_whitespace);
        if is_space || unit <= u16::from(b' ') || (strip_dots && unit == u16::from(b'.')) {
            end -= 1;
        } else {
            break;
        }
    }
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// `PyErr_SetFromWindowsErr(code)` (`0`: `GetLastError()`): an `OSError`
/// subclass picked from the mapped errno, with `winerror` set.
pub(crate) fn win_error(interp: &mut Interpreter, code: u32) -> PyError {
    // SAFETY: `GetLastError` only reads the calling thread's error slot.
    let code = if code == 0 {
        unsafe { GetLastError() }
    } else {
        code
    };
    let class_name = errno_exception_class(winerror_to_errno(code));
    win_error_as(interp, code, class_name)
}

/// `PyErr_SetExcFromWindowsErr(cls, code)`: like [`win_error`], but an
/// instance of the given `OSError` subclass.
pub(crate) fn win_error_as(
    interp: &mut Interpreter,
    code: u32,
    class_name: &'static str,
) -> PyError {
    let message =
        format_system_message(code, true).unwrap_or_else(|| format!("Windows Error 0x{code:x}"));
    let errno = winerror_to_errno(code);
    let Some(class) = lookup_exc_class(class_name) else {
        return PyError::named("OSError", message);
    };
    let created = interp.call_function_expanded(
        Value::py_class(class),
        &[
            ExpandedCallArg {
                name: None,
                value: Value::int(errno),
            },
            ExpandedCallArg {
                name: None,
                value: Value::string(message.clone()),
            },
            ExpandedCallArg {
                name: None,
                value: Value::none(),
            },
            ExpandedCallArg {
                name: None,
                value: Value::int(i64::from(code)),
            },
        ],
    );
    match created {
        Ok(exc) => {
            let _ = interp.assign_attr(exc.clone(), "winerror", Value::int(i64::from(code)));
            PyError::raised(exc)
        }
        Err(err) => err,
    }
}

/// `PyErr_SetFromWindowsErr(0)` right after a failed call.
pub(crate) fn last_win_error(interp: &mut Interpreter) -> PyError {
    // SAFETY: reads the calling thread's last-error slot.
    let code = unsafe { GetLastError() };
    win_error(interp, code)
}

/// The calling thread's last Win32 error.
pub(crate) fn last_error() -> u32 {
    // SAFETY: reads the calling thread's last-error slot.
    unsafe { GetLastError() }
}

/// `HasOverlappedIoCompleted()`.
pub(crate) fn has_overlapped_io_completed(ov: &OVERLAPPED) -> bool {
    // SAFETY: `Internal` is written by the kernel with a single store.
    let internal = unsafe { std::ptr::read_volatile(&ov.Internal) };
    internal != STATUS_PENDING
}

/// Stand-in for `_PyOS_SigintEvent()`: a manual-reset event that is never
/// signalled (Ctrl+C reaches PyRust through its own handler).
fn sigint_event() -> isize {
    static EVENT: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    // SAFETY: an unnamed manual-reset event, kept for the process lifetime.
    *EVENT
        .get_or_init(|| unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) as isize })
}

/// A NUL-terminated UTF-16 copy of `s`.
pub(crate) fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn embedded_null_check(s: &str, fn_name: &str) -> Result<()> {
    if s.contains('\0') {
        return Err(PyError::named(
            "ValueError",
            format!("{fn_name}: embedded null character"),
        ));
    }
    Ok(())
}

fn opt_wide(value: &Value, fn_name: &str, what: &str) -> Result<Option<Vec<u16>>> {
    if value.is_none() {
        return Ok(None);
    }
    let Some(s) = value.as_str() else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "{fn_name}() argument '{what}' must be str or None, not {}",
                value_type_name_str(value)
            ),
        ));
    };
    embedded_null_check(s, fn_name)?;
    Ok(Some(wide(s)))
}

fn u32_arg(index: &PyIndex, fn_name: &str, arg: &str) -> Result<u32> {
    let n = index.expect_i64(fn_name, arg)?;
    if let Ok(v) = u32::try_from(n) {
        return Ok(v);
    }
    // CPython's `DWORD` converter wraps negative values.
    if let Ok(v) = i32::try_from(n) {
        return Ok(v as u32);
    }
    Err(PyError::named(
        "OverflowError",
        "Python int too large to convert to C unsigned long",
    ))
}

// ── `_winapi.Overlapped` ─────────────────────────────────────────────────────

/// `OverlappedObject` of `_winapi.c`: an `OVERLAPPED` at a fixed heap
/// address, its event, and the buffer the kernel reads or fills.
pub(crate) struct WinOverlappedState {
    ov: Box<OVERLAPPED>,
    handle: isize,
    pending: bool,
    completed: bool,
    read_buffer: Option<Vec<u8>>,
    /// Kept alive (unread) until the write completes.
    #[allow(dead_code)]
    write_buffer: Option<Vec<u8>>,
}

impl WinOverlappedState {
    fn new(handle: isize) -> std::result::Result<Self, u32> {
        // SAFETY: plain manual-reset event, no name or attributes.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(last_error());
        }
        // SAFETY: `OVERLAPPED` is plain data; all-zero is its initial state.
        let mut ov: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
        ov.hEvent = event;
        Ok(Self {
            ov,
            handle,
            pending: false,
            completed: false,
            read_buffer: None,
            write_buffer: None,
        })
    }

    fn ov_ptr(&mut self) -> *mut OVERLAPPED {
        &mut *self.ov
    }
}

impl Drop for WinOverlappedState {
    fn drop(&mut self) {
        if self.pending {
            let mut bytes = 0u32;
            // SAFETY: `ov` is the live OVERLAPPED of the pending operation.
            let finished = unsafe {
                CancelIoEx(as_handle(self.handle), &*self.ov) != 0
                    && GetOverlappedResult(as_handle(self.handle), &*self.ov, &mut bytes, 1) != 0
            };
            if !finished && !has_overlapped_io_completed(&self.ov) {
                // The kernel may still write: leak the memory it owns
                // rather than risk a crash (as CPython does).
                // SAFETY: closing our own event handle.
                unsafe { CloseHandle(self.ov.hEvent) };
                let ov = std::mem::replace(&mut self.ov, Box::new(unsafe { std::mem::zeroed() }));
                std::mem::forget(ov);
                std::mem::forget(self.read_buffer.take());
                std::mem::forget(self.write_buffer.take());
                return;
            }
        }
        if !self.ov.hEvent.is_null() {
            // SAFETY: the event belongs to this object.
            unsafe { CloseHandle(self.ov.hEvent) };
        }
    }
}

fn new_win_overlapped(interp: &mut Interpreter, handle: isize) -> Result<Value> {
    let state = WinOverlappedState::new(handle).map_err(|code| win_error(interp, code))?;
    let module = interp.load_module("_winapi")?;
    let class = interp.get_attr(&module, "Overlapped")?;
    let ValueKind::PyClass(class_rc) = class.kind() else {
        return Err(PyError::runtime(
            "_winapi.Overlapped is not a class".to_string(),
        ));
    };
    let inst = Value::py_instance(Rc::new(RefCell::new(crate::value::PyInstance {
        class: Rc::clone(class_rc),
        attrs: crate::value::InstanceAttrs::new(),
    })));
    crate::builtin_modules::macros::native_state::set_native_state(&inst, state)?;
    Ok(inst)
}

fn with_win_ov<R>(ov: &Value, f: impl FnOnce(&mut WinOverlappedState) -> Result<R>) -> Result<R> {
    crate::builtin_modules::macros::native_state::with_native_state_mut::<WinOverlappedState, _>(
        ov,
        "Overlapped",
        f,
    )
}

// ── Process / environment helpers ────────────────────────────────────────────

/// `getenvironment()`: the sorted, de-duplicated UTF-16 environment block.
fn environment_block(interp: &mut Interpreter, mapping: &Value) -> Result<Vec<u16>> {
    let keys_fn = interp.get_attr(mapping, "keys")?;
    let keys_val = interp.call_function_expanded(keys_fn, &[])?;
    let keys = interp.collect_iterable(&keys_val)?;
    let mut entries: Vec<(String, String)> = Vec::with_capacity(keys.len());
    for key in keys {
        let value =
            crate::builtin_modules::operator::getitem_value(interp, mapping.clone(), key.clone())?;
        let (Some(k), Some(v)) = (key.as_str(), value.as_str()) else {
            return Err(PyError::named(
                "TypeError",
                "environment can only contain strings",
            ));
        };
        if k.is_empty() || k[1..].contains('=') {
            return Err(PyError::named(
                "ValueError",
                "illegal environment variable name",
            ));
        }
        if k.contains('\0') || v.contains('\0') {
            return Err(PyError::named("ValueError", "embedded null character"));
        }
        entries.push((k.to_string(), v.to_string()));
    }
    // `sort_environment_keys()` / `dedup_environment_keys()`: case-insensitive
    // order, the first of equal names wins.
    entries.sort_by(|a, b| {
        let ka: Vec<u16> = a.0.to_uppercase().encode_utf16().collect();
        let kb: Vec<u16> = b.0.to_uppercase().encode_utf16().collect();
        ka.cmp(&kb)
    });
    entries.dedup_by(|b, a| a.0.to_uppercase() == b.0.to_uppercase());
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in &entries {
        block.extend(k.encode_utf16());
        block.push(u16::from(b'='));
        block.extend(v.encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn getattr_opt(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Option<Value>> {
    match interp.get_attr(obj, name) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.class_name_is("AttributeError") => Ok(None),
        Err(e) => Err(e),
    }
}

fn startup_handle(interp: &mut Interpreter, info: &Value, name: &str) -> Result<HANDLE> {
    match getattr_opt(interp, info, name)? {
        Some(v) if !v.is_none() => Ok(as_handle(handle_from_value(interp, &v)?)),
        _ => Ok(std::ptr::null_mut()),
    }
}

fn startup_u32(interp: &mut Interpreter, info: &Value, name: &str) -> Result<u32> {
    match getattr_opt(interp, info, name)? {
        Some(v) if !v.is_none() => {
            let index = <PyIndex as FromValue>::try_from_value_with_interp(interp, &v, "", name)?;
            u32_arg(&index, "CreateProcess", name)
        }
        _ => Ok(0),
    }
}

/// `lpAttributeList` → the handles of its `handle_list` entry.
fn startup_handle_list(interp: &mut Interpreter, info: &Value) -> Result<Option<Vec<HANDLE>>> {
    let Some(attr_list) = getattr_opt(interp, info, "lpAttributeList")? else {
        return Ok(None);
    };
    if attr_list.is_none() {
        return Ok(None);
    }
    let get = interp.get_attr(&attr_list, "get")?;
    let handle_list = interp.call_function_expanded(
        get,
        &[ExpandedCallArg {
            name: None,
            value: Value::string("handle_list"),
        }],
    )?;
    if handle_list.is_none() {
        return Ok(None);
    }
    let items = interp.collect_iterable(&handle_list)?;
    if items.is_empty() {
        return Ok(None);
    }
    let mut handles = Vec::with_capacity(items.len());
    for item in items {
        handles.push(as_handle(handle_from_value(interp, &item)?));
    }
    Ok(Some(handles))
}

/// Reads the registry's `Content Type` of every `HKEY_CLASSES_ROOT\.ext`.
fn read_mimetypes_registry(interp: &mut Interpreter, on_type_read: &Value) -> Result<()> {
    let mut hkcr: HKEY = std::ptr::null_mut();
    // SAFETY: opening a predefined key for reading.
    let err = unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, std::ptr::null(), 0, KEY_READ, &mut hkcr) };
    if err != ERROR_SUCCESS {
        return Err(win_error(interp, err));
    }
    let content_type = wide("Content Type");
    let mut index = 0u32;
    let result = loop {
        let mut ext = [0u16; 128];
        let mut cch_ext = ext.len() as u32;
        // SAFETY: `ext` is a writable buffer of `cch_ext` units.
        let err = unsafe {
            RegEnumKeyExW(
                hkcr,
                index,
                ext.as_mut_ptr(),
                &mut cch_ext,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        index += 1;
        if err == ERROR_NO_MORE_ITEMS {
            break Ok(());
        }
        if err != ERROR_SUCCESS && err != ERROR_MORE_DATA {
            break Err(win_error(interp, err));
        }
        if err != ERROR_SUCCESS || (cch_ext > 0 && ext[0] != u16::from(b'.')) {
            continue;
        }
        let mut ty = [0u16; 64];
        let mut cb_type = (ty.len() * 2) as u32;
        let mut reg_type = 0u32;
        let mut key_name: Vec<u16> = ext[..cch_ext as usize].to_vec();
        key_name.push(0);
        // SAFETY: `ty` is a writable buffer of `cb_type` bytes.
        let err = unsafe {
            RegGetValueW(
                hkcr,
                key_name.as_ptr(),
                content_type.as_ptr(),
                RRF_RT_REG_SZ,
                &mut reg_type,
                ty.as_mut_ptr().cast(),
                &mut cb_type,
            )
        };
        if err != ERROR_SUCCESS || reg_type != REG_SZ || cb_type == 0 {
            continue;
        }
        let type_len = (cb_type as usize / 2).saturating_sub(1);
        let type_str = String::from_utf16_lossy(&ty[..type_len]);
        let ext_str = String::from_utf16_lossy(&ext[..cch_ext as usize]);
        if let Err(e) = interp.call_function_expanded(
            on_type_read.clone(),
            &[
                ExpandedCallArg {
                    name: None,
                    value: Value::string(type_str),
                },
                ExpandedCallArg {
                    name: None,
                    value: Value::string(ext_str),
                },
            ],
        ) {
            break Err(e);
        }
    };
    // SAFETY: closing the key opened above.
    unsafe { RegCloseKey(hkcr) };
    result
}

/// `CreateJunction(src_path, dst_path)`: a directory junction (mount point
/// reparse point) at `dst_path` pointing at `src_path`.
fn create_junction(interp: &mut Interpreter, src: &str, dst: &str) -> Result<()> {
    let src_w = wide(src);
    // SAFETY: querying the required length first.
    let needed = unsafe {
        GetFullPathNameW(
            src_w.as_ptr(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if needed == 0 {
        return Err(last_win_error(interp));
    }
    let mut full = vec![0u16; needed as usize];
    // SAFETY: `full` holds `needed` units.
    let len = unsafe {
        GetFullPathNameW(
            src_w.as_ptr(),
            needed,
            full.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    if len == 0 {
        return Err(last_win_error(interp));
    }
    full.truncate(len as usize);
    let mut full_z = full.clone();
    full_z.push(0);
    // SAFETY: NUL-terminated path.
    let attrs = unsafe { GetFileAttributesW(full_z.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(last_win_error(interp));
    }
    if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(win_error(interp, ERROR_DIRECTORY));
    }
    let prefix: Vec<u16> = "\\??\\".encode_utf16().collect();
    let mut substitute = prefix;
    substitute.extend_from_slice(&full);
    let sub_bytes = substitute.len() * 2;
    let print_bytes = full.len() * 2;
    // REPARSE_DATA_BUFFER header (8) + MountPointReparseBuffer (8) + names.
    let path_bytes = sub_bytes + 2 + print_bytes + 2;
    let data_len = 8 + path_bytes;
    let mut rdb: Vec<u8> = Vec::with_capacity(8 + data_len);
    rdb.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    rdb.extend_from_slice(&(data_len as u16).to_le_bytes());
    rdb.extend_from_slice(&0u16.to_le_bytes());
    rdb.extend_from_slice(&0u16.to_le_bytes());
    rdb.extend_from_slice(&(sub_bytes as u16).to_le_bytes());
    rdb.extend_from_slice(&((sub_bytes + 2) as u16).to_le_bytes());
    rdb.extend_from_slice(&(print_bytes as u16).to_le_bytes());
    for unit in substitute.iter().chain(std::iter::once(&0)) {
        rdb.extend_from_slice(&unit.to_le_bytes());
    }
    for unit in full.iter().chain(std::iter::once(&0)) {
        rdb.extend_from_slice(&unit.to_le_bytes());
    }
    let dst_w = wide(dst);
    // SAFETY: NUL-terminated path, default security.
    if unsafe { CreateDirectoryW(dst_w.as_ptr(), std::ptr::null()) } == 0 {
        return Err(last_win_error(interp));
    }
    // SAFETY: opening the directory just created as a reparse point.
    let junction = unsafe {
        CreateFileW(
            dst_w.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            WIN_OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if junction as isize == INVALID_HANDLE {
        let err = last_error();
        // SAFETY: removing the directory created above.
        unsafe { RemoveDirectoryW(dst_w.as_ptr()) };
        return Err(win_error(interp, err));
    }
    let mut returned = 0u32;
    // SAFETY: `rdb` is a complete REPARSE_DATA_BUFFER of its length.
    let ok = unsafe {
        DeviceIoControl(
            junction,
            FSCTL_SET_REPARSE_POINT,
            rdb.as_ptr().cast(),
            rdb.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    let err = last_error();
    // SAFETY: closing the handle opened above.
    unsafe { CloseHandle(junction) };
    if ok == 0 {
        // SAFETY: removing the directory created above.
        unsafe { RemoveDirectoryW(dst_w.as_ptr()) };
        return Err(win_error(interp, err));
    }
    Ok(())
}

fn win_overlapped_result(interp: &mut Interpreter, self_val: &Value, wait: bool) -> Result<Value> {
    let (handle, ov_ptr) = with_win_ov(self_val, |st| Ok((st.handle, st.ov_ptr())))?;
    let mut transferred = 0u32;
    let res = interp.release_gil_during(|| {
        // SAFETY: `ov_ptr` stays valid while `self_val` is alive.
        let ok = unsafe {
            GetOverlappedResult(as_handle(handle), ov_ptr, &mut transferred, i32::from(wait))
        };
        if ok != 0 { ERROR_SUCCESS } else { last_error() }
    });
    let failed = with_win_ov(self_val, |st| {
        match res {
            ERROR_SUCCESS | ERROR_MORE_DATA | ERROR_OPERATION_ABORTED => {
                st.completed = true;
                st.pending = false;
            }
            ERROR_IO_INCOMPLETE => {}
            _ => {
                st.pending = false;
                return Ok(true);
            }
        }
        if st.completed
            && let Some(buf) = st.read_buffer.as_mut()
        {
            buf.truncate(transferred as usize);
        }
        Ok(false)
    })?;
    if failed {
        return Err(win_error(interp, res));
    }
    Ok(Value::tuple(vec![
        Value::int(i64::from(transferred)),
        Value::int(i64::from(res)),
    ]))
}

// ── Module ───────────────────────────────────────────────────────────────────

pyrust_module! {
    constants {
        "CREATE_NEW_CONSOLE" => Value::int(0x10),
        "CREATE_NEW_PROCESS_GROUP" => Value::int(0x200),
        "DUPLICATE_SAME_ACCESS" => Value::int(2),
        "DUPLICATE_CLOSE_SOURCE" => Value::int(1),
        "ERROR_ACCESS_DENIED" => Value::int(5),
        "ERROR_ALREADY_EXISTS" => Value::int(183),
        "ERROR_BROKEN_PIPE" => Value::int(109),
        "ERROR_IO_PENDING" => Value::int(997),
        "ERROR_MORE_DATA" => Value::int(234),
        "ERROR_NETNAME_DELETED" => Value::int(64),
        "ERROR_NO_SYSTEM_RESOURCES" => Value::int(1450),
        "ERROR_NO_DATA" => Value::int(232),
        "ERROR_OPERATION_ABORTED" => Value::int(995),
        "ERROR_PIPE_BUSY" => Value::int(231),
        "ERROR_PIPE_CONNECTED" => Value::int(535),
        "ERROR_PRIVILEGE_NOT_HELD" => Value::int(1314),
        "ERROR_SEM_TIMEOUT" => Value::int(121),
        "FILE_FLAG_FIRST_PIPE_INSTANCE" => Value::int(0x0008_0000),
        "FILE_FLAG_OVERLAPPED" => Value::int(0x4000_0000),
        "FILE_GENERIC_READ" => Value::int(1_179_785),
        "FILE_GENERIC_WRITE" => Value::int(1_179_926),
        "FILE_MAP_ALL_ACCESS" => Value::int(983_071),
        "FILE_MAP_COPY" => Value::int(1),
        "FILE_MAP_EXECUTE" => Value::int(32),
        "FILE_MAP_READ" => Value::int(4),
        "FILE_MAP_WRITE" => Value::int(2),
        "GENERIC_READ" => Value::int(i64::from(GENERIC_READ)),
        "GENERIC_WRITE" => Value::int(i64::from(GENERIC_WRITE)),
        "INFINITE" => Value::int(i64::from(INFINITE)),
        "INVALID_HANDLE_VALUE" => handle_to_value(INVALID_HANDLE),
        "MEM_COMMIT" => Value::int(0x1000),
        "MEM_FREE" => Value::int(0x10000),
        "MEM_IMAGE" => Value::int(0x0100_0000),
        "MEM_MAPPED" => Value::int(0x40000),
        "MEM_PRIVATE" => Value::int(0x20000),
        "MEM_RESERVE" => Value::int(0x2000),
        "NMPWAIT_WAIT_FOREVER" => Value::int(i64::from(INFINITE)),
        "OPEN_EXISTING" => Value::int(3),
        "PAGE_EXECUTE" => Value::int(0x10),
        "PAGE_EXECUTE_READ" => Value::int(0x20),
        "PAGE_EXECUTE_READWRITE" => Value::int(0x40),
        "PAGE_EXECUTE_WRITECOPY" => Value::int(0x80),
        "PAGE_GUARD" => Value::int(0x100),
        "PAGE_NOACCESS" => Value::int(1),
        "PAGE_NOCACHE" => Value::int(0x200),
        "PAGE_READONLY" => Value::int(2),
        "PAGE_READWRITE" => Value::int(4),
        "PAGE_WRITECOMBINE" => Value::int(0x400),
        "PAGE_WRITECOPY" => Value::int(8),
        "PIPE_ACCESS_DUPLEX" => Value::int(3),
        "PIPE_ACCESS_INBOUND" => Value::int(1),
        "PIPE_READMODE_MESSAGE" => Value::int(2),
        "PIPE_TYPE_MESSAGE" => Value::int(4),
        "PIPE_UNLIMITED_INSTANCES" => Value::int(255),
        "PIPE_WAIT" => Value::int(0),
        "PROCESS_ALL_ACCESS" => Value::int(0x001F_FFFF),
        "SYNCHRONIZE" => Value::int(0x0010_0000),
        "PROCESS_DUP_HANDLE" => Value::int(0x40),
        "SEC_COMMIT" => Value::int(0x0800_0000),
        "SEC_IMAGE" => Value::int(0x0100_0000),
        "SEC_LARGE_PAGES" => Value::int(0x8000_0000),
        "SEC_NOCACHE" => Value::int(0x1000_0000),
        "SEC_RESERVE" => Value::int(0x0400_0000),
        "SEC_WRITECOMBINE" => Value::int(0x4000_0000),
        "STARTF_USESHOWWINDOW" => Value::int(1),
        "STARTF_USESTDHANDLES" => Value::int(0x100),
        "STD_INPUT_HANDLE" => Value::int(4_294_967_286),
        "STD_OUTPUT_HANDLE" => Value::int(4_294_967_285),
        "STD_ERROR_HANDLE" => Value::int(4_294_967_284),
        "STILL_ACTIVE" => Value::int(i64::from(STILL_ACTIVE)),
        "SW_HIDE" => Value::int(0),
        "WAIT_OBJECT_0" => Value::int(0),
        "WAIT_ABANDONED_0" => Value::int(i64::from(WAIT_ABANDONED_0)),
        "WAIT_TIMEOUT" => Value::int(i64::from(WAIT_TIMEOUT)),
        "ABOVE_NORMAL_PRIORITY_CLASS" => Value::int(0x8000),
        "BELOW_NORMAL_PRIORITY_CLASS" => Value::int(0x4000),
        "HIGH_PRIORITY_CLASS" => Value::int(0x80),
        "IDLE_PRIORITY_CLASS" => Value::int(0x40),
        "NORMAL_PRIORITY_CLASS" => Value::int(0x20),
        "REALTIME_PRIORITY_CLASS" => Value::int(0x100),
        "CREATE_NO_WINDOW" => Value::int(0x0800_0000),
        "DETACHED_PROCESS" => Value::int(8),
        "CREATE_DEFAULT_ERROR_MODE" => Value::int(0x0400_0000),
        "CREATE_BREAKAWAY_FROM_JOB" => Value::int(0x0100_0000),
        "FILE_TYPE_UNKNOWN" => Value::int(0),
        "FILE_TYPE_DISK" => Value::int(1),
        "FILE_TYPE_CHAR" => Value::int(2),
        "FILE_TYPE_PIPE" => Value::int(3),
        "FILE_TYPE_REMOTE" => Value::int(0x8000),
        "LOCALE_NAME_INVARIANT" => Value::string(""),
        "LOCALE_NAME_MAX_LENGTH" => Value::int(85),
        "LOCALE_NAME_SYSTEM_DEFAULT" => Value::string("!x-sys-default-locale"),
        "LOCALE_NAME_USER_DEFAULT" => Value::none(),
        "LCMAP_FULLWIDTH" => Value::int(0x0080_0000),
        "LCMAP_HALFWIDTH" => Value::int(0x0040_0000),
        "LCMAP_HIRAGANA" => Value::int(0x0010_0000),
        "LCMAP_KATAKANA" => Value::int(0x0020_0000),
        "LCMAP_LINGUISTIC_CASING" => Value::int(0x0100_0000),
        "LCMAP_LOWERCASE" => Value::int(0x100),
        "LCMAP_SIMPLIFIED_CHINESE" => Value::int(0x0200_0000),
        "LCMAP_TITLECASE" => Value::int(0x300),
        "LCMAP_TRADITIONAL_CHINESE" => Value::int(0x0400_0000),
        "LCMAP_UPPERCASE" => Value::int(0x200),
        "COPY_FILE_ALLOW_DECRYPTED_DESTINATION" => Value::int(8),
        "COPY_FILE_COPY_SYMLINK" => Value::int(0x800),
        "COPY_FILE_FAIL_IF_EXISTS" => Value::int(1),
        "COPY_FILE_NO_BUFFERING" => Value::int(0x1000),
        "COPY_FILE_NO_OFFLOAD" => Value::int(0x40000),
        "COPY_FILE_OPEN_SOURCE_FOR_WRITE" => Value::int(4),
        "COPY_FILE_RESTARTABLE" => Value::int(2),
        "COPY_FILE_REQUEST_SECURITY_PRIVILEGES" => Value::int(0x2000),
        "COPY_FILE_RESUME_FROM_PAUSE" => Value::int(0x4000),
        "COPY_FILE_REQUEST_COMPRESSED_TRAFFIC" => Value::int(0x1000_0000),
        "COPYFILE2_CALLBACK_CHUNK_STARTED" => Value::int(1),
        "COPYFILE2_CALLBACK_CHUNK_FINISHED" => Value::int(2),
        "COPYFILE2_CALLBACK_STREAM_STARTED" => Value::int(3),
        "COPYFILE2_CALLBACK_STREAM_FINISHED" => Value::int(4),
        "COPYFILE2_CALLBACK_POLL_CONTINUE" => Value::int(5),
        "COPYFILE2_CALLBACK_ERROR" => Value::int(6),
        "COPYFILE2_PROGRESS_CONTINUE" => Value::int(0),
        "COPYFILE2_PROGRESS_CANCEL" => Value::int(1),
        "COPYFILE2_PROGRESS_STOP" => Value::int(2),
        "COPYFILE2_PROGRESS_QUIET" => Value::int(3),
        "COPYFILE2_PROGRESS_PAUSE" => Value::int(4),
        "NULL" => Value::int(NULL),
    }

    #[native_state(WinOverlappedState)]
    class Overlapped {
        constants {
            "__doc__" => Value::string("OVERLAPPED structure wrapper"),
        }

        fn __new__(
            #[positional_only] _cls: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "cannot create '_winapi.Overlapped' instances",
            ))
        }

        #[py_name = "GetOverlappedResult"]
        fn get_overlapped_result(
            #[positional_only] self_val: PyValueRef<'_>,
            wait: PyBool,
        ) -> Result<Value> {
            win_overlapped_result(_interp, self_val.0, wait.0)
        }

        fn getbuffer(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            let (completed, buf) = with_state(self_val.0, |st| {
                Ok((st.completed, st.read_buffer.clone()))
            })?;
            if !completed {
                return Err(PyError::named(
                    "ValueError",
                    "can't get read buffer before GetOverlappedResult() signals the operation completed",
                ));
            }
            Ok(buf.map_or_else(Value::none, Value::bytes))
        }

        fn cancel(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let failed = with_state_mut(self_val.0, |st| {
                let mut failed = None;
                if st.pending {
                    let ov = st.ov_ptr();
                    // SAFETY: `ov` belongs to the pending operation.
                    let ok = unsafe { CancelIoEx(as_handle(st.handle), ov) };
                    if ok == 0 {
                        let err = last_error();
                        if err != ERROR_NOT_FOUND {
                            failed = Some(err);
                        }
                    }
                }
                st.pending = false;
                Ok(failed)
            })?;
            if let Some(code) = failed {
                return Err(win_error(_interp, code));
            }
            Ok(Value::none())
        }

        #[getter]
        fn event(#[state] st: &WinOverlappedState) -> Result<Value> {
            let _ = _interp;
            Ok(handle_to_value(st.ov.hEvent as isize))
        }
    }

    #[py_name = "CloseHandle"]
    fn close_handle(handle: PyIndex) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        // SAFETY: closing a caller-owned handle.
        let ok = _interp.release_gil_during(|| unsafe { CloseHandle(as_handle(h)) });
        if ok == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::none())
    }

    #[py_name = "ConnectNamedPipe"]
    fn connect_named_pipe(
        handle: PyIndex,
        #[default(false.into())] overlapped: PyBool,
    ) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        if overlapped.0 {
            let ov = new_win_overlapped(_interp, h)?;
            let (ov_ptr, event) = with_win_ov(&ov, |st| Ok((st.ov_ptr(), st.ov.hEvent)))?;
            // SAFETY: `ov_ptr` stays valid for the lifetime of `ov`.
            let ok = unsafe { ConnectNamedPipe(as_handle(h), ov_ptr) };
            let err = if ok != 0 { ERROR_SUCCESS } else { last_error() };
            if err == ERROR_IO_PENDING {
                with_win_ov(&ov, |st| {
                    st.pending = true;
                    Ok(())
                })?;
            } else if err == ERROR_PIPE_CONNECTED {
                // SAFETY: signalling our own event.
                unsafe { SetEvent(event) };
            } else {
                return Err(win_error(_interp, err));
            }
            return Ok(ov);
        }
        // SAFETY: a synchronous connect on the caller's pipe.
        let ok = _interp.release_gil_during(|| unsafe {
            ConnectNamedPipe(as_handle(h), std::ptr::null_mut())
        });
        if ok == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::none())
    }

    #[py_name = "CreateFile"]
    fn create_file(
        file_name: PyStr<'_>,
        desired_access: PyIndex,
        share_mode: PyIndex,
        _security_attributes: PyValue,
        creation_disposition: PyIndex,
        flags_and_attributes: PyIndex,
        template_file: PyIndex,
    ) -> Result<Value> {
        embedded_null_check(&file_name.0, "CreateFile")?;
        let name = wide(&file_name.0);
        let access = u32_arg(&desired_access, FN_NAME, "desired_access")?;
        let share = u32_arg(&share_mode, FN_NAME, "share_mode")?;
        let disposition = u32_arg(&creation_disposition, FN_NAME, "creation_disposition")?;
        let flags = u32_arg(&flags_and_attributes, FN_NAME, "flags_and_attributes")?;
        let template = handle_from_index(&template_file)?;
        // SAFETY: NUL-terminated name; the template handle is the caller's.
        let h = _interp.release_gil_during(|| unsafe {
            CreateFileW(
                name.as_ptr(),
                access,
                share,
                std::ptr::null(),
                disposition,
                flags,
                as_handle(template),
            )
        });
        if h as isize == INVALID_HANDLE {
            return Err(last_win_error(_interp));
        }
        Ok(handle_to_value(h as isize))
    }

    #[py_name = "CreateFileMapping"]
    fn create_file_mapping(
        file_handle: PyIndex,
        _security_attributes: PyValue,
        protect: PyIndex,
        max_size_high: PyIndex,
        max_size_low: PyIndex,
        name: PyStr<'_>,
    ) -> Result<Value> {
        let fh = handle_from_index(&file_handle)?;
        let protect = u32_arg(&protect, FN_NAME, "protect")?;
        let high = u32_arg(&max_size_high, FN_NAME, "max_size_high")?;
        let low = u32_arg(&max_size_low, FN_NAME, "max_size_low")?;
        embedded_null_check(&name.0, "CreateFileMapping")?;
        let name_w = (!name.0.is_empty()).then(|| wide(&name.0));
        let name_ptr = name_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());
        // SAFETY: optional NUL-terminated name, default security.
        let h = unsafe {
            CreateFileMappingW(as_handle(fh), std::ptr::null(), protect, high, low, name_ptr)
        };
        if h.is_null() {
            return Err(last_win_error(_interp));
        }
        Ok(handle_to_value(h as isize))
    }

    #[py_name = "CreateJunction"]
    fn create_junction_fn(src_path: PyStr<'_>, dst_path: PyStr<'_>) -> Result<Value> {
        embedded_null_check(&src_path.0, "CreateJunction")?;
        embedded_null_check(&dst_path.0, "CreateJunction")?;
        create_junction(_interp, &src_path.0, &dst_path.0)?;
        Ok(Value::none())
    }

    #[py_name = "CreateNamedPipe"]
    fn create_named_pipe(
        name: PyStr<'_>,
        open_mode: PyIndex,
        pipe_mode: PyIndex,
        max_instances: PyIndex,
        out_buffer_size: PyIndex,
        in_buffer_size: PyIndex,
        default_timeout: PyIndex,
        _security_attributes: PyValue,
    ) -> Result<Value> {
        embedded_null_check(&name.0, "CreateNamedPipe")?;
        let name_w = wide(&name.0);
        let open_mode = u32_arg(&open_mode, FN_NAME, "open_mode")?;
        let pipe_mode = u32_arg(&pipe_mode, FN_NAME, "pipe_mode")?;
        let max_instances = u32_arg(&max_instances, FN_NAME, "max_instances")?;
        let out_size = u32_arg(&out_buffer_size, FN_NAME, "out_buffer_size")?;
        let in_size = u32_arg(&in_buffer_size, FN_NAME, "in_buffer_size")?;
        let timeout = u32_arg(&default_timeout, FN_NAME, "default_timeout")?;
        // SAFETY: NUL-terminated name, default security.
        let h = _interp.release_gil_during(|| unsafe {
            CreateNamedPipeW(
                name_w.as_ptr(),
                open_mode,
                pipe_mode,
                max_instances,
                out_size,
                in_size,
                timeout,
                std::ptr::null(),
            )
        });
        if h as isize == INVALID_HANDLE {
            return Err(last_win_error(_interp));
        }
        Ok(handle_to_value(h as isize))
    }

    #[py_name = "CreatePipe"]
    fn create_pipe(_pipe_attrs: PyValue, size: PyIndex) -> Result<Value> {
        let size = u32_arg(&size, FN_NAME, "size")?;
        let mut read: HANDLE = std::ptr::null_mut();
        let mut write: HANDLE = std::ptr::null_mut();
        // SAFETY: both out-pointers are valid locals.
        let ok = _interp.release_gil_during(|| unsafe {
            CreatePipe(&mut read, &mut write, std::ptr::null(), size)
        });
        if ok == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::tuple(vec![
            handle_to_value(read as isize),
            handle_to_value(write as isize),
        ]))
    }

    #[py_name = "CreateProcess"]
    fn create_process(
        application_name: PyValue,
        command_line: PyValue,
        _proc_attrs: PyValue,
        _thread_attrs: PyValue,
        inherit_handles: PyBool,
        creation_flags: PyIndex,
        env_mapping: PyValue,
        current_directory: PyValue,
        startup_info: PyValue,
    ) -> Result<Value> {
        let app = opt_wide(&application_name.0, "CreateProcess", "application_name")?;
        let mut cmd = opt_wide(&command_line.0, "CreateProcess", "command_line")?;
        let cwd = opt_wide(&current_directory.0, "CreateProcess", "current_directory")?;
        let mut flags = u32_arg(&creation_flags, FN_NAME, "creation_flags")?;
        let env = if env_mapping.0.is_none() {
            None
        } else {
            flags |= CREATE_UNICODE_ENVIRONMENT;
            Some(environment_block(_interp, &env_mapping.0)?)
        };
        let info = &startup_info.0;
        // SAFETY: plain data, initialised below.
        let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = startup_u32(_interp, info, "dwFlags")?;
        si.StartupInfo.wShowWindow = startup_u32(_interp, info, "wShowWindow")? as u16;
        si.StartupInfo.hStdInput = startup_handle(_interp, info, "hStdInput")?;
        si.StartupInfo.hStdOutput = startup_handle(_interp, info, "hStdOutput")?;
        si.StartupInfo.hStdError = startup_handle(_interp, info, "hStdError")?;
        let handle_list = startup_handle_list(_interp, info)?;
        let mut attr_buf: Vec<u8> = Vec::new();
        if let Some(list) = handle_list.as_ref() {
            let mut size = 0usize;
            // SAFETY: size query with a null list.
            unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
            attr_buf = vec![0u8; size.max(1)];
            let attr_list = attr_buf.as_mut_ptr().cast();
            // SAFETY: `attr_buf` holds `size` bytes.
            if unsafe { InitializeProcThreadAttributeList(attr_list, 1, 0, &mut size) } == 0 {
                return Err(last_win_error(_interp));
            }
            // SAFETY: `list` outlives the attribute list (both locals).
            let ok = unsafe {
                UpdateProcThreadAttribute(
                    attr_list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    list.as_ptr().cast(),
                    std::mem::size_of_val(list.as_slice()),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            if ok == 0 {
                let err = last_error();
                // SAFETY: deleting the list initialised above.
                unsafe { DeleteProcThreadAttributeList(attr_list) };
                return Err(win_error(_interp, err));
            }
            si.lpAttributeList = attr_list;
            flags |= EXTENDED_STARTUPINFO_PRESENT;
        }
        // SAFETY: plain data out-parameter.
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let app_ptr = app.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());
        let cmd_ptr = cmd.as_mut().map_or(std::ptr::null_mut(), |w| w.as_mut_ptr());
        let env_ptr = env.as_ref().map_or(std::ptr::null(), |w| w.as_ptr().cast());
        let cwd_ptr = cwd.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());
        let si_ptr: *const STARTUPINFOW = &si.StartupInfo;
        let inherit = i32::from(inherit_handles.0);
        // SAFETY: every pointer refers to a live local buffer.
        let ok = _interp.release_gil_during(|| unsafe {
            CreateProcessW(
                app_ptr,
                cmd_ptr,
                std::ptr::null(),
                std::ptr::null(),
                inherit,
                flags,
                env_ptr,
                cwd_ptr,
                si_ptr,
                &mut pi,
            )
        });
        let err = last_error();
        if !attr_buf.is_empty() {
            // SAFETY: deleting the list initialised above.
            unsafe { DeleteProcThreadAttributeList(attr_buf.as_mut_ptr().cast()) };
        }
        if ok == 0 {
            return Err(win_error(_interp, err));
        }
        Ok(Value::tuple(vec![
            handle_to_value(pi.hProcess as isize),
            handle_to_value(pi.hThread as isize),
            Value::int(i64::from(pi.dwProcessId)),
            Value::int(i64::from(pi.dwThreadId)),
        ]))
    }

    #[py_name = "DuplicateHandle"]
    fn duplicate_handle(
        source_process_handle: PyIndex,
        source_handle: PyIndex,
        target_process_handle: PyIndex,
        desired_access: PyIndex,
        inherit_handle: PyBool,
        #[default(0_i64.into())] options: PyIndex,
    ) -> Result<Value> {
        let sp = handle_from_index(&source_process_handle)?;
        let sh = handle_from_index(&source_handle)?;
        let tp = handle_from_index(&target_process_handle)?;
        let access = u32_arg(&desired_access, FN_NAME, "desired_access")?;
        let options: DUPLICATE_HANDLE_OPTIONS = u32_arg(&options, FN_NAME, "options")?;
        let mut target: HANDLE = std::ptr::null_mut();
        // SAFETY: handles are the caller's; `target` is a valid out-pointer.
        let ok = _interp.release_gil_during(|| unsafe {
            DuplicateHandle(
                as_handle(sp),
                as_handle(sh),
                as_handle(tp),
                &mut target,
                access,
                i32::from(inherit_handle.0),
                options,
            )
        });
        if ok == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(handle_to_value(target as isize))
    }

    #[py_name = "ExitProcess"]
    fn exit_process(exit_code: PyIndex) -> Result<Value> {
        let _ = _interp;
        let code = u32_arg(&exit_code, FN_NAME, "ExitCode")?;
        // SAFETY: terminates the process; never returns.
        unsafe { ExitProcess(code) }
    }

    #[py_name = "GetCurrentProcess"]
    fn get_current_process() -> Result<Value> {
        let _ = _interp;
        // SAFETY: returns the constant pseudo-handle.
        Ok(handle_to_value(unsafe { GetCurrentProcess() } as isize))
    }

    #[py_name = "GetExitCodeProcess"]
    fn get_exit_code_process(process: PyIndex) -> Result<Value> {
        let h = handle_from_index(&process)?;
        let mut code = 0u32;
        // SAFETY: `code` is a valid out-pointer.
        if unsafe { GetExitCodeProcess(as_handle(h), &mut code) } == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::int(i64::from(code)))
    }

    #[py_name = "GetLastError"]
    fn get_last_error() -> Result<Value> {
        let _ = _interp;
        Ok(Value::int(i64::from(last_error())))
    }

    #[py_name = "GetModuleFileName"]
    fn get_module_file_name(module_handle: PyIndex) -> Result<Value> {
        let h = handle_from_index(&module_handle)?;
        let mut buf = vec![0u16; 32768];
        // SAFETY: `buf` holds `buf.len()` units.
        let len = unsafe { GetModuleFileNameW(h as HMODULE, buf.as_mut_ptr(), buf.len() as u32) };
        if len == 0 {
            return Err(last_win_error(_interp));
        }
        let path = OsString::from_wide(&buf[..len as usize]);
        Ok(Value::string(path.to_string_lossy()))
    }

    #[py_name = "GetStdHandle"]
    fn get_std_handle(std_handle: PyIndex) -> Result<Value> {
        let which = u32_arg(&std_handle, FN_NAME, "std_handle")?;
        // SAFETY: plain query of a standard handle slot.
        let h = unsafe { GetStdHandle(which) };
        if h as isize == INVALID_HANDLE {
            return Err(last_win_error(_interp));
        }
        if h.is_null() {
            return Ok(Value::none());
        }
        Ok(handle_to_value(h as isize))
    }

    #[py_name = "GetVersion"]
    fn get_version() -> Result<Value> {
        let _ = _interp;
        // SAFETY: plain query.
        Ok(Value::int(i64::from(unsafe { GetVersion() })))
    }

    #[py_name = "MapViewOfFile"]
    fn map_view_of_file(
        file_map: PyIndex,
        desired_access: PyIndex,
        file_offset_high: PyIndex,
        file_offset_low: PyIndex,
        number_bytes: PyIndex,
    ) -> Result<Value> {
        let h = handle_from_index(&file_map)?;
        let access = u32_arg(&desired_access, FN_NAME, "desired_access")?;
        let high = u32_arg(&file_offset_high, FN_NAME, "file_offset_high")?;
        let low = u32_arg(&file_offset_low, FN_NAME, "file_offset_low")?;
        let size = number_bytes.expect_i64(FN_NAME, "number_bytes")? as usize;
        // SAFETY: maps the caller's mapping object.
        let view = unsafe { MapViewOfFile(as_handle(h), access, high, low, size) };
        if view.Value.is_null() {
            return Err(last_win_error(_interp));
        }
        Ok(handle_to_value(view.Value as isize))
    }

    #[py_name = "OpenFileMapping"]
    fn open_file_mapping(
        desired_access: PyIndex,
        inherit_handle: PyBool,
        name: PyStr<'_>,
    ) -> Result<Value> {
        let access = u32_arg(&desired_access, FN_NAME, "desired_access")?;
        embedded_null_check(&name.0, "OpenFileMapping")?;
        let name_w = wide(&name.0);
        // SAFETY: NUL-terminated name.
        let h = unsafe { OpenFileMappingW(access, i32::from(inherit_handle.0), name_w.as_ptr()) };
        if h.is_null() {
            return Err(last_win_error(_interp));
        }
        Ok(handle_to_value(h as isize))
    }

    #[py_name = "OpenProcess"]
    fn open_process(
        desired_access: PyIndex,
        inherit_handle: PyBool,
        process_id: PyIndex,
    ) -> Result<Value> {
        let access = u32_arg(&desired_access, FN_NAME, "desired_access")?;
        let pid = u32_arg(&process_id, FN_NAME, "process_id")?;
        // SAFETY: plain call.
        let h = unsafe { OpenProcess(access, i32::from(inherit_handle.0), pid) };
        if h.is_null() {
            return Err(last_win_error(_interp));
        }
        Ok(handle_to_value(h as isize))
    }

    #[py_name = "PeekNamedPipe"]
    fn peek_named_pipe(handle: PyIndex, #[default(0_i64.into())] size: PyIndex) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        let size = size.expect_i64(FN_NAME, "size")?;
        if size < 0 {
            return Err(PyError::named("ValueError", "negative size"));
        }
        let mut navail = 0u32;
        let mut nleft = 0u32;
        if size > 0 {
            let mut buf = vec![0u8; size as usize];
            let mut nread = 0u32;
            // SAFETY: `buf` holds `size` bytes.
            let ok = _interp.release_gil_during(|| unsafe {
                PeekNamedPipe(
                    as_handle(h),
                    buf.as_mut_ptr().cast(),
                    size as u32,
                    &mut nread,
                    &mut navail,
                    &mut nleft,
                )
            });
            if ok == 0 {
                return Err(last_win_error(_interp));
            }
            buf.truncate(nread as usize);
            return Ok(Value::tuple(vec![
                Value::bytes(buf),
                Value::int(i64::from(navail)),
                Value::int(i64::from(nleft)),
            ]));
        }
        // SAFETY: counts-only peek.
        let ok = _interp.release_gil_during(|| unsafe {
            PeekNamedPipe(
                as_handle(h),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut navail,
                &mut nleft,
            )
        });
        if ok == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::tuple(vec![
            Value::int(i64::from(navail)),
            Value::int(i64::from(nleft)),
        ]))
    }

    #[py_name = "LCMapStringEx"]
    fn lc_map_string_ex(locale: PyStr<'_>, flags: PyIndex, src: PyStr<'_>) -> Result<Value> {
        let flags = u32_arg(&flags, FN_NAME, "flags")?;
        embedded_null_check(&locale.0, "LCMapStringEx")?;
        let locale_w = wide(&locale.0);
        let src_w: Vec<u16> = src.0.encode_utf16().collect();
        if src_w.is_empty() {
            return Ok(Value::string(""));
        }
        // SAFETY: size query.
        let needed = unsafe {
            LCMapStringEx(
                locale_w.as_ptr(),
                flags,
                src_w.as_ptr(),
                src_w.len() as i32,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
        if needed <= 0 {
            return Err(last_win_error(_interp));
        }
        let mut dest = vec![0u16; needed as usize];
        // SAFETY: `dest` holds `needed` units.
        let written = unsafe {
            LCMapStringEx(
                locale_w.as_ptr(),
                flags,
                src_w.as_ptr(),
                src_w.len() as i32,
                dest.as_mut_ptr(),
                needed,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
        if written <= 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::string(String::from_utf16_lossy(
            &dest[..written as usize],
        )))
    }

    #[py_name = "ReadFile"]
    fn read_file(
        handle: PyIndex,
        size: PyIndex,
        #[default(false.into())] overlapped: PyBool,
    ) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        let size = u32_arg(&size, FN_NAME, "size")?;
        if overlapped.0 {
            let ov = new_win_overlapped(_interp, h)?;
            let (ov_ptr, buf_ptr) = with_win_ov(&ov, |st| {
                st.read_buffer = Some(vec![0u8; size as usize]);
                let buf_ptr = st.read_buffer.as_mut().map_or(std::ptr::null_mut(), |b| b.as_mut_ptr());
                Ok((st.ov_ptr(), buf_ptr))
            })?;
            let mut nread = 0u32;
            // SAFETY: the buffer and OVERLAPPED live in `ov`'s state.
            let ok = _interp.release_gil_during(|| unsafe {
                ReadFile(as_handle(h), buf_ptr, size, &mut nread, ov_ptr)
            });
            let err = if ok != 0 { 0 } else { last_error() };
            if ok == 0 {
                if err == ERROR_IO_PENDING {
                    with_win_ov(&ov, |st| {
                        st.pending = true;
                        Ok(())
                    })?;
                } else if err != ERROR_MORE_DATA {
                    return Err(win_error(_interp, err));
                }
            }
            return Ok(Value::tuple(vec![ov, Value::int(i64::from(err))]));
        }
        let mut buf = vec![0u8; size as usize];
        let mut nread = 0u32;
        let buf_ptr = buf.as_mut_ptr();
        // SAFETY: `buf` holds `size` bytes.
        let ok = _interp.release_gil_during(|| unsafe {
            ReadFile(as_handle(h), buf_ptr, size, &mut nread, std::ptr::null_mut())
        });
        let err = if ok != 0 { 0 } else { last_error() };
        if ok == 0 && err != ERROR_MORE_DATA {
            return Err(win_error(_interp, err));
        }
        buf.truncate(nread as usize);
        Ok(Value::tuple(vec![Value::bytes(buf), Value::int(i64::from(err))]))
    }

    #[py_name = "SetNamedPipeHandleState"]
    fn set_named_pipe_handle_state(
        named_pipe: PyIndex,
        mode: PyValue,
        max_collection_count: PyValue,
        collect_data_timeout: PyValue,
    ) -> Result<Value> {
        let h = handle_from_index(&named_pipe)?;
        let mut values = [0u32; 3];
        let mut present = [false; 3];
        for (i, v) in [&mode.0, &max_collection_count.0, &collect_data_timeout.0]
            .into_iter()
            .enumerate()
        {
            if !v.is_none() {
                let index = <PyIndex as FromValue>::try_from_value_with_interp(_interp, v, FN_NAME, "mode")?;
                values[i] = u32_arg(&index, FN_NAME, "mode")?;
                present[i] = true;
            }
        }
        let ptr = |i: usize| -> *const u32 {
            if present[i] { &values[i] } else { std::ptr::null() }
        };
        // SAFETY: each pointer is null or a valid local.
        let ok = unsafe { SetNamedPipeHandleState(as_handle(h), ptr(0), ptr(1), ptr(2)) };
        if ok == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::none())
    }

    #[py_name = "TerminateProcess"]
    fn terminate_process(handle: PyIndex, exit_code: PyIndex) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        let code = u32_arg(&exit_code, FN_NAME, "exit_code")?;
        // SAFETY: plain call on the caller's process handle.
        if unsafe { TerminateProcess(as_handle(h), code) } == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::none())
    }

    #[py_name = "UnmapViewOfFile"]
    fn unmap_view_of_file(address: PyIndex) -> Result<Value> {
        let addr = handle_from_index(&address)?;
        let view = MEMORY_MAPPED_VIEW_ADDRESS {
            Value: addr as *mut core::ffi::c_void,
        };
        // SAFETY: unmapping the caller's view.
        if unsafe { UnmapViewOfFile(view) } == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::none())
    }

    #[py_name = "VirtualQuerySize"]
    fn virtual_query_size(address: PyIndex) -> Result<Value> {
        let addr = handle_from_index(&address)?;
        // SAFETY: plain data out-parameter.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is a valid out-parameter of the given size.
        let n = unsafe {
            VirtualQuery(
                addr as *const core::ffi::c_void,
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if n == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::int(info.RegionSize as i64))
    }

    #[py_name = "WaitNamedPipe"]
    fn wait_named_pipe(name: PyStr<'_>, timeout: PyIndex) -> Result<Value> {
        embedded_null_check(&name.0, "WaitNamedPipe")?;
        let name_w = wide(&name.0);
        let timeout = u32_arg(&timeout, FN_NAME, "timeout")?;
        // SAFETY: NUL-terminated name.
        let ok = _interp.release_gil_during(|| unsafe { WaitNamedPipeW(name_w.as_ptr(), timeout) });
        if ok == 0 {
            return Err(last_win_error(_interp));
        }
        Ok(Value::none())
    }

    #[py_name = "WaitForMultipleObjects"]
    fn wait_for_multiple_objects(
        handle_seq: PyValue,
        wait_flag: PyBool,
        #[default((INFINITE as i64).into())] milliseconds: PyIndex,
    ) -> Result<Value> {
        let items = _interp.collect_iterable(&handle_seq.0).map_err(|_| {
            PyError::named("TypeError", "sequence type expected")
        })?;
        if items.len() > MAXIMUM_WAIT_OBJECTS - 1 {
            return Err(PyError::named(
                "ValueError",
                format!("need at most {} handles", MAXIMUM_WAIT_OBJECTS - 1),
            ));
        }
        let mut handles: Vec<isize> = Vec::with_capacity(items.len());
        for item in &items {
            handles.push(handle_from_value(_interp, item)?);
        }
        let ms = u32_arg(&milliseconds, FN_NAME, "milliseconds")?;
        let wait_all = i32::from(wait_flag.0);
        let mut raw: Vec<HANDLE> = handles.iter().map(|&h| as_handle(h)).collect();
        // CPython also waits on its SIGINT event when `wait_flag` is false,
        // so an empty sequence still waits (and times out) instead of failing.
        if !wait_flag.0 {
            raw.push(as_handle(sigint_event()));
        }
        // SAFETY: `raw` holds `raw.len()` handles.
        let result = _interp.release_gil_during(|| unsafe {
            WaitForMultipleObjects(raw.len() as u32, raw.as_ptr(), wait_all, ms)
        });
        if result == 0xFFFF_FFFF {
            return Err(last_win_error(_interp));
        }
        Ok(Value::int(i64::from(result)))
    }

    #[py_name = "WaitForSingleObject"]
    fn wait_for_single_object(handle: PyIndex, milliseconds: PyIndex) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        let ms = u32_arg(&milliseconds, FN_NAME, "milliseconds")?;
        // SAFETY: plain wait on the caller's handle.
        let result =
            _interp.release_gil_during(|| unsafe { WaitForSingleObject(as_handle(h), ms) });
        if result == 0xFFFF_FFFF {
            return Err(last_win_error(_interp));
        }
        Ok(Value::int(i64::from(result)))
    }

    #[py_name = "WriteFile"]
    fn write_file(
        handle: PyIndex,
        buffer: PyBytesLike<'_>,
        #[default(false.into())] overlapped: PyBool,
    ) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        let data = buffer.as_bytes().to_vec();
        let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
        if overlapped.0 {
            let ov = new_win_overlapped(_interp, h)?;
            let (ov_ptr, buf_ptr) = with_win_ov(&ov, |st| {
                st.write_buffer = Some(data);
                let ptr = st.write_buffer.as_ref().map_or(std::ptr::null(), |b| b.as_ptr());
                Ok((st.ov_ptr(), ptr))
            })?;
            let mut written = 0u32;
            // SAFETY: the buffer and OVERLAPPED live in `ov`'s state.
            let ok = _interp.release_gil_during(|| unsafe {
                WriteFile(as_handle(h), buf_ptr, len, &mut written, ov_ptr)
            });
            let err = if ok != 0 { 0 } else { last_error() };
            if ok == 0 {
                if err == ERROR_IO_PENDING {
                    with_win_ov(&ov, |st| {
                        st.pending = true;
                        Ok(())
                    })?;
                } else {
                    return Err(win_error(_interp, err));
                }
            }
            return Ok(Value::tuple(vec![ov, Value::int(i64::from(err))]));
        }
        let mut written = 0u32;
        let ptr = data.as_ptr();
        // SAFETY: `data` holds `len` bytes.
        let ok = _interp.release_gil_during(|| unsafe {
            WriteFile(as_handle(h), ptr, len, &mut written, std::ptr::null_mut())
        });
        let err = if ok != 0 { 0 } else { last_error() };
        if ok == 0 {
            return Err(win_error(_interp, err));
        }
        Ok(Value::tuple(vec![
            Value::int(i64::from(written)),
            Value::int(i64::from(err)),
        ]))
    }

    #[py_name = "GetACP"]
    fn get_acp() -> Result<Value> {
        let _ = _interp;
        // SAFETY: plain query.
        Ok(Value::int(i64::from(unsafe { GetACP() })))
    }

    #[py_name = "GetFileType"]
    fn get_file_type(handle: PyIndex) -> Result<Value> {
        let h = handle_from_index(&handle)?;
        // SAFETY: plain query on the caller's handle.
        let ty = unsafe { GetFileType(as_handle(h)) };
        if ty == 0 {
            let err = last_error();
            if err != 0 {
                return Err(win_error(_interp, err));
            }
        }
        Ok(Value::int(i64::from(ty)))
    }

    fn _mimetypes_read_windows_registry(on_type_read: PyValue) -> Result<Value> {
        read_mimetypes_registry(_interp, &on_type_read.0)?;
        Ok(Value::none())
    }

    #[py_name = "NeedCurrentDirectoryForExePath"]
    fn need_current_directory_for_exe_path(exe_name: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        embedded_null_check(&exe_name.0, "NeedCurrentDirectoryForExePath")?;
        let name = wide(&exe_name.0);
        // SAFETY: NUL-terminated name.
        let need = unsafe { NeedCurrentDirectoryForExePathW(name.as_ptr()) };
        Ok(Value::bool_(need != 0))
    }

    #[py_name = "CopyFile2"]
    fn copy_file2(
        existing_file_name: PyStr<'_>,
        new_file_name: PyStr<'_>,
        flags: PyIndex,
        #[default(OptionalArg::Omitted)] progress_routine: OptValueRef<'_>,
    ) -> Result<Value> {
        if progress_routine.as_value().is_some_and(|v| !v.is_none()) {
            return Err(PyError::named(
                "ValueError",
                "progress_routine is not yet supported",
            ));
        }
        embedded_null_check(&existing_file_name.0, "CopyFile2")?;
        embedded_null_check(&new_file_name.0, "CopyFile2")?;
        let src = wide(&existing_file_name.0);
        let dst = wide(&new_file_name.0);
        // SAFETY: plain data.
        let mut params: COPYFILE2_EXTENDED_PARAMETERS = unsafe { std::mem::zeroed() };
        params.dwSize = std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32;
        params.dwCopyFlags = u32_arg(&flags, FN_NAME, "flags")?;
        // SAFETY: NUL-terminated names and an initialised parameter block.
        let hr = _interp.release_gil_during(|| unsafe {
            CopyFile2(src.as_ptr(), dst.as_ptr(), &params)
        });
        if hr < 0 {
            let code = hr as u32;
            let code = if code & 0xFFFF_0000 == 0x8007_0000 { code & 0xFFFF } else { code };
            return Err(win_error(_interp, code));
        }
        Ok(Value::none())
    }
}
