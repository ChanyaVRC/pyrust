// `_wmi` module (Windows only, issue #4053) — 100% native Rust port of
// CPython 3.12.3's `PC/_wmimodule.cpp`; there is no Python-source injection.
//
// `exec_query(query)` runs a WQL `SELECT` against the local `ROOT\CIMV2`
// namespace and returns every property of every result object as one string:
// `name=value` items separated by NUL characters, with an empty item (a
// doubled NUL) between objects.  `platform._wmi_query` on CPython reads it.
//
// Like CPython, the query runs on a fresh worker thread with its own COM
// apartment (`CoInitializeEx(COINIT_APARTMENTTHREADED)`), so it never
// conflicts with whatever apartment the calling thread is in.  The worker
// writes the UTF-16 result into an anonymous pipe; the caller reads at most
// 8192 UTF-16 units back (the size of CPython's stack buffer), then gives the
// worker one second to exit and takes its exit code (the final `HRESULT`) as
// the result status.  Every quirk of that protocol is kept on purpose:
// - the values are formatted by `VariantToString` (`propsys.dll`), into a
//   8192-unit buffer, exactly as CPython does (booleans read `-1` / `0`,
//   `NULL` reads as an empty string, arrays are joined with `"; "`);
// - system properties (`__CLASS`, `__PATH`, ...) are skipped;
// - a failing `HRESULT` becomes `OSError` through `PyErr_SetFromWindowsErr`
//   with the code as a *signed* `winerror` (`-2147217392` for
//   `WBEM_E_INVALID_CLASS`) and the `OSError` subclass picked from the mapped
//   errno (an oversized result surfaces as the worker's `BrokenPipeError`);
// - `OSError("Query returns more than 8192 characters")` only when the worker
//   is still running a second after the buffer filled up.
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/PC/_wmimodule.cpp>

use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};

use pyrust_core::{cesu8_codepoints, cesu8_encode_codepoint};
use pyrust_derive::pyrust_module;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, SysAllocString, SysFreeString,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::WaitForSingleObject;
use windows_sys::Win32::System::Variant::{VARIANT, VariantClear, VariantToString};
use windows_sys::core::{BSTR, GUID, HRESULT};

use crate::builtin_modules::_winapi::{
    errno_exception_class, format_system_message, winerror_to_errno,
};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, coerce_str_subclass_arg, lookup_exc_class, value_type_name_str,
};
use crate::value::Value;

/// `_wmi.exec_query.__doc__` (CPython's Argument Clinic docstring).
const EXEC_QUERY_DOC: &str = "Runs a WMI query against the local machine.\n\n\
This returns a single string with 'name=value' pairs in a flat array separated\n\
by null characters.";

/// `_wmi.exec_query.__text_signature__`.
const EXEC_QUERY_TEXT_SIGNATURE: &str = "($module, /, query)";

/// Registered docstrings of the module's callables (see
/// `builtin_modules::native_callable_doc`).
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    match registry_key {
        "_wmi.exec_query" => Some(Some(EXEC_QUERY_DOC)),
        _ => None,
    }
}

/// Registered constant attributes of the module's callables (see
/// `builtin_modules::native_callable_attr`): `exec_query.__text_signature__`.
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    match (registry_key, name) {
        ("_wmi.exec_query", "__text_signature__") => Some(Value::string(EXEC_QUERY_TEXT_SIGNATURE)),
        _ => None,
    }
}

// ── Win32 / COM constants (`WbemCli.h`, `objbase.h`, `rpcdce.h`, `winerror.h`) ──

/// Size, in UTF-16 units, of CPython's result buffer and of its
/// `VariantToString` buffer.
const BUFFER_UNITS: usize = 8192;
const BUFFER_BYTES: usize = BUFFER_UNITS * 2;

const S_OK: HRESULT = 0;
const E_FAIL: HRESULT = 0x8000_4005_u32 as HRESULT;
const RPC_E_TOO_LATE: HRESULT = 0x8001_0119_u32 as HRESULT;
const WBEM_S_FALSE: HRESULT = 1;
const WBEM_S_NO_MORE_DATA: HRESULT = 0x0004_0005;

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const EOAC_NONE: u32 = 0;
const RPC_C_AUTHN_LEVEL_DEFAULT: u32 = 0;
const RPC_C_AUTHN_LEVEL_CALL: u32 = 3;
const RPC_C_IMP_LEVEL_IMPERSONATE: u32 = 3;
const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;

