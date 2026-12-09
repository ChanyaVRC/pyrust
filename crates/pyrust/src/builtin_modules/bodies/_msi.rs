// `_msi` module — 100% native-Rust Windows CPython 3.12.3 implementation
// (PEP 594, issue #4001).
//
// Wraps Win32 `msi.dll`, `cabinet.dll`, and `rpcrt4.dll` directly via
// `#[cfg(windows)]` FFI with RAII handle cleanup (`MsiCloseHandle` on `Drop`).
//
// Reference: CPython 3.12 `PC/_msi.c`

use std::cell::RefCell;
use std::ffi::{OsStr, c_char, c_int, c_long, c_uint, c_ulong, c_ushort, c_void};
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::rc::Rc;

use pyrust_derive::pyrust_module;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FUNCTION_FAILED, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_NOT_ENOUGH_MEMORY,
    ERROR_OPEN_FAILED, ERROR_SUCCESS, FILETIME, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Globalization::{CP_ACP, WideCharToMultiByte};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_ALWAYS, CREATE_NEW, CreateFileA, DeleteFileA,
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_SYSTEM, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    GetTempFileNameA, GetTempPathA, INVALID_SET_FILE_POINTER, OPEN_ALWAYS, OPEN_EXISTING, ReadFile,
    SetFilePointer, TRUNCATE_EXISTING, WriteFile,
};
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapAlloc, HeapFree};

use crate::builtin_modules::macros::native_state::{
    has_native_state, set_native_state, with_native_state, with_native_state_mut,
};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyIndex, PyStr, PyValue, PyValueRef};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, instantiate_exception, value_type_name_str,
};
use crate::value::{InstanceAttrs, PyClass, PyInstance, PyModule, Value, ValueKind};

type MsiHandle = u32;
type ClassRc = Rc<RefCell<PyClass>>;
type ClassSlot = pyrust_core::GilLocalKey<RefCell<Option<ClassRc>>>;

// ── MSI constants (matching CPython 3.12 `PC/_msi.c`) ────────────────────────

const MSIDBOPEN_READONLY: i64 = 0;
const MSIDBOPEN_TRANSACT: i64 = 1;
const MSIDBOPEN_DIRECT: i64 = 2;
const MSIDBOPEN_CREATE: i64 = 3;
const MSIDBOPEN_CREATEDIRECT: i64 = 4;
const MSIDBOPEN_PATCHFILE: i64 = 32;

const MSIMODIFY_SEEK: i64 = -1;
const MSIMODIFY_REFRESH: i64 = 0;
const MSIMODIFY_INSERT: i64 = 1;
const MSIMODIFY_UPDATE: i64 = 2;
const MSIMODIFY_ASSIGN: i64 = 3;
const MSIMODIFY_REPLACE: i64 = 4;
const MSIMODIFY_MERGE: i64 = 5;
const MSIMODIFY_DELETE: i64 = 6;
const MSIMODIFY_INSERT_TEMPORARY: i64 = 7;
const MSIMODIFY_VALIDATE: i64 = 8;
const MSIMODIFY_VALIDATE_NEW: i64 = 9;
const MSIMODIFY_VALIDATE_FIELD: i64 = 10;
const MSIMODIFY_VALIDATE_DELETE: i64 = 11;

const MSICOLINFO_NAMES: i64 = 0;
const MSICOLINFO_TYPES: i64 = 1;

const PID_CODEPAGE: i64 = 1;
const PID_TITLE: i64 = 2;
const PID_SUBJECT: i64 = 3;
const PID_AUTHOR: i64 = 4;
const PID_KEYWORDS: i64 = 5;
const PID_COMMENTS: i64 = 6;
const PID_TEMPLATE: i64 = 7;
const PID_LASTAUTHOR: i64 = 8;
const PID_REVNUMBER: i64 = 9;
const PID_LASTPRINTED: i64 = 11;
const PID_CREATE_DTM: i64 = 12;
const PID_LASTSAVE_DTM: i64 = 13;
const PID_PAGECOUNT: i64 = 14;
const PID_WORDCOUNT: i64 = 15;
const PID_CHARCOUNT: i64 = 16;
const PID_APPNAME: i64 = 18;
const PID_SECURITY: i64 = 19;

// MSI Win32 error codes not exported in windows-sys Foundation
const ERROR_INVALID_HANDLE_STATE: u32 = 1609;
const ERROR_BAD_QUERY_SYNTAX: u32 = 1615;
const ERROR_INSTALL_PACKAGE_INVALID: u32 = 1620;
const ERROR_CREATE_FAILED: u32 = 1631;

const MSI_NULL_INTEGER: i32 = i32::MIN;

// OLE VARENUM constants used by MsiSummaryInfo*
const VT_EMPTY: u32 = 0;
const VT_I2: u32 = 2;
const VT_I4: u32 = 3;
const VT_LPSTR: u32 = 30;
const VT_FILETIME: u32 = 64;

// ── Win32 FFI bindings (`msi.dll`, `rpcrt4.dll`, `cabinet.dll`, `kernel32`) ──

#[repr(C)]
#[derive(Default)]
struct WinUuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[link(name = "msi")]
unsafe extern "system" {
    fn MsiCloseHandle(h_any: MsiHandle) -> u32;
    fn MsiOpenDatabaseW(
        sz_database_path: *const u16,
        sz_persist: *const u16,
        ph_database: *mut MsiHandle,
    ) -> u32;
    fn MsiDatabaseOpenViewW(
        h_database: MsiHandle,
        sz_query: *const u16,
        ph_view: *mut MsiHandle,
    ) -> u32;
    fn MsiDatabaseCommit(h_database: MsiHandle) -> u32;
    fn MsiGetSummaryInformationW(
        h_database: MsiHandle,
        sz_database_path: *const u16,
        ui_update_count: u32,
        ph_summary_info: *mut MsiHandle,
    ) -> u32;

    fn MsiViewExecute(h_view: MsiHandle, h_record: MsiHandle) -> u32;
    fn MsiViewFetch(h_view: MsiHandle, ph_record: *mut MsiHandle) -> u32;
    fn MsiViewModify(h_view: MsiHandle, e_modify_mode: i32, h_record: MsiHandle) -> u32;
    fn MsiViewGetColumnInfo(
        h_view: MsiHandle,
        e_column_info: u32,
        ph_record: *mut MsiHandle,
    ) -> u32;
    fn MsiViewClose(h_view: MsiHandle) -> u32;

    fn MsiCreateRecord(c_params: u32) -> MsiHandle;
    fn MsiRecordGetFieldCount(h_record: MsiHandle) -> u32;
    fn MsiRecordGetInteger(h_record: MsiHandle, i_field: u32) -> i32;
    fn MsiRecordGetStringW(
        h_record: MsiHandle,
        i_field: u32,
        sz_value_buf: *mut u16,
        pcch_value_buf: *mut u32,
    ) -> u32;
    fn MsiRecordSetInteger(h_record: MsiHandle, i_field: u32, i_value: i32) -> u32;
    fn MsiRecordSetStringW(h_record: MsiHandle, i_field: u32, sz_value: *const u16) -> u32;
    fn MsiRecordSetStreamW(h_record: MsiHandle, i_field: u32, sz_file_path: *const u16) -> u32;
    fn MsiRecordClearData(h_record: MsiHandle) -> u32;

    fn MsiSummaryInfoGetPropertyCount(
        h_summary_info: MsiHandle,
        pui_property_count: *mut u32,
    ) -> u32;
    fn MsiSummaryInfoGetPropertyA(
        h_summary_info: MsiHandle,
        ui_property: u32,
        pui_data_type: *mut u32,
        pi_value: *mut i32,
        pft_value: *mut FILETIME,
        sz_value_buf: *mut u8,
        pcch_value_buf: *mut u32,
    ) -> u32;
    fn MsiSummaryInfoSetPropertyW(
        h_summary_info: MsiHandle,
        ui_property: u32,
        ui_data_type: u32,
        i_value: i32,
        pft_value: *const FILETIME,
        sz_value: *const u16,
    ) -> u32;
    fn MsiSummaryInfoPersist(h_summary_info: MsiHandle) -> u32;

    fn MsiGetLastErrorRecord() -> MsiHandle;
    fn MsiFormatRecordW(
        h_install: MsiHandle,
        h_record: MsiHandle,
        sz_result_buf: *mut u16,
        pcch_result_buf: *mut u32,
    ) -> u32;
}

