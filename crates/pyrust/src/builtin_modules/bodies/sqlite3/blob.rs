//! `sqlite3.Blob` (`Modules/_sqlite/blob.c`): incremental BLOB I/O.

use std::cell::Cell;
use std::ffi::{CString, c_int, c_void};
use std::ptr;
use std::rc::Rc;

use rusqlite::ffi;

use super::args::{self, Clinic, c_int, c_int64, c_str, type_error, value_error};
use super::connection::{self, ConnInner};
use super::engine::{self, Exc, db_error_or, sqlite_exc, state};
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

/// The native part of a `sqlite3.Blob`.
pub(super) struct BlobInner {
    /// The owning `sqlite3.Connection` instance.
    connection: Value,
    blob: Cell<*mut ffi::sqlite3_blob>,
    offset: Cell<c_int>,
}

impl BlobInner {
    /// `close_blob`.
    pub(super) fn close(&self) {
        let blob = self.blob.replace(ptr::null_mut());
        if !blob.is_null() {
            // SAFETY: `blob` was a live handle owned by `self`.
            unsafe { ffi::sqlite3_blob_close(blob) };
        }
    }
}

impl Drop for BlobInner {
    fn drop(&mut self) {
        self.close();
    }
}

/// Native state of a `sqlite3.Blob` instance.
pub(super) struct BlobState(Rc<BlobInner>);

fn inner(value: &Value) -> Result<Rc<BlobInner>> {
    try_with_native_state::<BlobState, _>(value, |st| Rc::clone(&st.0)).ok_or_else(|| {
        type_error(format!(
            "descriptor requires a 'sqlite3.Blob' object but received a '{}'",
            value_type_name_str(value)
        ))
    })
}

/// The connection checks shared by every blob method.
fn check_conn(blob: &BlobInner) -> Result<(Rc<ConnInner>, *mut ffi::sqlite3)> {
    let conn = connection::initialized(&blob.connection)?;
    let db = conn.check_open()?;
    conn.check_thread()?;
    Ok((conn, db))
}

/// `check_blob`: the live blob and its connection's handle.
fn check_blob(value: &Value) -> Result<(Rc<BlobInner>, *mut ffi::sqlite3_blob, *mut ffi::sqlite3)> {
    let blob = inner(value)?;
    let (_, db) = check_conn(&blob)?;
    let handle = blob.blob.get();
    if handle.is_null() {
        return Err(sqlite_exc(
            Exc::ProgrammingError,
            "Cannot operate on a closed blob.",
        ));
    }
    Ok((blob, handle, db))
}

fn blob_len(handle: *mut ffi::sqlite3_blob) -> c_int {
    // SAFETY: `handle` is live.
    unsafe { ffi::sqlite3_blob_bytes(handle) }
}

/// `read_multiple`.
fn read(
    interp: &mut Interpreter,
    handle: *mut ffi::sqlite3_blob,
    db: *mut ffi::sqlite3,
    length: usize,
    offset: usize,
) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; length];
    if length == 0 {
        return Ok(buf);
    }
    // SAFETY: `handle` is live; `buf` holds `length` bytes.
    let rc = unsafe {
        ffi::sqlite3_blob_read(
            handle,
            buf.as_mut_ptr().cast::<c_void>(),
            length as c_int,
            offset as c_int,
        )
    };
    if rc != ffi::SQLITE_OK {
        return Err(db_error_or(interp, db, rc));
    }
    Ok(buf)
}

/// `inner_write`.
fn write(
    interp: &mut Interpreter,
    handle: *mut ffi::sqlite3_blob,
    db: *mut ffi::sqlite3,
    data: &[u8],
    offset: usize,
) -> Result<()> {
    let remaining = (blob_len(handle) as usize).saturating_sub(offset);
    if data.len() > remaining {
        return Err(value_error("data longer than blob length"));
    }
    if data.is_empty() {
        return Ok(());
    }
    // SAFETY: `handle` is live; `data` holds `data.len()` bytes.
    let rc = unsafe {
        ffi::sqlite3_blob_write(
            handle,
            data.as_ptr().cast::<c_void>(),
            data.len() as c_int,
            offset as c_int,
        )
    };
    if rc != ffi::SQLITE_OK {
        return Err(db_error_or(interp, db, rc));
    }
    Ok(())
}