const WBEM_FLAG_RETURN_IMMEDIATELY: i32 = 0x10;
const WBEM_FLAG_FORWARD_ONLY: i32 = 0x20;
const WBEM_INFINITE: i32 = -1;
const WBEM_FLAVOR_MASK_ORIGIN: i32 = 0x60;
const WBEM_FLAVOR_ORIGIN_SYSTEM: i32 = 0x40;

const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_BROKEN_PIPE: u32 = 109;
const ERROR_MORE_DATA: u32 = 234;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;

/// `CLSID_WbemLocator` = `{4590F811-1D3A-11D0-891F-00AA004B2E24}`.
const CLSID_WBEM_LOCATOR: GUID = GUID::from_u128(0x4590_f811_1d3a_11d0_891f_00aa_004b_2e24);
/// `IID_IWbemLocator` = `{DC12A687-737F-11CF-884D-00AA004B2E24}`.
const IID_IWBEM_LOCATOR: GUID = GUID::from_u128(0xdc12_a687_737f_11cf_884d_00aa_004b_2e24);

/// `HRESULT_FROM_WIN32(code)`.
fn hresult_from_win32(code: u32) -> HRESULT {
    if code as HRESULT <= 0 {
        code as HRESULT
    } else {
        ((code & 0xFFFF) | 0x8007_0000) as HRESULT
    }
}

// ── COM vtables (only the slots this module calls are typed) ─────────────────

#[repr(C)]
struct IUnknownVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(this: *mut c_void) -> u32,
}