#[link(name = "rpcrt4")]
unsafe extern "system" {
    fn UuidCreate(uuid: *mut WinUuid) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn FileTimeToLocalFileTime(
        lp_file_time: *const FILETIME,
        lp_local_file_time: *mut FILETIME,
    ) -> i32;
    fn FileTimeToDosDateTime(
        lp_file_time: *const FILETIME,
        lp_fat_date: *mut u16,
        lp_fat_time: *mut u16,
    ) -> i32;
}

// ── FCI (`cabinet.dll`) structures, callbacks, and FFI ───────────────────────

const CB_MAX_DISK: c_ulong = 0x7fff_ffff;
const CB_MAX_DISK_NAME: usize = 256;
const CB_MAX_CABINET_NAME: usize = 256;
const CB_MAX_CAB_PATH: usize = 256;
const TCOMP_TYPE_MSZIP: c_ushort = 0x0001;
const STATUS_CABINET: c_uint = 2;

// MSVC CRT open flags passed to PFNFCIOPEN by cabinet.dll
const O_ACCMODE: c_int = 0x0003;
const O_WRONLY: c_int = 0x0001;
const O_RDWR: c_int = 0x0002;
const O_CREAT: c_int = 0x0100;
const O_TRUNC: c_int = 0x0200;
const O_EXCL: c_int = 0x0400;

#[repr(C)]
#[derive(Default)]
struct FciErf {
    erf_oper: c_int,
    erf_type: c_int,
    f_error: c_int,
}

#[repr(C)]
struct FciCcab {
    cb: c_ulong,
    cb_folder_thresh: c_ulong,
    cb_reserve_cf_header: c_uint,
    cb_reserve_cf_folder: c_uint,
    cb_reserve_cf_data: c_uint,
    i_cab: c_int,
    i_disk: c_int,
    f_fail_on_incompressible: c_int,
    set_id: c_ushort,
    sz_disk: [c_char; CB_MAX_DISK_NAME],
    sz_cab: [c_char; CB_MAX_CABINET_NAME],
    sz_cab_path: [c_char; CB_MAX_CAB_PATH],
}

type PfnFciFilePlaced =
    unsafe extern "C" fn(*mut FciCcab, *mut c_char, c_long, c_int, *mut c_void) -> c_int;
type PfnFciAlloc = unsafe extern "C" fn(c_ulong) -> *mut c_void;
type PfnFciFree = unsafe extern "C" fn(*mut c_void);
type PfnFciOpen = unsafe extern "C" fn(*mut c_char, c_int, c_int, *mut c_int, *mut c_void) -> isize;
type PfnFciRead =
    unsafe extern "C" fn(isize, *mut c_void, c_uint, *mut c_int, *mut c_void) -> c_uint;
type PfnFciWrite =
    unsafe extern "C" fn(isize, *mut c_void, c_uint, *mut c_int, *mut c_void) -> c_uint;
type PfnFciClose = unsafe extern "C" fn(isize, *mut c_int, *mut c_void) -> c_int;
type PfnFciSeek = unsafe extern "C" fn(isize, c_long, c_int, *mut c_int, *mut c_void) -> c_long;
type PfnFciDelete = unsafe extern "C" fn(*mut c_char, *mut c_int, *mut c_void) -> c_int;
type PfnFciGetTempFile = unsafe extern "C" fn(*mut c_char, c_int, *mut c_void) -> c_int;
type PfnFciGetNextCabinet = unsafe extern "C" fn(*mut FciCcab, c_ulong, *mut c_void) -> c_int;
type PfnFciStatus = unsafe extern "C" fn(c_uint, c_ulong, c_ulong, *mut c_void) -> c_long;
type PfnFciGetOpenInfo = unsafe extern "C" fn(
    *mut c_char,
    *mut c_ushort,
    *mut c_ushort,
    *mut c_ushort,
    *mut c_int,
    *mut c_void,
) -> isize;

#[link(name = "cabinet")]
unsafe extern "C" {
    fn FCICreate(
        perf: *mut FciErf,
        pfnfcifp: PfnFciFilePlaced,
        pfna: PfnFciAlloc,
        pfnf: PfnFciFree,
        pfnopen: PfnFciOpen,
        pfnread: PfnFciRead,
        pfnwrite: PfnFciWrite,
        pfnclose: PfnFciClose,
        pfnseek: PfnFciSeek,
        pfndelete: PfnFciDelete,
        pfnfcigtf: PfnFciGetTempFile,
        pccab: *mut FciCcab,
        pv: *mut c_void,
    ) -> *mut c_void;

    fn FCIAddFile(
        hfci: *mut c_void,
        psz_source_file: *mut c_char,
        psz_file_name: *mut c_char,
        f_execute: c_int,
        pfnfcignc: PfnFciGetNextCabinet,
        pfnfcis: PfnFciStatus,
        pfnfcigoi: PfnFciGetOpenInfo,
        type_compress: c_ushort,
    ) -> c_int;

    fn FCIFlushCabinet(
        hfci: *mut c_void,
        f_get_next_cab: c_int,
        pfnfcignc: PfnFciGetNextCabinet,
        pfnfcis: PfnFciStatus,
    ) -> c_int;

    fn FCIDestroy(hfci: *mut c_void) -> c_int;
}

unsafe extern "C" fn fci_alloc(cb: c_ulong) -> *mut c_void {
    // SAFETY: delegates to the process heap; returns NULL on OOM per FCI contract.
    unsafe { HeapAlloc(GetProcessHeap(), 0, cb as usize) }
}

unsafe extern "C" fn fci_free(mem: *mut c_void) {
    if !mem.is_null() {
        // SAFETY: `mem` was allocated by `fci_alloc` on the process heap.
        unsafe {
            HeapFree(GetProcessHeap(), 0, mem);
        }
    }
}