/// `Connection.blobopen(table, column, row, /, *, readonly=False,
/// name='main')`.
pub(super) fn open(
    interp: &mut Interpreter,
    connection_value: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "blobopen",
        params: &["table", "column", "row", "readonly", "name"],
        posonly: 3,
        required: 3,
        maxpos: 3,
    };
    let mut b = SIG.bind(args)?;
    let table = c_str("blobopen", "1", &b.req(0))?;
    let column = c_str("blobopen", "2", &b.req(1))?;
    let row = c_int64(interp, &b.req(2))?;
    let readonly = match b.opt(3) {
        Some(v) => args::c_bool(interp, &v)?,
        None => false,
    };
    let name = match b.opt(4) {
        Some(v) => c_str("blobopen", "'name'", &v)?,
        None => "main".to_string(),
    };
    let (conn, db) = connection::checked(connection_value)?;
    let to_c = |s: &str| CString::new(s).map_err(|_| value_error("embedded null character"));
    let (c_name, c_table, c_column) = (to_c(&name)?, to_c(&table)?, to_c(&column)?);
    let mut handle: *mut ffi::sqlite3_blob = ptr::null_mut();
    // SAFETY: `db` is live; strings are NUL-terminated.
    let rc = unsafe {
        ffi::sqlite3_blob_open(
            db,
            c_name.as_ptr(),
            c_table.as_ptr(),
            c_column.as_ptr(),
            row,
            c_int::from(!readonly),
            &mut handle,
        )
    };
    if rc == ffi::SQLITE_MISUSE {
        return Err(sqlite_exc(Exc::InterfaceError, engine::errstr(rc)));
    }
    if rc != ffi::SQLITE_OK {
        return Err(db_error_or(interp, db, rc));
    }
    let blob = Rc::new(BlobInner {
        connection: connection_value.clone(),
        blob: Cell::new(handle),
        offset: Cell::new(0),
    });
    conn.register_blob(&blob);
    let instance = super::new_instance(&state()?.blob_type);
    set_native_state(&instance, BlobState(blob))?;
    Ok(instance)
}

/// `Blob.close()`.
pub(super) fn close(this: &Value) -> Result<()> {
    let blob = inner(this)?;
    check_conn(&blob)?;
    blob.close();
    Ok(())
}

/// `Blob.read(length=-1, /)`.
pub(super) fn read_method(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "read",
        params: &["length"],
        posonly: 1,
        required: 0,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let mut length = match b.opt(0) {
        Some(v) => c_int(interp, &v)?,
        None => -1,
    };
    let (blob, handle, db) = check_blob(this)?;
    let max_read = blob_len(handle) - blob.offset.get();
    if length < 0 || length > max_read {
        length = max_read;
    }
    if length <= 0 {
        return Ok(Value::bytes(Vec::new()));
    }
    let data = read(
        interp,
        handle,
        db,
        length as usize,
        blob.offset.get() as usize,
    )?;
    blob.offset.set(blob.offset.get() + length);
    Ok(Value::bytes(data))
}

/// `Blob.write(data, /)`.
pub(super) fn write_method(
    interp: &mut Interpreter,
    this: &Value,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "write",
        params: &["data"],
        posonly: 1,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let data = buffer_arg(interp, &b.req(0))?;
    let (blob, handle, db) = check_blob(this)?;
    write(interp, handle, db, &data, blob.offset.get() as usize)?;
    blob.offset.set(blob.offset.get() + data.len() as c_int);
    Ok(())
}

/// A `Py_buffer` argument.
fn buffer_arg(interp: &mut Interpreter, value: &Value) -> Result<Vec<u8>> {
    match engine::classify(interp, value)? {
        engine::SqlValue::Blob(bytes) if !matches!(value.kind(), ValueKind::Str(_)) => Ok(bytes),
        _ => Err(type_error(format!(
            "a bytes-like object is required, not '{}'",
            value_type_name_str(value)
        ))),
    }
}