#[repr(C)]
struct IWbemLocatorVtbl {
    base: IUnknownVtbl,
    connect_server: unsafe extern "system" fn(
        this: *mut c_void,
        network_resource: BSTR,
        user: BSTR,
        password: BSTR,
        locale: BSTR,
        security_flags: i32,
        authority: BSTR,
        ctx: *mut c_void,
        namespace: *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
struct IWbemServicesVtbl {
    base: IUnknownVtbl,
    /// `OpenNamespace` through `CreateInstanceEnumAsync`.
    _before_exec_query: [usize; 17],
    exec_query: unsafe extern "system" fn(
        this: *mut c_void,
        query_language: BSTR,
        query: BSTR,
        flags: i32,
        ctx: *mut c_void,
        enumerator: *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
struct IEnumWbemClassObjectVtbl {
    base: IUnknownVtbl,
    reset: usize,
    next: unsafe extern "system" fn(
        this: *mut c_void,
        timeout: i32,
        count: u32,
        objects: *mut *mut c_void,
        returned: *mut u32,
    ) -> HRESULT,
}

#[repr(C)]
struct IWbemClassObjectVtbl {
    base: IUnknownVtbl,
    /// `GetQualifierSet`, `Get`, `Put`, `Delete`, `GetNames`.
    _before_begin_enumeration: [usize; 5],
    begin_enumeration: unsafe extern "system" fn(this: *mut c_void, flags: i32) -> HRESULT,
    next: unsafe extern "system" fn(
        this: *mut c_void,
        flags: i32,
        name: *mut BSTR,
        value: *mut VARIANT,
        cim_type: *mut i32,
        flavor: *mut i32,
    ) -> HRESULT,
    end_enumeration: unsafe extern "system" fn(this: *mut c_void) -> HRESULT,
}

/// An owned COM interface pointer whose vtable starts with `V`; released on
/// drop.
struct ComPtr<V>(*mut *const V);

impl<V> ComPtr<V> {
    /// Takes ownership of `raw` (one reference); `None` for a null pointer.
    fn new(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then(|| Self(raw.cast()))
    }

    fn this(&self) -> *mut c_void {
        self.0.cast()
    }

    fn vtbl(&self) -> &V {
        // SAFETY: `self.0` is a live COM object whose first field points at a
        // vtable laid out as `V` (checked by the interface it was obtained as).
        unsafe { &**self.0 }
    }
}

impl<V> Drop for ComPtr<V> {
    fn drop(&mut self) {
        // SAFETY: every COM vtable starts with `IUnknown`, and `self` owns one
        // reference to the object.
        unsafe {
            let unknown = &**self.0.cast::<*const IUnknownVtbl>();
            (unknown.release)(self.this());
        }
    }
}

/// An owned `BSTR`; freed on drop.
struct OwnedBstr(BSTR);

impl OwnedBstr {
    /// `SysAllocString` of a NUL-terminated UTF-16 string.
    fn new(wide_nul: &[u16]) -> Option<Self> {
        // SAFETY: `wide_nul` is NUL-terminated.
        let raw = unsafe { SysAllocString(wide_nul.as_ptr()) };
        (!raw.is_null()).then_some(Self(raw))
    }
}

impl Drop for OwnedBstr {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `SysAllocString` / a COM out-parameter
        // and is freed exactly once.
        unsafe { SysFreeString(self.0) };
    }
}

/// A `VARIANT` cleared on drop.
struct OwnedVariant(VARIANT);

impl Drop for OwnedVariant {
    fn drop(&mut self) {
        // SAFETY: the variant is either zeroed (`VT_EMPTY`) or was filled in
        // by `IWbemClassObject::Next`.
        unsafe { VariantClear(&mut self.0) };
    }
}

/// The calling thread's COM apartment; `CoUninitialize` on drop.
struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: paired with the successful `CoInitializeEx` that built `self`.
        unsafe { CoUninitialize() };
    }
}

/// A raw Win32 handle owned by one thread at a time; closed on drop.
struct OwnedHandle(HANDLE);

// SAFETY: a pipe handle is a process-wide kernel object reference; moving it
// to the worker thread transfers sole ownership.
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle is open and owned by `self`.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn check(hr: HRESULT) -> std::result::Result<HRESULT, HRESULT> {
    if hr < 0 { Err(hr) } else { Ok(hr) }
}

/// `WriteFile` of the whole of `units` to the result pipe.
fn write_units(pipe: HANDLE, units: &[u16]) -> std::result::Result<(), HRESULT> {
    let mut written = 0u32;
    // SAFETY: `units` is a readable buffer of the advertised byte length.
    let ok = unsafe {
        WriteFile(
            pipe,
            units.as_ptr().cast(),
            (units.len() * 2) as u32,
            &mut written,
            null_mut(),
        )
    };
    if ok == 0 {
        // SAFETY: reads the calling thread's last-error slot.
        return Err(hresult_from_win32(unsafe { GetLastError() }));
    }
    Ok(())
}

/// The UTF-16 units of a NUL-terminated wide string, without the NUL.
///
/// # Safety
/// `ptr` must be null or point at a NUL-terminated UTF-16 string.
unsafe fn wide_until_nul<'a>(ptr: *const u16) -> &'a [u16] {
    if ptr.is_null() {
        return &[];
    }
    let mut len = 0;
    // SAFETY: the caller guarantees a terminating NUL.
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        std::slice::from_raw_parts(ptr, len)
    }
}