unsafe extern "C" fn fci_open(
    psz_file: *mut c_char,
    oflag: c_int,
    _pmode: c_int,
    err: *mut c_int,
    _pv: *mut c_void,
) -> isize {
    let desired_access = match oflag & O_ACCMODE {
        O_WRONLY => GENERIC_WRITE,
        O_RDWR => GENERIC_READ | GENERIC_WRITE,
        _ => GENERIC_READ,
    };
    let creation_disposition = if (oflag & (O_CREAT | O_EXCL)) == (O_CREAT | O_EXCL) {
        CREATE_NEW
    } else if (oflag & (O_CREAT | O_TRUNC)) == (O_CREAT | O_TRUNC) {
        CREATE_ALWAYS
    } else if (oflag & O_CREAT) != 0 {
        OPEN_ALWAYS
    } else if (oflag & O_TRUNC) != 0 {
        TRUNCATE_EXISTING
    } else {
        OPEN_EXISTING
    };
    // SAFETY: `psz_file` is a NUL-terminated ANSI path provided by FCI.
    let h = unsafe {
        CreateFileA(
            psz_file.cast::<u8>(),
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            creation_disposition,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        if !err.is_null() {
            // SAFETY: `err` is valid when non-null.
            unsafe { *err = GetLastError() as c_int };
        }
        return -1;
    }
    h as isize
}

unsafe extern "C" fn fci_read(
    hf: isize,
    memory: *mut c_void,
    cb: c_uint,
    err: *mut c_int,
    _pv: *mut c_void,
) -> c_uint {
    let mut read: u32 = 0;
    // SAFETY: `hf` is an open Win32 HANDLE and `memory` has `cb` writable bytes.
    let ok = unsafe { ReadFile(hf as HANDLE, memory.cast::<u8>(), cb, &mut read, null_mut()) };
    if ok == 0 {
        if !err.is_null() {
            // SAFETY: `err` is valid when non-null.
            unsafe { *err = GetLastError() as c_int };
        }
        return u32::MAX;
    }
    read
}

unsafe extern "C" fn fci_write(
    hf: isize,
    memory: *mut c_void,
    cb: c_uint,
    err: *mut c_int,
    _pv: *mut c_void,
) -> c_uint {
    let mut written: u32 = 0;
    // SAFETY: `hf` is an open Win32 HANDLE and `memory` has `cb` readable bytes.
    let ok = unsafe {
        WriteFile(
            hf as HANDLE,
            memory.cast::<u8>(),
            cb,
            &mut written,
            null_mut(),
        )
    };
    if ok == 0 {
        if !err.is_null() {
            // SAFETY: `err` is valid when non-null.
            unsafe { *err = GetLastError() as c_int };
        }
        return u32::MAX;
    }
    written
}

unsafe extern "C" fn fci_close(hf: isize, err: *mut c_int, _pv: *mut c_void) -> c_int {
    // SAFETY: `hf` is an open Win32 HANDLE returned by `fci_open` / `fci_get_open_info`.
    let ok = unsafe { CloseHandle(hf as HANDLE) };
    if ok == 0 {
        if !err.is_null() {
            // SAFETY: `err` is valid when non-null.
            unsafe { *err = GetLastError() as c_int };
        }
        return -1;
    }
    0
}

unsafe extern "C" fn fci_seek(
    hf: isize,
    dist: c_long,
    seektype: c_int,
    err: *mut c_int,
    _pv: *mut c_void,
) -> c_long {
    // SAFETY: `hf` is an open Win32 HANDLE; `seektype` (0/1/2) matches FILE_BEGIN/CURRENT/END.
    let pos = unsafe { SetFilePointer(hf as HANDLE, dist, null_mut(), seektype as u32) };
    if pos == INVALID_SET_FILE_POINTER {
        // SAFETY: checking Win32 error state.
        let last_err = unsafe { GetLastError() };
        if last_err != ERROR_SUCCESS {
            if !err.is_null() {
                // SAFETY: `err` is valid when non-null.
                unsafe { *err = last_err as c_int };
            }
            return -1;
        }
    }
    pos as c_long
}

unsafe extern "C" fn fci_delete(psz_file: *mut c_char, err: *mut c_int, _pv: *mut c_void) -> c_int {
    // SAFETY: `psz_file` is a NUL-terminated ANSI path provided by FCI.
    let ok = unsafe { DeleteFileA(psz_file.cast::<u8>()) };
    if ok == 0 {
        if !err.is_null() {
            // SAFETY: `err` is valid when non-null.
            unsafe { *err = GetLastError() as c_int };
        }
        return -1;
    }
    0
}

unsafe extern "C" fn fci_get_temp_file(
    psz_temp_name: *mut c_char,
    cb_temp_name: c_int,
    _pv: *mut c_void,
) -> c_int {
    if psz_temp_name.is_null() || cb_temp_name <= 0 {
        return 0;
    }
    let mut temp_dir = [0u8; 261];
    // SAFETY: `temp_dir` has 261 bytes.
    let len = unsafe { GetTempPathA(temp_dir.len() as u32, temp_dir.as_mut_ptr()) };
    if len == 0 || (len as usize) >= temp_dir.len() {
        return 0;
    }
    let mut temp_file = [0u8; 261];
    let prefix = b"fci\0";
    // SAFETY: `temp_dir` and `prefix` are NUL-terminated; `temp_file` has 261 bytes.
    let res = unsafe {
        GetTempFileNameA(
            temp_dir.as_ptr(),
            prefix.as_ptr(),
            0,
            temp_file.as_mut_ptr(),
        )
    };
    if res == 0 {
        return 0;
    }
    // FCI creates the file itself, so delete the placeholder created by GetTempFileNameA.
    // SAFETY: `temp_file` is a NUL-terminated path created by `GetTempFileNameA`.
    unsafe {
        DeleteFileA(temp_file.as_ptr());
    }
    let nul_pos = temp_file
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(temp_file.len() - 1);
    if nul_pos + 1 > cb_temp_name as usize {
        return 0;
    }
    // SAFETY: destination buffer has `cb_temp_name` >= `nul_pos + 1` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(
            temp_file.as_ptr().cast::<c_char>(),
            psz_temp_name,
            nul_pos + 1,
        );
    }
    1
}

unsafe extern "C" fn fci_file_placed(
    _pccab: *mut FciCcab,
    _psz_file: *mut c_char,
    _cb_file: c_long,
    _f_continuation: c_int,
    _pv: *mut c_void,
) -> c_int {
    0
}

unsafe extern "C" fn fci_get_next_cabinet(
    _pccab: *mut FciCcab,
    _cb_prev_cab: c_ulong,
    _pv: *mut c_void,
) -> c_int {
    0
}

unsafe extern "C" fn fci_status(
    type_status: c_uint,
    _cb1: c_ulong,
    cb2: c_ulong,
    _pv: *mut c_void,
) -> c_long {
    if type_status == STATUS_CABINET {
        return cb2 as c_long;
    }
    0
}

