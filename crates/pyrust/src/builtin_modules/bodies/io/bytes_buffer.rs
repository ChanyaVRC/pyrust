//! Byte-oriented buffer policy for `io.BytesIO`.
//!
//! The `io` module facade owns Python argument validation and closed-stream
//! errors. This module owns byte cursor semantics and mutations of the `_buf` /
//! `_pos` instance state.
//!
//! Every read path resolves `_buf` once and slices only the requested range
//! under a short `borrow()`, so a read costs `O(bytes returned)` rather than
//! `O(buffer length)`; only `getvalue()` copies the whole buffer.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_builtins::bytearray::ByteArrayBuffer;

use crate::error::{PyError, Result};
use crate::value::{PyInstance, Value};

use super::{get_pos, set_pos};

pub(super) fn initialize(inst: &Rc<RefCell<PyInstance>>, initial: Vec<u8>) {
    let mut attrs = inst.borrow_mut();
    attrs
        .attrs
        .insert_slot("_buf", pyrust_builtins::bytearray::bytearray(initial));
    attrs.attrs.insert_slot("_pos", Value::int(0));
    attrs.attrs.insert_slot("_closed", Value::bool_(false));
}

pub(super) fn buffer_handle(
    inst: &Rc<RefCell<PyInstance>>,
    fn_name: &str,
) -> Result<ByteArrayBuffer> {
    inst.borrow()
        .attrs
        .get_slot("_buf")
        .and_then(pyrust_builtins::bytearray::as_bytearray_buffer)
        .ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!("{fn_name}() BytesIO object is not initialized"),
            )
        })
}

pub(super) fn check_no_exports(inst: &Rc<RefCell<PyInstance>>) -> Result<()> {
    if let Some((_, exports)) = inst
        .borrow()
        .attrs
        .get_slot("_buf")
        .and_then(pyrust_builtins::bytearray::as_bytearray_buffer)
    {
        pyrust_builtins::bytearray::check_resizable(&exports)?;
    }
    Ok(())
}