/// The body of CPython's `_query_thread` after `CoInitializeEx`: connect,
/// run the query and stream every non-system property of every result
/// object into `pipe`.
fn query_into_pipe(query: &[u16], pipe: HANDLE) -> std::result::Result<(), HRESULT> {
    // SAFETY: plain COM security initialisation with no descriptors.
    let mut hr = unsafe {
        CoInitializeSecurity(
            null_mut(),
            -1,
            null(),
            null(),
            RPC_C_AUTHN_LEVEL_DEFAULT,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            null(),
            EOAC_NONE as _,
            null(),
        )
    };
    // gh-96684: CoInitializeSecurity fails if another part of the process
    // already called it; keep going with whatever settings it chose.
    if hr == RPC_E_TOO_LATE {
        hr = S_OK;
    }
    check(hr)?;

    let mut raw = null_mut();
    // SAFETY: valid CLSID / IID and out-pointer.
    check(unsafe {
        CoCreateInstance(
            &CLSID_WBEM_LOCATOR,
            null_mut(),
            CLSCTX_INPROC_SERVER as _,
            &IID_IWBEM_LOCATOR,
            &mut raw,
        )
    })?;
    let locator = ComPtr::<IWbemLocatorVtbl>::new(raw).ok_or(E_FAIL)?;

    let namespace: Vec<u16> = "ROOT\\CIMV2\0".encode_utf16().collect();
    let namespace =
        OwnedBstr::new(&namespace).ok_or_else(|| hresult_from_win32(ERROR_NOT_ENOUGH_MEMORY))?;
    let mut raw = null_mut();
    // SAFETY: `locator` is a live `IWbemLocator`; null optional arguments.
    check(unsafe {
        (locator.vtbl().connect_server)(
            locator.this(),
            namespace.0,
            null(),
            null(),
            null(),
            0,
            null(),
            null_mut(),
            &mut raw,
        )
    })?;
    let services = ComPtr::<IWbemServicesVtbl>::new(raw).ok_or(E_FAIL)?;

    // SAFETY: `services` is a live proxy; no explicit principal or identity.
    check(unsafe {
        CoSetProxyBlanket(
            services.this(),
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            null(),
            EOAC_NONE as _,
        )
    })?;

    let query = OwnedBstr::new(query).ok_or_else(|| hresult_from_win32(ERROR_NOT_ENOUGH_MEMORY))?;
    let language: Vec<u16> = "WQL\0".encode_utf16().collect();
    let language =
        OwnedBstr::new(&language).ok_or_else(|| hresult_from_win32(ERROR_NOT_ENOUGH_MEMORY))?;
    let mut raw = null_mut();
    // SAFETY: `services` is a live `IWbemServices`; both strings are BSTRs.
    check(unsafe {
        (services.vtbl().exec_query)(
            services.this(),
            language.0,
            query.0,
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            null_mut(),
            &mut raw,
        )
    })?;
    let enumerator = ComPtr::<IEnumWbemClassObjectVtbl>::new(raw).ok_or(E_FAIL)?;

    let mut start_of_enum = true;
    loop {
        let mut raw = null_mut();
        let mut got = 0u32;
        // SAFETY: `enumerator` is a live `IEnumWbemClassObject`; room for one
        // object.
        let hr = unsafe {
            (enumerator.vtbl().next)(enumerator.this(), WBEM_INFINITE, 1, &mut raw, &mut got)
        };
        let value = ComPtr::<IWbemClassObjectVtbl>::new(raw);
        if hr == WBEM_S_FALSE {
            return Ok(());
        }
        check(hr)?;
        let Some(value) = value.filter(|_| got == 1) else {
            continue;
        };
        if !start_of_enum {
            write_units(pipe, &[0])?;
        }
        start_of_enum = false;
        write_object(&value, pipe)?;
    }
}

/// Streams the non-system properties of one result object as
/// `name=value\0` items.
fn write_object(
    value: &ComPtr<IWbemClassObjectVtbl>,
    pipe: HANDLE,
) -> std::result::Result<(), HRESULT> {
    // SAFETY: `value` is a live `IWbemClassObject`.
    check(unsafe { (value.vtbl().begin_enumeration)(value.this(), 0) })?;
    let result = write_properties(value, pipe);
    // SAFETY: paired with the successful `BeginEnumeration` above.
    unsafe { (value.vtbl().end_enumeration)(value.this()) };
    result
}

fn write_properties(
    value: &ComPtr<IWbemClassObjectVtbl>,
    pipe: HANDLE,
) -> std::result::Result<(), HRESULT> {
    let mut text = vec![0u16; BUFFER_UNITS];
    loop {
        let mut name: BSTR = null();
        // SAFETY: an all-zero `VARIANT` is `VT_EMPTY`.
        let mut prop = OwnedVariant(unsafe { std::mem::zeroed() });
        let mut flavor = 0i32;
        // SAFETY: `value` is enumerating; every out-pointer is valid.
        let hr = unsafe {
            (value.vtbl().next)(
                value.this(),
                0,
                &mut name,
                &mut prop.0,
                null_mut(),
                &mut flavor,
            )
        };
        let name = (!name.is_null()).then_some(OwnedBstr(name));
        if hr == WBEM_S_NO_MORE_DATA {
            return Ok(());
        }
        check(hr)?;
        if flavor & WBEM_FLAVOR_MASK_ORIGIN == WBEM_FLAVOR_ORIGIN_SYSTEM {
            continue;
        }
        // SAFETY: `text` is a writable buffer of the advertised length.
        check(unsafe { VariantToString(&prop.0, text.as_mut_ptr(), BUFFER_UNITS as u32) })?;
        // SAFETY: `VariantToString` NUL-terminates on success, and a `BSTR` is
        // NUL-terminated.
        let (name_units, text_units) = unsafe {
            (
                wide_until_nul(name.as_ref().map_or(null(), |n| n.0)),
                wide_until_nul(text.as_ptr()),
            )
        };
        write_units(pipe, name_units)?;
        write_units(pipe, &[u16::from(b'=')])?;
        write_units(pipe, text_units)?;
        write_units(pipe, &[0])?;
    }
}