unsafe extern "C" fn fci_get_open_info(
    psz_name: *mut c_char,
    pdate: *mut c_ushort,
    ptime: *mut c_ushort,
    pattribs: *mut c_ushort,
    err: *mut c_int,
    _pv: *mut c_void,
) -> isize {
    // SAFETY: `psz_name` is a NUL-terminated ANSI path provided by FCI.
    let h = unsafe {
        CreateFileA(
            psz_name.cast::<u8>(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        if !err.is_null() {
            // SAFETY: `err` is valid when non-null.
            unsafe { *err = GetLastError() as c_int };
        }
        return -1;
    }
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `h` is a valid file handle.
    if unsafe { GetFileInformationByHandle(h, &mut info) } != 0 {
        let mut local_ft = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut fat_date: u16 = 0;
        let mut fat_time: u16 = 0;
        // SAFETY: valid FILETIME and output pointers.
        unsafe {
            FileTimeToLocalFileTime(&info.ftLastWriteTime, &mut local_ft);
            FileTimeToDosDateTime(&local_ft, &mut fat_date, &mut fat_time);
        }
        if !pdate.is_null() {
            // SAFETY: `pdate` is valid when non-null.
            unsafe { *pdate = fat_date };
        }
        if !ptime.is_null() {
            // SAFETY: `ptime` is valid when non-null.
            unsafe { *ptime = fat_time };
        }
        if !pattribs.is_null() {
            let mask = FILE_ATTRIBUTE_READONLY
                | FILE_ATTRIBUTE_HIDDEN
                | FILE_ATTRIBUTE_SYSTEM
                | FILE_ATTRIBUTE_ARCHIVE;
            // SAFETY: `pattribs` is valid when non-null.
            unsafe { *pattribs = (info.dwFileAttributes & mask) as u16 };
        }
    }
    h as isize
}

// ── Per-interpreter class cache (`gil_local!`) ───────────────────────────────

pyrust_core::gil_local! {
    static MSI_ERROR_CLASS: RefCell<Option<ClassRc>> = const { RefCell::new(None) };
    static DATABASE_CLASS: RefCell<Option<ClassRc>> = const { RefCell::new(None) };
    static VIEW_CLASS: RefCell<Option<ClassRc>> = const { RefCell::new(None) };
    static RECORD_CLASS: RefCell<Option<ClassRc>> = const { RefCell::new(None) };
    static SUMMARY_CLASS: RefCell<Option<ClassRc>> = const { RefCell::new(None) };
}

fn msi_error_msg(msg: impl Into<String>) -> PyError {
    let msg = msg.into();
    match MSI_ERROR_CLASS.with(|slot| slot.borrow().clone()) {
        Some(class) => PyError::raised(instantiate_exception(class, vec![Value::string(msg)])),
        None => PyError::runtime(msg),
    }
}

/// Convert a Win32 MSI status code into an `MSIError`, querying
/// `MsiGetLastErrorRecord()` first just like CPython's `PC/_msi.c::msierror`.
fn msi_status_err(status: u32) -> PyError {
    if status == ERROR_NOT_ENOUGH_MEMORY {
        return PyError::named("MemoryError", "out of memory".to_string());
    }
    // SAFETY: `MsiGetLastErrorRecord` takes no parameters and returns either 0
    // or a handle that must be closed via `MsiCloseHandle`.
    let err_rec = unsafe { MsiGetLastErrorRecord() };
    if err_rec != 0 {
        let mut stack_buf = [0u16; 256];
        let mut len: u32 = stack_buf.len() as u32;
        // SAFETY: `err_rec` is a valid MSI record handle; `stack_buf` holds `len` u16s.
        let fmt_res = unsafe { MsiFormatRecordW(0, err_rec, stack_buf.as_mut_ptr(), &mut len) };
        let formatted = if fmt_res == ERROR_SUCCESS {
            Some(String::from_utf16_lossy(&stack_buf[..len as usize]))
        } else if fmt_res == ERROR_MORE_DATA {
            let mut heap_buf = vec![0u16; len as usize + 1];
            let mut heap_len = heap_buf.len() as u32;
            // SAFETY: `heap_buf` has `heap_len` u16 elements.
            let res2 =
                unsafe { MsiFormatRecordW(0, err_rec, heap_buf.as_mut_ptr(), &mut heap_len) };
            if res2 == ERROR_SUCCESS {
                Some(String::from_utf16_lossy(&heap_buf[..heap_len as usize]))
            } else {
                None
            }
        } else {
            None
        };
        // SAFETY: close the error record handle returned by `MsiGetLastErrorRecord`.
        unsafe {
            MsiCloseHandle(err_rec);
        }
        if let Some(msg) = formatted {
            return msi_error_msg(msg);
        }
    }
    let msg = match status {
        ERROR_FUNCTION_FAILED => "function failed".to_string(),
        ERROR_INVALID_HANDLE => "invalid handle".to_string(),
        ERROR_INVALID_HANDLE_STATE => "invalid handle state".to_string(),
        ERROR_INVALID_PARAMETER => "invalid parameter".to_string(),
        ERROR_CREATE_FAILED => "create failed".to_string(),
        ERROR_ACCESS_DENIED => "access denied".to_string(),
        ERROR_BAD_QUERY_SYNTAX => "bad query syntax".to_string(),
        ERROR_INSTALL_PACKAGE_INVALID => "install package invalid".to_string(),
        ERROR_OPEN_FAILED => "open failed".to_string(),
        other => format!("unknown error {other:x}"),
    };
    msi_error_msg(msg)
}

// ── Handle states (auto-close on drop) ───────────────────────────────────────

struct DatabaseState {
    handle: MsiHandle,
}

impl Drop for DatabaseState {
    fn drop(&mut self) {
        if self.handle != 0 {
            // SAFETY: owned MSIHANDLE not yet closed.
            unsafe {
                MsiCloseHandle(self.handle);
            }
            self.handle = 0;
        }
    }
}

struct ViewState {
    handle: MsiHandle,
}

impl Drop for ViewState {
    fn drop(&mut self) {
        if self.handle != 0 {
            // SAFETY: owned MSIHANDLE not yet closed.
            unsafe {
                MsiCloseHandle(self.handle);
            }
            self.handle = 0;
        }
    }
}

struct RecordState {
    handle: MsiHandle,
}

impl Drop for RecordState {
    fn drop(&mut self) {
        if self.handle != 0 {
            // SAFETY: owned MSIHANDLE not yet closed.
            unsafe {
                MsiCloseHandle(self.handle);
            }
            self.handle = 0;
        }
    }
}

struct SummaryState {
    handle: MsiHandle,
}

impl Drop for SummaryState {
    fn drop(&mut self) {
        if self.handle != 0 {
            // SAFETY: owned MSIHANDLE not yet closed.
            unsafe {
                MsiCloseHandle(self.handle);
            }
            self.handle = 0;
        }
    }
}

fn make_instance<T: 'static>(slot: &'static ClassSlot, type_name: &str, state: T) -> Result<Value> {
    let cls = slot.with(|s| s.borrow().clone()).ok_or_else(|| {
        PyError::runtime(format!("internal: _msi.{type_name} class not initialized"))
    })?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&inst, state)?;
    Ok(inst)
}

fn make_database(handle: MsiHandle) -> Result<Value> {
    make_instance(&DATABASE_CLASS, "Database", DatabaseState { handle })
}

fn make_view(handle: MsiHandle) -> Result<Value> {
    make_instance(&VIEW_CLASS, "View", ViewState { handle })
}

fn make_record(handle: MsiHandle) -> Result<Value> {
    make_instance(&RECORD_CLASS, "Record", RecordState { handle })
}

fn make_summary(handle: MsiHandle) -> Result<Value> {
    make_instance(
        &SUMMARY_CLASS,
        "SummaryInformation",
        SummaryState { handle },
    )
}

// ── String encoding helpers ──────────────────────────────────────────────────

fn encode_wide_nul(s: &str) -> Result<Vec<u16>> {
    let mut wide: Vec<u16> = OsStr::new(s).encode_wide().collect();
    if wide.contains(&0) {
        return Err(PyError::named(
            "ValueError",
            "embedded null character".to_string(),
        ));
    }
    wide.push(0);
    Ok(wide)
}

fn encode_ansi_nul(s: &str) -> Result<Vec<u8>> {
    let wide = encode_wide_nul(s)?;
    if wide.len() == 1 {
        return Ok(vec![0]);
    }
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 slice; query required byte size.
    let needed = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            0,
            wide.as_ptr(),
            wide.len() as i32,
            null_mut(),
            0,
            null(),
            null_mut(),
        )
    };
    if needed <= 0 {
        return Err(PyError::named(
            "ValueError",
            "could not encode path to ANSI".to_string(),
        ));
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: `buf` has `needed` writable bytes.
    let written = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            0,
            wide.as_ptr(),
            wide.len() as i32,
            buf.as_mut_ptr(),
            needed,
            null(),
            null_mut(),
        )
    };
    if written <= 0 {
        return Err(PyError::named(
            "ValueError",
            "could not encode path to ANSI".to_string(),
        ));
    }
    buf.truncate(written as usize);
    if !buf.ends_with(&[0]) {
        buf.push(0);
    }
    Ok(buf)
}