/// `Blob.seek(offset, origin=0, /)`.
pub(super) fn seek(interp: &mut Interpreter, this: &Value, args: &[ExpandedCallArg]) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "seek",
        params: &["offset", "origin"],
        posonly: 2,
        required: 1,
        maxpos: 2,
    };
    let mut b = SIG.bind(args)?;
    let mut offset = c_int(interp, &b.req(0))?;
    let origin = match b.opt(1) {
        Some(v) => c_int(interp, &v)?,
        None => 0,
    };
    let (blob, handle, _) = check_blob(this)?;
    let len = blob_len(handle);
    let overflow = || {
        PyError::named(
            "OverflowError",
            "seek offset results in overflow".to_string(),
        )
    };
    match origin {
        0 => {}
        1 => offset = offset.checked_add(blob.offset.get()).ok_or_else(overflow)?,
        2 => offset = offset.checked_add(len).ok_or_else(overflow)?,
        _ => {
            return Err(value_error(
                "'origin' should be os.SEEK_SET, os.SEEK_CUR, or os.SEEK_END",
            ));
        }
    }
    if offset < 0 || offset > len {
        return Err(value_error("offset out of blob range"));
    }
    blob.offset.set(offset);
    Ok(())
}

/// `Blob.tell()`.
pub(super) fn tell(this: &Value) -> Result<Value> {
    let (blob, _, _) = check_blob(this)?;
    Ok(Value::int(i64::from(blob.offset.get())))
}

/// `Blob.__enter__()`.
pub(super) fn enter(this: &Value) -> Result<Value> {
    check_blob(this)?;
    Ok(this.clone())
}

/// `Blob.__exit__(type, val, tb, /)`.
pub(super) fn exit(this: &Value, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "__exit__",
        params: &["type", "val", "tb"],
        posonly: 3,
        required: 3,
        maxpos: 3,
    };
    SIG.bind(args)?;
    let (blob, _, _) = check_blob(this)?;
    blob.close();
    Ok(Value::bool_(false))
}

/// `Blob.__len__`.
pub(super) fn len(this: &Value) -> Result<Value> {
    let (_, handle, _) = check_blob(this)?;
    Ok(Value::int(i64::from(blob_len(handle))))
}

fn is_slice(value: &Value) -> bool {
    value_type_name_str(value) == "slice"
}

/// `get_subscript_index`.
fn subscript_index(interp: &mut Interpreter, item: &Value, len: c_int) -> Result<usize> {
    let index = interp.value_to_index(item, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            value_type_name_str(v)
        ))
    })?;
    let mut i = match index.kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        _ => {
            return Err(PyError::named(
                "IndexError",
                format!(
                    "cannot fit '{}' into an index-sized integer",
                    value_type_name_str(item)
                ),
            ));
        }
    };
    if i < 0 {
        i += i64::from(len);
    }
    if i < 0 || i >= i64::from(len) {
        return Err(PyError::named(
            "IndexError",
            "Blob index out of range".to_string(),
        ));
    }
    Ok(i as usize)
}

/// `(start, stop, step, slicelen)` of `slice.indices(len)`.
fn slice_info(
    interp: &mut Interpreter,
    item: &Value,
    len: c_int,
) -> Result<(i64, i64, i64, usize)> {
    let indices = interp.get_attr(item, "indices")?;
    let result = engine::call(interp, indices, &[Value::int(i64::from(len))])?;
    let parts = result.as_tuple().map(<[Value]>::to_vec).unwrap_or_default();
    let get = |i: usize| parts.get(i).and_then(Value::as_int).unwrap_or(0);
    let (start, stop, step) = (get(0), get(1), get(2));
    let slicelen = if step > 0 && stop > start {
        ((stop - start - 1) / step + 1) as usize
    } else if step < 0 && stop < start {
        ((start - stop - 1) / (-step) + 1) as usize
    } else {
        0
    };
    Ok((start, stop, step, slicelen))
}

fn has_index(interp: &mut Interpreter, value: &Value) -> bool {
    args::is_int(value) || matches!(interp.try_value_to_index(value), Ok(Some(_)))
}