/// CPython's `_query_thread`: the worker thread's body.  Returns the final
/// `HRESULT` as the thread's exit code; the pipe is closed last, after
/// every COM object and the apartment are gone.
fn query_thread(query: &[u16], pipe: OwnedHandle) -> u32 {
    // SAFETY: initialises COM on this (fresh) thread.
    let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _) };
    if hr < 0 {
        drop(pipe);
        return hr as u32;
    }
    let apartment = ComApartment;
    let hr = match query_into_pipe(query, pipe.0) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    };
    drop(apartment);
    drop(pipe);
    hr as u32
}

/// What a finished `exec_query` round trip produced.
enum Outcome {
    /// The UTF-16 units read back from the worker.
    Text(Vec<u16>),
    /// The result overflowed the buffer while the worker kept running.
    TooLong,
    /// A Win32 error or failing `HRESULT` (`PyErr_SetFromWindowsErr`).
    Error(i32),
}

/// The GIL-free half of CPython's `_wmi_exec_query_impl`: start the worker,
/// drain the pipe into the fixed-size buffer and collect the worker's status.
fn run_query(query: Vec<u16>) -> Outcome {
    let mut read_raw: HANDLE = null_mut();
    let mut write_raw: HANDLE = null_mut();
    let mut err: u32 = 0;
    let mut worker = None;
    // SAFETY: both out-pointers are valid; default security and buffer size.
    if unsafe { CreatePipe(&mut read_raw, &mut write_raw, null(), 0) } == 0 {
        // SAFETY: reads the calling thread's last-error slot.
        err = unsafe { GetLastError() };
    } else {
        let write_pipe = OwnedHandle(write_raw);
        // gh-125315: the worker owns its copy of the query, so a caller that
        // stops waiting never leaves it with a dangling pointer.
        match std::thread::Builder::new()
            .name("_wmi.exec_query".to_string())
            .spawn(move || query_thread(&query, write_pipe))
        {
            Ok(handle) => worker = Some(handle),
            // A failed spawn drops the closure, closing the write end.
            Err(spawn_err) => err = spawn_err.raw_os_error().map_or(E_FAIL as u32, |e| e as u32),
        }
    }
    let read_pipe = OwnedHandle(read_raw);

    let mut buffer = vec![0u8; BUFFER_BYTES];
    let mut offset = 0usize;
    while err == 0 {
        let mut bytes_read = 0u32;
        // SAFETY: the destination is the unread tail of `buffer`.
        let ok = unsafe {
            ReadFile(
                read_pipe.0,
                buffer.as_mut_ptr().add(offset).cast(),
                (BUFFER_BYTES - offset) as u32,
                &mut bytes_read,
                null_mut(),
            )
        };
        if ok != 0 {
            offset += bytes_read as usize;
            if offset >= BUFFER_BYTES {
                err = ERROR_MORE_DATA;
            }
        } else {
            // SAFETY: reads the calling thread's last-error slot.
            err = unsafe { GetLastError() };
        }
    }
    drop(read_pipe);

    if let Some(handle) = worker {
        // Allow the worker some time to clean up.
        // SAFETY: the join handle keeps the thread handle open.
        let wait = unsafe { WaitForSingleObject(handle.as_raw_handle(), 1000) };
        match wait {
            WAIT_OBJECT_0 => {
                err = handle.join().unwrap_or(E_FAIL as u32);
            }
            WAIT_TIMEOUT => {
                // Probably stuck: leave the worker detached.
                if err == 0 || err == ERROR_BROKEN_PIPE {
                    err = WAIT_TIMEOUT;
                }
            }
            _ => {
                if err == 0 || err == ERROR_BROKEN_PIPE {
                    // SAFETY: reads the calling thread's last-error slot.
                    err = unsafe { GetLastError() };
                }
            }
        }
    }

    if err == ERROR_MORE_DATA {
        return Outcome::TooLong;
    }
    if err != 0 {
        return Outcome::Error(err as i32);
    }
    let units = buffer[..offset]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    Outcome::Text(units)
}