fn check_i32(val: i64, ctx: &str) -> Result<i32> {
    i32::try_from(val).map_err(|_| {
        PyError::named(
            "OverflowError",
            format!("{ctx}: Python int too large to convert to C int"),
        )
    })
}

fn check_u32(val: i64, ctx: &str) -> Result<u32> {
    u32::try_from(val).map_err(|_| {
        if val < 0 {
            msi_status_err(0)
        } else {
            PyError::named(
                "OverflowError",
                format!("{ctx}: Python int too large to convert to C unsigned int"),
            )
        }
    })
}

// ── Module post-load initialization ──────────────────────────────────────────

pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Cache MSIError class so native functions raise the exact exported exception class.
    let err_val = module.borrow().get_attr_value("MSIError");
    if let Some(err_val) = err_val
        && let ValueKind::PyClass(err_cls) = err_val.kind()
    {
        let shared = MSI_ERROR_CLASS.with(|slot| {
            let mut slot = slot.borrow_mut();
            Rc::clone(slot.get_or_insert_with(|| Rc::clone(err_cls)))
        });
        {
            let mut c = shared.borrow_mut();
            c.error_name = Some("_msi.MSIError");
        }
        module
            .borrow_mut()
            .insert_attr("MSIError".to_string(), Value::py_class(shared));
    }

    // Extract internal C-type classes out of `_msi.__dict__` (matching CPython 3.12.3
    // `dir(_msi)` where Database/View/Record/SummaryInformation are internal types).
    let internal_types: &[(&str, &'static str, &'static ClassSlot)] = &[
        ("Database", "_msi.Database", &DATABASE_CLASS),
        ("View", "_msi.View", &VIEW_CLASS),
        ("Record", "_msi.Record", &RECORD_CLASS),
        (
            "SummaryInformation",
            "_msi.SummaryInformation",
            &SUMMARY_CLASS,
        ),
    ];

    let mut m = module.borrow_mut();
    for &(name, qual, slot) in internal_types {
        if let Some(cls_val) = m.remove_attr(name)
            && let ValueKind::PyClass(cls_rc) = cls_val.kind()
        {
            {
                let mut c = cls_rc.borrow_mut();
                c.error_name = Some(qual);
                c.non_subclassable_name = Some(qual);
            }
            slot.with(|s| {
                *s.borrow_mut() = Some(Rc::clone(cls_rc));
            });
        }
    }

    Ok(())
}

// ── Public `_msi` module definition ──────────────────────────────────────────