/// `Blob.__getitem__`.
pub(super) fn getitem(interp: &mut Interpreter, this: &Value, item: &Value) -> Result<Value> {
    let (_, handle, db) = check_blob(this)?;
    let len = blob_len(handle);
    if has_index(interp, item) {
        let i = subscript_index(interp, item, len)?;
        let data = read(interp, handle, db, 1, i)?;
        return Ok(Value::int(i64::from(data[0])));
    }
    if is_slice(item) {
        let (start, stop, step, slicelen) = slice_info(interp, item, len)?;
        if step == 1 {
            return Ok(Value::bytes(read(
                interp,
                handle,
                db,
                slicelen,
                start as usize,
            )?));
        }
        // `subscript_slice` reads `stop - start` bytes from `start`, which
        // is negative for a reversed slice.
        let chunk = read(interp, handle, db, span(start, stop)?, start as usize)?;
        let mut out = Vec::with_capacity(slicelen);
        let mut idx = 0i64;
        for _ in 0..slicelen {
            out.push(chunk.get(idx as usize).copied().unwrap_or(0));
            idx += step;
        }
        return Ok(Value::bytes(out));
    }
    Err(type_error("Blob indices must be integers"))
}

/// `Blob.__setitem__` / `Blob.__delitem__` (`value` is `None` for deletion).
pub(super) fn setitem(
    interp: &mut Interpreter,
    this: &Value,
    item: &Value,
    value: Option<&Value>,
) -> Result<()> {
    let (_, handle, db) = check_blob(this)?;
    let len = blob_len(handle);
    if has_index(interp, item) {
        let Some(value) = value else {
            return Err(type_error("Blob doesn't support item deletion"));
        };
        if !args::is_int(value) {
            return Err(type_error(format!(
                "'{}' object cannot be interpreted as an integer",
                value_type_name_str(value)
            )));
        }
        let i = subscript_index(interp, item, len)?;
        let byte = match value.kind() {
            ValueKind::Int(n) => n,
            ValueKind::Bool(b) => i64::from(b),
            _ => crate::interpreter::builtin_data_backing(value)
                .and_then(|b| b.as_int())
                .unwrap_or(-1),
        };
        if !(0..=255).contains(&byte) {
            return Err(value_error("byte must be in range(0, 256)"));
        }
        return write(interp, handle, db, &[byte as u8], i);
    }
    if is_slice(item) {
        let Some(value) = value else {
            return Err(type_error("Blob doesn't support slice deletion"));
        };
        let (start, stop, step, slicelen) = slice_info(interp, item, len)?;
        if slicelen == 0 {
            return Ok(());
        }
        let data = buffer_arg(interp, value)?;
        if data.len() != slicelen {
            return Err(PyError::named(
                "IndexError",
                "Blob slice assignment is wrong size".to_string(),
            ));
        }
        if step == 1 {
            return write(interp, handle, db, &data, start as usize);
        }
        // `ass_subscript_slice` rewrites the `stop - start` bytes from
        // `start` (negative, hence a `SystemError`, for a reversed slice).
        let mut chunk = read(interp, handle, db, span(start, stop)?, start as usize)?;
        let mut idx = 0i64;
        for byte in data {
            if let Some(slot) = chunk.get_mut(idx as usize) {
                *slot = byte;
            }
            idx += step;
        }
        return write(interp, handle, db, &chunk, start as usize);
    }
    Err(type_error("Blob indices must be integers"))
}

/// `stop - start` as a byte count; CPython passes a negative difference to
/// `PyBytes_FromStringAndSize`, which raises `SystemError`.
fn span(start: i64, stop: i64) -> Result<usize> {
    if stop < start {
        return Err(PyError::named(
            "SystemError",
            "Negative size passed to PyBytes_FromStringAndSize".to_string(),
        ));
    }
    Ok((stop - start) as usize)
}

/// `Blob()` cannot be instantiated from Python.
pub(super) fn cannot_create() -> PyError {
    type_error("cannot create 'sqlite3.Blob' instances")
}