/// Full copy of the buffer; only `getvalue()` needs this.
pub(super) fn contents(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<Vec<u8>> {
    let (data, _) = buffer_handle(inst, fn_name)?;
    let snap = data.borrow().clone();
    Ok(snap)
}

fn buffer_len(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<usize> {
    let (data, _) = buffer_handle(inst, fn_name)?;
    let len = data.borrow().len();
    Ok(len)
}

/// Clamp the stored cursor to the buffer length.
fn clamp_start(position: i64, total: usize) -> usize {
    usize::try_from(position).unwrap_or(usize::MAX).min(total)
}

/// CPython only advances the cursor when it is not already past EOF.
fn advance_cursor(inst: &Rc<RefCell<PyInstance>>, position: i64, total: usize, new_pos: usize) {
    if position <= total as i64 {
        set_pos(inst, new_pos as i64);
    }
}

pub(super) fn read(
    inst: &Rc<RefCell<PyInstance>>,
    size: Option<usize>,
    fn_name: &str,
) -> Result<Vec<u8>> {
    let (data, _) = buffer_handle(inst, fn_name)?;
    let position = get_pos(inst);
    let (result, total, end) = {
        let buffer = data.borrow();
        let total = buffer.len();
        let start = clamp_start(position, total);
        let end = match size {
            None => total,
            Some(size) => start.saturating_add(size).min(total),
        };
        (buffer[start..end].to_vec(), total, end)
    };
    advance_cursor(inst, position, total, end);
    Ok(result)
}

pub(super) fn read_line(
    inst: &Rc<RefCell<PyInstance>>,
    size_limit: Option<usize>,
    fn_name: &str,
) -> Result<Vec<u8>> {
    let (data, _) = buffer_handle(inst, fn_name)?;
    let position = get_pos(inst);
    let (result, total, end) = {
        let buffer = data.borrow();
        let total = buffer.len();
        let start = clamp_start(position, total);
        let available = total - start;
        let window_len = size_limit.map_or(available, |limit| limit.min(available));
        let window = &buffer[start..start + window_len];
        let count = memchr::memchr(b'\n', window).map_or(window_len, |index| index + 1);
        (buffer[start..start + count].to_vec(), total, start + count)
    };
    advance_cursor(inst, position, total, end);
    Ok(result)
}

/// `readlines(hint)`: whole lines, stopping once the bytes read so far reach
/// `hint` (the line that reaches it is kept). `hint <= 0` reads every
/// remaining line. Unlike `StringIO` (`IOBase.readlines`), the bound is
/// inclusive: `readlines(2)` on `b"a\nb\n"` returns just `[b"a\n"]`.
pub(super) fn read_lines(
    inst: &Rc<RefCell<PyInstance>>,
    hint: i64,
    fn_name: &str,
) -> Result<Vec<Vec<u8>>> {
    let (data, _) = buffer_handle(inst, fn_name)?;
    let position = get_pos(inst);
    let (lines, total, end) = {
        let buffer = data.borrow();
        let total = buffer.len();
        let start = clamp_start(position, total);
        let remaining = &buffer[start..];

        let mut lines = Vec::new();
        let mut consumed = 0usize;
        while consumed < remaining.len() {
            let rest = &remaining[consumed..];
            let line_len = memchr::memchr(b'\n', rest).map_or(rest.len(), |index| index + 1);
            lines.push(rest[..line_len].to_vec());
            consumed += line_len;
            if hint > 0 && i64::try_from(consumed).unwrap_or(i64::MAX) >= hint {
                break;
            }
        }
        (lines, total, start + consumed)
    };
    advance_cursor(inst, position, total, end);
    Ok(lines)
}

/// Splice bytes at the current cursor, overwriting existing data, NUL-padding
/// a gap past EOF, and advancing the cursor.
pub(super) fn write(inst: &Rc<RefCell<PyInstance>>, data: &[u8]) -> Result<usize> {
    // Resolve `_buf` once: the export check and the splice share the handle.
    // A missing `_buf` stays silent for the export check and for an empty
    // write, exactly as before; it only errors once a splice is needed.
    let handle = buffer_handle(inst, "write").ok();
    if let Some((_, exports)) = &handle {
        pyrust_builtins::bytearray::check_resizable(exports)?;
    }
    // CPython leaves both the cursor and backing buffer untouched for an empty
    // write, including when the cursor is positioned far beyond EOF.
    if data.is_empty() {
        return Ok(0);
    }
    let written_len = data.len();
    let written_len_i64 = i64::try_from(written_len)
        .map_err(|_| PyError::named("OverflowError", "new buffer size too large".to_string()))?;
    let pos_i64 = get_pos(inst);
    let new_pos_i64 = pos_i64
        .checked_add(written_len_i64)
        .ok_or_else(|| PyError::named("OverflowError", "new buffer size too large".to_string()))?;
    let pos = usize::try_from(pos_i64)
        .map_err(|_| PyError::named("OverflowError", "new buffer size too large".to_string()))?;
    let new_pos = usize::try_from(new_pos_i64)
        .map_err(|_| PyError::named("OverflowError", "new buffer size too large".to_string()))?;
    let (buf_rc, _) = handle.ok_or_else(|| {
        PyError::named(
            "TypeError",
            "write() BytesIO object is not initialized".to_string(),
        )
    })?;
    let mut buffer = buf_rc.borrow_mut();
    let total = buffer.len();
    let target_len = total.max(new_pos);
    if target_len > total {
        buffer
            .try_reserve(target_len - total)
            .map_err(|_| PyError::named("MemoryError", String::new()))?;
        buffer.resize(target_len, 0);
    }
    buffer[pos..pos + written_len].copy_from_slice(data);
    drop(buffer);
    set_pos(inst, new_pos_i64);
    Ok(written_len)
}

pub(super) fn seek(
    inst: &Rc<RefCell<PyInstance>>,
    offset: i64,
    whence: i64,
    fn_name: &str,
) -> Result<i64> {
    let buffer_len = i64::try_from(buffer_len(inst, fn_name)?)
        .map_err(|_| PyError::named("OverflowError", "new position too large".to_string()))?;
    let new_pos = match whence {
        0 => offset,
        1 => get_pos(inst)
            .checked_add(offset)
            .ok_or_else(|| PyError::named("OverflowError", "new position too large".to_string()))?,
        2 => buffer_len
            .checked_add(offset)
            .ok_or_else(|| PyError::named("OverflowError", "new position too large".to_string()))?,
        _ => {
            return Err(PyError::named(
                "ValueError",
                format!("{fn_name}(): invalid whence value {whence}"),
            ));
        }
    };
    if new_pos < 0 {
        return Err(PyError::named(
            "ValueError",
            format!("{fn_name}(): negative seek position {new_pos}"),
        ));
    }
    set_pos(inst, new_pos);
    Ok(new_pos)
}

pub(super) fn truncate(inst: &Rc<RefCell<PyInstance>>, size: i64, fn_name: &str) -> Result<i64> {
    check_no_exports(inst)?;
    let (buf_rc, _) = buffer_handle(inst, fn_name)?;
    let mut buffer = buf_rc.borrow_mut();
    if size < buffer.len() as i64 {
        let new_len = usize::try_from(size).expect("truncate size is validated as non-negative");
        buffer.truncate(new_len);
    }
    // CPython reports the requested size even though truncating past EOF does
    // not extend an in-memory stream.
    Ok(size)
}

/// Copy up to `dest_len` bytes from the cursor into
/// `dest_data[dest_offset..dest_offset + dest_len]`.
///
/// The destination may be a view of the stream's own `_buf` (e.g.
/// `b.readinto(b.getbuffer())`), so the two handles are compared by identity:
/// an aliasing copy takes one `borrow_mut` and uses `copy_within` (memmove
/// semantics), while a distinct destination takes one shared and one exclusive
/// borrow of different cells. A `RefCell` is never borrowed shared and
/// exclusively at once.
pub(super) fn read_into(
    inst: &Rc<RefCell<PyInstance>>,
    dest_data: &Rc<RefCell<Vec<u8>>>,
    dest_offset: usize,
    dest_len: usize,
    fn_name: &str,
) -> Result<usize> {
    let (src_data, _) = buffer_handle(inst, fn_name)?;
    let position = get_pos(inst);
    let (read_len, total, end) = if Rc::ptr_eq(dest_data, &src_data) {
        let mut buffer = dest_data.borrow_mut();
        let total = buffer.len();
        let start = clamp_start(position, total);
        let read_len = (total - start).min(dest_len);
        buffer.copy_within(start..start + read_len, dest_offset);
        (read_len, total, start + read_len)
    } else {
        let buffer = src_data.borrow();
        let mut dest = dest_data.borrow_mut();
        let total = buffer.len();
        let start = clamp_start(position, total);
        let read_len = (total - start).min(dest_len);
        dest[dest_offset..dest_offset + read_len].copy_from_slice(&buffer[start..start + read_len]);
        (read_len, total, start + read_len)
    };
    advance_cursor(inst, position, total, end);
    Ok(read_len)
}

pub(super) fn next_line(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<Option<Vec<u8>>> {
    let (data, _) = buffer_handle(inst, fn_name)?;
    let buffer = data.borrow();
    let total = buffer.len();
    let start = clamp_start(get_pos(inst), total);
    if start >= total {
        return Ok(None);
    }
    let rest = &buffer[start..];
    let count = memchr::memchr(b'\n', rest).map_or(rest.len(), |index| index + 1);
    let line = rest[..count].to_vec();
    drop(buffer);
    set_pos(inst, (start + count) as i64);
    Ok(Some(line))
}