pyrust_module! {
    constants {
        "__doc__" => Value::string("Documentation"),

        "MSIDBOPEN_READONLY" => Value::int(MSIDBOPEN_READONLY),
        "MSIDBOPEN_TRANSACT" => Value::int(MSIDBOPEN_TRANSACT),
        "MSIDBOPEN_DIRECT" => Value::int(MSIDBOPEN_DIRECT),
        "MSIDBOPEN_CREATE" => Value::int(MSIDBOPEN_CREATE),
        "MSIDBOPEN_CREATEDIRECT" => Value::int(MSIDBOPEN_CREATEDIRECT),
        "MSIDBOPEN_PATCHFILE" => Value::int(MSIDBOPEN_PATCHFILE),

        "MSICOLINFO_NAMES" => Value::int(MSICOLINFO_NAMES),
        "MSICOLINFO_TYPES" => Value::int(MSICOLINFO_TYPES),

        "MSIMODIFY_SEEK" => Value::int(MSIMODIFY_SEEK),
        "MSIMODIFY_REFRESH" => Value::int(MSIMODIFY_REFRESH),
        "MSIMODIFY_INSERT" => Value::int(MSIMODIFY_INSERT),
        "MSIMODIFY_UPDATE" => Value::int(MSIMODIFY_UPDATE),
        "MSIMODIFY_ASSIGN" => Value::int(MSIMODIFY_ASSIGN),
        "MSIMODIFY_REPLACE" => Value::int(MSIMODIFY_REPLACE),
        "MSIMODIFY_MERGE" => Value::int(MSIMODIFY_MERGE),
        "MSIMODIFY_DELETE" => Value::int(MSIMODIFY_DELETE),
        "MSIMODIFY_INSERT_TEMPORARY" => Value::int(MSIMODIFY_INSERT_TEMPORARY),
        "MSIMODIFY_VALIDATE" => Value::int(MSIMODIFY_VALIDATE),
        "MSIMODIFY_VALIDATE_NEW" => Value::int(MSIMODIFY_VALIDATE_NEW),
        "MSIMODIFY_VALIDATE_FIELD" => Value::int(MSIMODIFY_VALIDATE_FIELD),
        "MSIMODIFY_VALIDATE_DELETE" => Value::int(MSIMODIFY_VALIDATE_DELETE),

        "PID_CODEPAGE" => Value::int(PID_CODEPAGE),
        "PID_TITLE" => Value::int(PID_TITLE),
        "PID_SUBJECT" => Value::int(PID_SUBJECT),
        "PID_AUTHOR" => Value::int(PID_AUTHOR),
        "PID_KEYWORDS" => Value::int(PID_KEYWORDS),
        "PID_COMMENTS" => Value::int(PID_COMMENTS),
        "PID_TEMPLATE" => Value::int(PID_TEMPLATE),
        "PID_LASTAUTHOR" => Value::int(PID_LASTAUTHOR),
        "PID_REVNUMBER" => Value::int(PID_REVNUMBER),
        "PID_LASTPRINTED" => Value::int(PID_LASTPRINTED),
        "PID_CREATE_DTM" => Value::int(PID_CREATE_DTM),
        "PID_LASTSAVE_DTM" => Value::int(PID_LASTSAVE_DTM),
        "PID_PAGECOUNT" => Value::int(PID_PAGECOUNT),
        "PID_WORDCOUNT" => Value::int(PID_WORDCOUNT),
        "PID_CHARCOUNT" => Value::int(PID_CHARCOUNT),
        "PID_APPNAME" => Value::int(PID_APPNAME),
        "PID_SECURITY" => Value::int(PID_SECURITY),
    }

    exception MSIError;

    #[py_name = "UuidCreate"]
    fn uuid_create() -> Result<Value> {
        let mut uuid = WinUuid::default();
        // SAFETY: `UuidCreate` writes a 16-byte Win32 UUID into `uuid`.
        let status = unsafe { UuidCreate(&mut uuid) };
        // RPC_S_OK (0) and RPC_S_UUID_LOCAL_ONLY (1824) both produce a valid UUID.
        if status != 0 && status != 1824 {
            return Err(msi_status_err(status));
        }
        let formatted = format!(
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            uuid.data1,
            uuid.data2,
            uuid.data3,
            uuid.data4[0],
            uuid.data4[1],
            uuid.data4[2],
            uuid.data4[3],
            uuid.data4[4],
            uuid.data4[5],
            uuid.data4[6],
            uuid.data4[7],
        );
        Ok(Value::string(formatted))
    }

    #[py_name = "CreateRecord"]
    fn create_record(count: PyIndex) -> Result<Value> {
        let n = count.expect_i64(FN_NAME, "count")?;
        if n < 0 {
            return Err(msi_status_err(0));
        }
        let c = check_u32(n, "CreateRecord")?;
        // SAFETY: `MsiCreateRecord` allocates an MSI record with `c` fields.
        let handle = unsafe { MsiCreateRecord(c) };
        if handle == 0 {
            return Err(msi_status_err(0));
        }
        make_record(handle)
    }

    #[py_name = "OpenDatabase"]
    fn open_database(path: PyStr, persist: PyIndex) -> Result<Value> {
        let wide_path = encode_wide_nul(&path.0)?;
        let persist_i64 = persist.expect_i64(FN_NAME, "persist")?;
        let persist_ptr = persist_i64 as isize as usize as *const u16;
        let mut handle: MsiHandle = 0;
        // SAFETY: `wide_path` is NUL-terminated UTF-16; `persist_ptr` is an
        // MSIDBOPEN_* pseudopointer integer constant per Win32 MSI API.
        let status = unsafe { MsiOpenDatabaseW(wide_path.as_ptr(), persist_ptr, &mut handle) };
        if status != ERROR_SUCCESS {
            return Err(msi_status_err(status));
        }
        make_database(handle)
    }

    #[py_name = "FCICreate"]
    fn fci_create(cabname: PyStr, files: PyValueRef<'_>) -> Result<Value> {
        let normalized_cab = cabname.0.replace('/', "\\");
        let (dir_part, file_part) = match normalized_cab.rfind('\\') {
            Some(idx) => (&normalized_cab[..=idx], &normalized_cab[idx + 1..]),
            None => ("", normalized_cab.as_str()),
        };

        let dir_ansi = encode_ansi_nul(dir_part)?;
        let file_ansi = encode_ansi_nul(file_part)?;
        if dir_ansi.len() > CB_MAX_CAB_PATH {
            return Err(PyError::named(
                "ValueError",
                "path name too long".to_string(),
            ));
        }
        if file_ansi.len() > CB_MAX_CABINET_NAME {
            return Err(PyError::named(
                "ValueError",
                "cabinet name too long".to_string(),
            ));
        }

        // Collect all (src_path, cab_name) pairs up front so Python errors happen
        // before starting FCI callbacks.
        let items = _interp.collect_iterable(files.0)?;
        let mut pairs: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(items.len());
        for item in items {
            let elems = _interp.collect_iterable(&item)?;
            if elems.len() != 2 {
                return Err(PyError::named(
                    "ValueError",
                    "FCICreate file entries must be (source_path, cab_name) pairs".to_string(),
                ));
            }
            let Some(src_str) = elems[0].as_str() else {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "FCICreate source path must be str, not {}",
                        value_type_name_str(&elems[0])
                    ),
                ));
            };
            let Some(cab_str) = elems[1].as_str() else {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "FCICreate cabinet filename must be str, not {}",
                        value_type_name_str(&elems[1])
                    ),
                ));
            };
            let src_norm = src_str.replace('/', "\\");
            pairs.push((encode_ansi_nul(&src_norm)?, encode_ansi_nul(cab_str)?));
        }

        let mut erf = FciErf::default();
        let mut ccab = FciCcab {
            cb: CB_MAX_DISK,
            cb_folder_thresh: 1_000_000,
            cb_reserve_cf_header: 0,
            cb_reserve_cf_folder: 0,
            cb_reserve_cf_data: 0,
            i_cab: 1,
            i_disk: 1,
            f_fail_on_incompressible: 0,
            set_id: 0,
            sz_disk: [0; CB_MAX_DISK_NAME],
            sz_cab: [0; CB_MAX_CABINET_NAME],
            sz_cab_path: [0; CB_MAX_CAB_PATH],
        };
        for (dst, &b) in ccab.sz_cab_path.iter_mut().zip(dir_ansi.iter()) {
            *dst = b as c_char;
        }
        for (dst, &b) in ccab.sz_cab.iter_mut().zip(file_ansi.iter()) {
            *dst = b as c_char;
        }

        // SAFETY: all callbacks have exact `extern "C"` FCI signatures and `erf`/`ccab`
        // live until after `FCIDestroy`.
        let hfci = unsafe {
            FCICreate(
                &mut erf,
                fci_file_placed,
                fci_alloc,
                fci_free,
                fci_open,
                fci_read,
                fci_write,
                fci_close,
                fci_seek,
                fci_delete,
                fci_get_temp_file,
                &mut ccab,
                null_mut(),
            )
        };
        if hfci.is_null() {
            return Err(msi_error_msg(format!(
                "FCI error {} ({})",
                erf.erf_oper, erf.erf_type
            )));
        }

        let mut add_err: Option<PyError> = None;
        for (mut src_bytes, mut cab_bytes) in pairs {
            // SAFETY: `hfci` is a valid FCI context and both buffers are NUL-terminated.
            let ok = unsafe {
                FCIAddFile(
                    hfci,
                    src_bytes.as_mut_ptr().cast::<c_char>(),
                    cab_bytes.as_mut_ptr().cast::<c_char>(),
                    0,
                    fci_get_next_cabinet,
                    fci_status,
                    fci_get_open_info,
                    TCOMP_TYPE_MSZIP,
                )
            };
            if ok == 0 {
                add_err = Some(msi_error_msg(format!(
                    "FCI error {} ({})",
                    erf.erf_oper, erf.erf_type
                )));
                break;
            }
        }

        let flush_ok = if add_err.is_none() {
            // SAFETY: `hfci` is a valid FCI context.
            unsafe { FCIFlushCabinet(hfci, 0, fci_get_next_cabinet, fci_status) }
        } else {
            1
        };

        // SAFETY: always destroy the FCI context to clean up temp files and memory.
        unsafe {
            FCIDestroy(hfci);
        }

        if let Some(err) = add_err {
            return Err(err);
        }
        if flush_ok == 0 {
            return Err(msi_error_msg(format!(
                "FCI error {} ({})",
                erf.erf_oper, erf.erf_type
            )));
        }

        Ok(Value::none())
    }

    #[native_state(DatabaseState)]
    class Database {
        fn __new__(
            #[positional_only] _cls: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "cannot create '_msi.Database' instances".to_string(),
            ))
        }

        #[py_name = "OpenView"]
        fn open_view(#[positional_only] self_val: PyValueRef<'_>, sql: PyStr) -> Result<Value> {
            let db_h = with_native_state::<DatabaseState, _>(self_val.0, "Database", |st| {
                Ok(st.handle)
            })?;
            let wide_sql = encode_wide_nul(&sql.0)?;
            let mut view_h: MsiHandle = 0;
            // SAFETY: `wide_sql` is NUL-terminated UTF-16; `db_h` may be 0 (MSI returns
            // ERROR_INVALID_HANDLE cleanly).
            let status = unsafe { MsiDatabaseOpenViewW(db_h, wide_sql.as_ptr(), &mut view_h) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            make_view(view_h)
        }

        #[py_name = "Commit"]
        fn commit(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let db_h = with_native_state::<DatabaseState, _>(self_val.0, "Database", |st| {
                Ok(st.handle)
            })?;
            // SAFETY: `db_h` is an MSIHANDLE (or 0, yielding ERROR_INVALID_HANDLE).
            let status = unsafe { MsiDatabaseCommit(db_h) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }

        #[py_name = "GetSummaryInformation"]
        fn get_summary_information(
            #[positional_only] self_val: PyValueRef<'_>,
            count: PyIndex,
        ) -> Result<Value> {
            let db_h = with_native_state::<DatabaseState, _>(self_val.0, "Database", |st| {
                Ok(st.handle)
            })?;
            let cnt = check_u32(
                count.expect_i64(FN_NAME, "count")?,
                "GetSummaryInformation",
            )?;
            let mut si_h: MsiHandle = 0;
            // SAFETY: `db_h` is an open database handle (or 0 -> error); path is NULL.
            let status = unsafe { MsiGetSummaryInformationW(db_h, null(), cnt, &mut si_h) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            make_summary(si_h)
        }

        #[py_name = "Close"]
        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            with_native_state_mut::<DatabaseState, _>(self_val.0, "Database", |st| {
                if st.handle != 0 {
                    // SAFETY: owned MSIHANDLE closed once and cleared.
                    let status = unsafe { MsiCloseHandle(st.handle) };
                    st.handle = 0;
                    if status != ERROR_SUCCESS {
                        return Err(msi_status_err(status));
                    }
                }
                Ok(Value::none())
            })
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            _exc_type: PyValue,
            _exc_val: PyValue,
            _exc_tb: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            let _ = with_native_state_mut::<DatabaseState, _>(self_val.0, "Database", |st| {
                if st.handle != 0 {
                    // SAFETY: owned MSIHANDLE closed on context exit.
                    unsafe {
                        MsiCloseHandle(st.handle);
                    }
                    st.handle = 0;
                }
                Ok(())
            });
            Ok(Value::bool_(false))
        }
    }

    #[native_state(ViewState)]
    class View {
        fn __new__(
            #[positional_only] _cls: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "cannot create '_msi.View' instances".to_string(),
            ))
        }

        #[py_name = "Execute"]
        fn execute(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(PyValue(Value::none()))] params: PyValue,
        ) -> Result<Value> {
            let view_h =
                with_native_state::<ViewState, _>(self_val.0, "View", |st| Ok(st.handle))?;
            let param_h = if params.0.is_none() {
                0
            } else if has_native_state::<RecordState>(&params.0) {
                with_native_state::<RecordState, _>(&params.0, "Record", |st| Ok(st.handle))?
            } else {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "Execute argument must be Record or None, not {}",
                        value_type_name_str(&params.0)
                    ),
                ));
            };
            // SAFETY: `view_h` and `param_h` (0 or valid Record handle) are valid MSIHANDLES.
            let status = unsafe { MsiViewExecute(view_h, param_h) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }

        #[py_name = "GetColumnInfo"]
        fn get_column_info(
            #[positional_only] self_val: PyValueRef<'_>,
            kind: PyIndex,
        ) -> Result<Value> {
            let view_h =
                with_native_state::<ViewState, _>(self_val.0, "View", |st| Ok(st.handle))?;
            let k = check_u32(kind.expect_i64(FN_NAME, "kind")?, "GetColumnInfo")?;
            let mut rec_h: MsiHandle = 0;
            // SAFETY: `view_h` is a valid MSI View handle.
            let status = unsafe { MsiViewGetColumnInfo(view_h, k, &mut rec_h) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            make_record(rec_h)
        }

        #[py_name = "Fetch"]
        fn fetch(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let view_h =
                with_native_state::<ViewState, _>(self_val.0, "View", |st| Ok(st.handle))?;
            let mut rec_h: MsiHandle = 0;
            // SAFETY: `view_h` is a valid MSI View handle.
            let status = unsafe { MsiViewFetch(view_h, &mut rec_h) };
            if status == ERROR_NO_MORE_ITEMS {
                return Ok(Value::none());
            }
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            make_record(rec_h)
        }

        #[py_name = "Modify"]
        fn modify(
            #[positional_only] self_val: PyValueRef<'_>,
            kind: PyIndex,
            data: PyValueRef<'_>,
        ) -> Result<Value> {
            let view_h =
                with_native_state::<ViewState, _>(self_val.0, "View", |st| Ok(st.handle))?;
            let k = check_i32(kind.expect_i64(FN_NAME, "kind")?, "Modify")?;
            if !has_native_state::<RecordState>(data.0) {
                return Err(PyError::named(
                    "TypeError",
                    format!(
                        "Modify argument 2 must be Record, not {}",
                        value_type_name_str(data.0)
                    ),
                ));
            }
            let rec_h = with_native_state::<RecordState, _>(data.0, "Record", |st| Ok(st.handle))?;
            // SAFETY: `view_h` and `rec_h` are valid MSIHANDLES.
            let status = unsafe { MsiViewModify(view_h, k, rec_h) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }

        #[py_name = "Close"]
        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let view_h =
                with_native_state::<ViewState, _>(self_val.0, "View", |st| Ok(st.handle))?;
            // SAFETY: `MsiViewClose` releases the view's query result set (matching CPython).
            let status = unsafe { MsiViewClose(view_h) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(self_val.0.clone())
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            _exc_type: PyValue,
            _exc_val: PyValue,
            _exc_tb: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            let _ = with_native_state_mut::<ViewState, _>(self_val.0, "View", |st| {
                if st.handle != 0 {
                    // SAFETY: close active view cursor and release MSIHANDLE on context exit.
                    unsafe {
                        MsiViewClose(st.handle);
                        MsiCloseHandle(st.handle);
                    }
                    st.handle = 0;
                }
                Ok(())
            });
            Ok(Value::bool_(false))
        }
    }

    #[native_state(RecordState)]
    class Record {
        fn __new__(
            #[positional_only] _cls: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "cannot create '_msi.Record' instances".to_string(),
            ))
        }

        #[py_name = "GetFieldCount"]
        fn get_field_count(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let rec_h =
                with_native_state::<RecordState, _>(self_val.0, "Record", |st| Ok(st.handle))?;
            // SAFETY: `rec_h` is a valid MSI Record handle.
            let count = unsafe { MsiRecordGetFieldCount(rec_h) };
            if count == u32::MAX {
                return Err(msi_status_err(ERROR_INVALID_HANDLE));
            }
            Ok(Value::int(i64::from(count)))
        }

        #[py_name = "GetInteger"]
        fn get_integer(
            #[positional_only] self_val: PyValueRef<'_>,
            field: PyIndex,
        ) -> Result<Value> {
            let rec_h =
                with_native_state::<RecordState, _>(self_val.0, "Record", |st| Ok(st.handle))?;
            let f = check_u32(field.expect_i64(FN_NAME, "field")?, "GetInteger")?;
            // SAFETY: `rec_h` is a valid MSI Record handle.
            let val = unsafe { MsiRecordGetInteger(rec_h, f) };
            if val == MSI_NULL_INTEGER {
                return Err(msi_error_msg(
                    "could not convert record field to integer",
                ));
            }
            Ok(Value::int(i64::from(val)))
        }

        #[py_name = "GetString"]
        fn get_string(
            #[positional_only] self_val: PyValueRef<'_>,
            field: PyIndex,
        ) -> Result<Value> {
            let rec_h =
                with_native_state::<RecordState, _>(self_val.0, "Record", |st| Ok(st.handle))?;
            let f = check_u32(field.expect_i64(FN_NAME, "field")?, "GetString")?;
            let mut stack_buf = [0u16; 256];
            let mut len = stack_buf.len() as u32;
            // SAFETY: `rec_h` is a valid MSI Record handle; `stack_buf` holds `len` u16s.
            let status = unsafe { MsiRecordGetStringW(rec_h, f, stack_buf.as_mut_ptr(), &mut len) };
            if status == ERROR_SUCCESS {
                return Ok(Value::string(String::from_utf16_lossy(
                    &stack_buf[..len as usize],
                )));
            }
            if status == ERROR_MORE_DATA {
                let mut heap_buf = vec![0u16; len as usize + 1];
                let mut heap_len = heap_buf.len() as u32;
                // SAFETY: `heap_buf` has `heap_len` u16 elements.
                let status2 =
                    unsafe { MsiRecordGetStringW(rec_h, f, heap_buf.as_mut_ptr(), &mut heap_len) };
                if status2 != ERROR_SUCCESS {
                    return Err(msi_status_err(status2));
                }
                return Ok(Value::string(String::from_utf16_lossy(
                    &heap_buf[..heap_len as usize],
                )));
            }
            Err(msi_status_err(status))
        }

        #[py_name = "SetString"]
        fn set_string(
            #[positional_only] self_val: PyValueRef<'_>,
            field: PyIndex,
            value: PyStr,
        ) -> Result<Value> {
            let rec_h =
                with_native_state::<RecordState, _>(self_val.0, "Record", |st| Ok(st.handle))?;
            let f = check_u32(field.expect_i64(FN_NAME, "field")?, "SetString")?;
            let wide = encode_wide_nul(&value.0)?;
            // SAFETY: `rec_h` is valid; `wide` is NUL-terminated UTF-16.
            let status = unsafe { MsiRecordSetStringW(rec_h, f, wide.as_ptr()) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }

        #[py_name = "SetStream"]
        fn set_stream(
            #[positional_only] self_val: PyValueRef<'_>,
            field: PyIndex,
            value: PyStr,
        ) -> Result<Value> {
            let rec_h =
                with_native_state::<RecordState, _>(self_val.0, "Record", |st| Ok(st.handle))?;
            let f = check_u32(field.expect_i64(FN_NAME, "field")?, "SetStream")?;
            let wide = encode_wide_nul(&value.0)?;
            // SAFETY: `rec_h` is valid; `wide` is NUL-terminated UTF-16 path.
            let status = unsafe { MsiRecordSetStreamW(rec_h, f, wide.as_ptr()) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }

        #[py_name = "SetInteger"]
        fn set_integer(
            #[positional_only] self_val: PyValueRef<'_>,
            field: PyIndex,
            value: PyIndex,
        ) -> Result<Value> {
            let rec_h =
                with_native_state::<RecordState, _>(self_val.0, "Record", |st| Ok(st.handle))?;
            let f = check_u32(field.expect_i64(FN_NAME, "field")?, "SetInteger")?;
            let v = check_i32(value.expect_i64(FN_NAME, "value")?, "SetInteger")?;
            // SAFETY: `rec_h` is a valid MSI Record handle.
            let status = unsafe { MsiRecordSetInteger(rec_h, f, v) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }

        #[py_name = "ClearData"]
        fn clear_data(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let rec_h =
                with_native_state::<RecordState, _>(self_val.0, "Record", |st| Ok(st.handle))?;
            // SAFETY: `rec_h` is a valid MSI Record handle.
            let status = unsafe { MsiRecordClearData(rec_h) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }
    }

    #[native_state(SummaryState)]
    class SummaryInformation {
        fn __new__(
            #[positional_only] _cls: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "cannot create '_msi.SummaryInformation' instances".to_string(),
            ))
        }

        #[py_name = "GetProperty"]
        fn get_property(
            #[positional_only] self_val: PyValueRef<'_>,
            field: PyIndex,
        ) -> Result<Value> {
            let si_h = with_native_state::<SummaryState, _>(
                self_val.0,
                "SummaryInformation",
                |st| Ok(st.handle),
            )?;
            let f = check_u32(field.expect_i64(FN_NAME, "field")?, "GetProperty")?;
            let mut data_type: u32 = 0;
            let mut int_val: i32 = 0;
            let mut filetime = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let mut buf = vec![0u8; 256];
            let mut buf_len = buf.len() as u32;
            // SAFETY: `si_h` is a valid SummaryInformation handle; output buffers are valid.
            let mut status = unsafe {
                MsiSummaryInfoGetPropertyA(
                    si_h,
                    f,
                    &mut data_type,
                    &mut int_val,
                    &mut filetime,
                    buf.as_mut_ptr(),
                    &mut buf_len,
                )
            };
            if status == ERROR_MORE_DATA {
                buf.resize(buf_len as usize + 1, 0);
                buf_len = buf.len() as u32;
                // SAFETY: `buf` resized to accommodate `buf_len` bytes.
                status = unsafe {
                    MsiSummaryInfoGetPropertyA(
                        si_h,
                        f,
                        &mut data_type,
                        &mut int_val,
                        &mut filetime,
                        buf.as_mut_ptr(),
                        &mut buf_len,
                    )
                };
            }
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            match data_type {
                VT_EMPTY => Ok(Value::none()),
                VT_I2 | VT_I4 => Ok(Value::int(i64::from(int_val))),
                VT_LPSTR => {
                    buf.truncate(buf_len as usize);
                    Ok(Value::bytes(buf))
                }
                VT_FILETIME => Err(PyError::named(
                    "NotImplementedError",
                    "FILETIME result is not supported".to_string(),
                )),
                other => Err(PyError::named(
                    "NotImplementedError",
                    format!("result of type {other} is not supported"),
                )),
            }
        }

        #[py_name = "GetPropertyCount"]
        fn get_property_count(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let si_h = with_native_state::<SummaryState, _>(
                self_val.0,
                "SummaryInformation",
                |st| Ok(st.handle),
            )?;
            let mut count: u32 = 0;
            // SAFETY: `si_h` is a valid SummaryInformation handle.
            let status = unsafe { MsiSummaryInfoGetPropertyCount(si_h, &mut count) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::int(i64::from(count)))
        }

        #[py_name = "SetProperty"]
        fn set_property(
            #[positional_only] self_val: PyValueRef<'_>,
            field: PyIndex,
            value: PyValueRef<'_>,
        ) -> Result<Value> {
            let si_h = with_native_state::<SummaryState, _>(
                self_val.0,
                "SummaryInformation",
                |st| Ok(st.handle),
            )?;
            let f = check_u32(field.expect_i64(FN_NAME, "field")?, "SetProperty")?;
            let status = if let Some(s) = value.0.as_str() {
                let wide = encode_wide_nul(s)?;
                // SAFETY: `wide` is NUL-terminated UTF-16.
                unsafe {
                    MsiSummaryInfoSetPropertyW(si_h, f, VT_LPSTR, 0, null(), wide.as_ptr())
                }
            } else if matches!(
                value.0.kind(),
                ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Bool(_)
            ) {
                let idx = PyIndex::try_from_value_with_interp(_interp, value.0, FN_NAME, "value")?;
                let v = check_i32(idx.expect_i64(FN_NAME, "value")?, "SetProperty")?;
                let vt = if f == PID_CODEPAGE as u32 {
                    VT_I2
                } else {
                    VT_I4
                };
                // SAFETY: setting integer property with validated `vt` and `v`.
                unsafe { MsiSummaryInfoSetPropertyW(si_h, f, vt, v, null(), null()) }
            } else {
                return Err(PyError::named(
                    "TypeError",
                    "unsupported type".to_string(),
                ));
            };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }

        #[py_name = "Persist"]
        fn persist(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let si_h = with_native_state::<SummaryState, _>(
                self_val.0,
                "SummaryInformation",
                |st| Ok(st.handle),
            )?;
            // SAFETY: `si_h` is a valid SummaryInformation handle.
            let status = unsafe { MsiSummaryInfoPersist(si_h) };
            if status != ERROR_SUCCESS {
                return Err(msi_status_err(status));
            }
            Ok(Value::none())
        }
    }
}