/// `PyUnicode_FromWideChar`: UTF-16 units to a Python string, keeping lone
/// surrogates.
fn wide_to_string(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len());
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(ch) => out.push(ch),
            Err(lone) => out.push_str(&cesu8_encode_codepoint(u32::from(
                lone.unpaired_surrogate(),
            ))),
        }
    }
    out
}

/// `PyErr_SetFromWindowsErr(code)` with CPython's signed `winerror`.
fn windows_error(interp: &mut Interpreter, code: i32) -> PyError {
    let unsigned = code as u32;
    let message = format_system_message(unsigned, true)
        .unwrap_or_else(|| format!("Windows Error 0x{unsigned:x}"));
    let errno = winerror_to_errno(unsigned);
    let Some(class) = lookup_exc_class(errno_exception_class(errno)) else {
        return PyError::named("OSError", message);
    };
    let arg = |value| ExpandedCallArg { name: None, value };
    let created = interp.call_function_expanded(
        Value::py_class(class),
        &[
            arg(Value::int(errno)),
            arg(Value::string(message)),
            arg(Value::none()),
            arg(Value::int(i64::from(code))),
            arg(Value::none()),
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

/// Argument Clinic's `_PyArg_UnpackKeywords` for `exec_query(query)`, with
/// its exact `TypeError` messages.
fn bind_query(args: &[ExpandedCallArg]) -> Result<Value> {
    let nargs = args.iter().filter(|arg| arg.name.is_none()).count();
    if args.len() > 1 {
        let keyword = if nargs == 0 { "keyword " } else { "" };
        return Err(PyError::named(
            "TypeError",
            format!(
                "exec_query() takes at most 1 {keyword}argument ({} given)",
                args.len()
            ),
        ));
    }
    match args.first() {
        Some(arg) if arg.name.as_deref().is_none_or(|name| name == "query") => {
            Ok(arg.value.clone())
        }
        _ => Err(PyError::named(
            "TypeError",
            "exec_query() missing required argument 'query' (pos 1)",
        )),
    }
}

/// `_wcsnicmp(query, L"select ", 7) == 0`.
fn starts_with_select(units: &[u16]) -> bool {
    const SELECT: &[u8; 7] = b"select ";
    units.len() >= SELECT.len()
        && units.iter().zip(SELECT).all(|(&unit, &expected)| {
            let lowered = if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
                unit + 32
            } else {
                unit
            };
            lowered == u16::from(expected)
        })
}

pyrust_module! {
    constants {
        "__doc__" => Value::none(),
    }

    fn exec_query(args) -> Result<Value> {
        let query_value = bind_query(args)?;
        let coerced = coerce_str_subclass_arg(query_value.clone());
        let Some(text) = coerced.as_str() else {
            let type_name = if query_value.is_none() {
                "None".into()
            } else {
                value_type_name_str(&query_value)
            };
            return Err(PyError::named(
                "TypeError",
                format!("exec_query() argument 'query' must be str, not {type_name}"),
            ));
        };
        _interp.emit_audit_event("_wmi.exec_query", std::slice::from_ref(&query_value))?;

        let mut units: Vec<u16> = Vec::with_capacity(text.len() + 1);
        let mut pair = [0u16; 2];
        for cp in cesu8_codepoints(text) {
            match char::from_u32(cp) {
                Some(ch) => units.extend_from_slice(ch.encode_utf16(&mut pair)),
                // A lone surrogate (CESU-8 encoded) is one UTF-16 unit.
                None => units.push(cp as u16),
            }
        }
        if units.contains(&0) {
            return Err(PyError::named("ValueError", "embedded null character"));
        }
        if !starts_with_select(&units) {
            return Err(PyError::named("ValueError", "only SELECT queries are supported"));
        }
        units.push(0);

        match _interp.release_gil_during(|| run_query(units)) {
            Outcome::Text(units) => {
                // CPython drops the final unit: the trailing NUL of the last
                // `name=value` item.
                let end = units.len().saturating_sub(1);
                Ok(Value::string(wide_to_string(&units[..end])))
            }
            Outcome::TooLong => Err(PyError::named(
                "OSError",
                format!("Query returns more than {BUFFER_UNITS} characters"),
            )),
            Outcome::Error(code) => Err(windows_error(_interp, code)),
        }
    }
}
