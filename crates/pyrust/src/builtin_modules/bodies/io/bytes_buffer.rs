//! Byte-oriented buffer policy for `io.BytesIO`.
//!
//! The `io` module facade owns Python argument validation and closed-stream
//! errors. This module owns byte cursor semantics and the per-instance
//! [`BytesIoState`] attached via `set_native_state_with_ops` (`BYTESIO_STATE_OPS`).
//!
//! # State layout
//!
//! Backing bytes start inline (`BytesBacking::Inline(Vec<u8>)`) so `BytesIO()`
//! avoids extra `Rc<RefCell<Vec<u8>>>` and export-counter allocations. Calling
//! `getbuffer()` lazily promotes the backing to `BytesBacking::Shared`,
//! creating the shared `Rc<RefCell<Vec<u8>>>` and `Rc<Cell<usize>>` export
//! counter only when a `memoryview` is actually exported.
//!
//! `BYTESIO_STATE_OPS` publishes [`BuiltinTypeOps::loop_step`] so `for line in
//! bio:` runs directly through `IterState::NativeStep` without per-line
//! descriptor/argument dispatch, while keeping `pos` and `closed` in the same
//! state cell observed by `next()`, `readline()`, `seek()`, `tell()`, and
//! `close()`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use pyrust_builtins::bytearray::ByteArrayBuffer;
use pyrust_core::{InlineNativeStateOps, InlineOpsCell, InlineOpsStateRc, NativeLoopStep};

use crate::error::{PyError, Result};
use crate::value::{PyInstance, Value};

use super::open_helpers::closed_error_dot;

enum BytesBacking {
    /// Unexported backing buffer: zero extra `Rc<RefCell<...>>` or export counter.
    Inline(Vec<u8>),
    /// Promoted lazily by `getbuffer()` so `memoryview` shares the buffer and
    /// tracks active exports.
    Shared {
        buf: Rc<RefCell<Vec<u8>>>,
        exports: Rc<Cell<usize>>,
    },
}

impl BytesBacking {
    #[inline]
    fn check_resizable(&self) -> Result<()> {
        match self {
            BytesBacking::Inline(_) => Ok(()),
            BytesBacking::Shared { exports, .. } => {
                pyrust_builtins::bytearray::check_resizable(exports)
            }
        }
    }

    fn promote(&mut self) -> ByteArrayBuffer {
        match self {
            BytesBacking::Shared { buf, exports } => (Rc::clone(buf), Rc::clone(exports)),
            BytesBacking::Inline(vec) => {
                let data = std::mem::take(vec);
                let buf = Rc::new(RefCell::new(data));
                let exports = Rc::new(Cell::new(0));
                let handle = (Rc::clone(&buf), Rc::clone(&exports));
                *self = BytesBacking::Shared { buf, exports };
                handle
            }
        }
    }

    fn clone_bytes(&self) -> Vec<u8> {
        match self {
            BytesBacking::Inline(vec) => vec.clone(),
            BytesBacking::Shared { buf, .. } => buf.borrow().clone(),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            BytesBacking::Inline(vec) => vec.len(),
            BytesBacking::Shared { buf, .. } => buf.borrow().len(),
        }
    }

    #[inline]
    fn with_slice<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        match self {
            BytesBacking::Inline(vec) => f(vec.as_slice()),
            BytesBacking::Shared { buf, .. } => {
                let guard = buf.borrow();
                f(guard.as_slice())
            }
        }
    }

    #[inline]
    fn with_vec_mut<R>(&mut self, f: impl FnOnce(&mut Vec<u8>) -> R) -> R {
        match self {
            BytesBacking::Inline(vec) => f(vec),
            BytesBacking::Shared { buf, .. } => {
                let mut guard = buf.borrow_mut();
                f(&mut guard)
            }
        }
    }
}

/// Per-instance `BytesIO` buffer state.
pub(super) struct BytesIoState {
    backing: BytesBacking,
    pub(super) pos: i64,
    pub(super) closed: bool,
}

impl BytesIoState {
    fn new(initial: Vec<u8>) -> Self {
        BytesIoState {
            backing: BytesBacking::Inline(initial),
            pos: 0,
            closed: false,
        }
    }

    fn new_closed() -> Self {
        BytesIoState {
            backing: BytesBacking::Inline(Vec::new()),
            pos: 0,
            closed: true,
        }
    }
}

static BYTESIO_STATE_OPS: InlineNativeStateOps = InlineNativeStateOps {
    is_internal_storage: true,
    copy_storage: Some(bytesio_copy_storage),
    loop_step: Some(bytesio_loop_step),
    loop_step_next_name: Some(super::__pyfn_BytesIO____next___NAME),
    gc_traverse: None,
    gc_clear: None,
};

#[inline]
pub(super) fn is_ops(ops: &'static InlineNativeStateOps) -> bool {
    std::ptr::eq(ops, &BYTESIO_STATE_OPS)
}

fn bytesio_copy_storage(state: &InlineOpsStateRc) -> Option<InlineOpsStateRc> {
    if !is_ops(state.ops) {
        return None;
    }
    // SAFETY: `BYTESIO_STATE_OPS` is private to this module and only ever
    // paired with `BytesIoState` in `InlineOpsCell::new`.
    let st = unsafe { state.cell_unchecked::<BytesIoState>() }.borrow();
    let cloned = BytesIoState {
        backing: BytesBacking::Inline(st.backing.clone_bytes()),
        pos: st.pos,
        closed: st.closed,
    };
    Some(Rc::new(InlineOpsCell::new(&BYTESIO_STATE_OPS, cloned)))
}

fn bytesio_loop_step(state: &InlineOpsStateRc) -> NativeLoopStep {
    debug_assert!(is_ops(state.ops));
    // SAFETY: `bytesio_loop_step` is only registered on private
    // `BYTESIO_STATE_OPS`, which is only ever constructed with `BytesIoState`.
    let Ok(mut st) = unsafe { state.cell_unchecked::<BytesIoState>() }.try_borrow_mut() else {
        return NativeLoopStep::Fallback;
    };
    if st.closed {
        return NativeLoopStep::Error(closed_error_dot());
    }
    let pos = st.pos;
    let next = match &st.backing {
        BytesBacking::Inline(buffer) => {
            let total = buffer.len();
            let start = clamp_start(pos, total);
            if start >= total {
                None
            } else {
                let rest = &buffer[start..];
                let count = memchr::memchr(b'\n', rest).map_or(rest.len(), |index| index + 1);
                Some((Value::bytes(rest[..count].to_vec()), start + count))
            }
        }
        BytesBacking::Shared { buf, .. } => {
            let Ok(buffer) = buf.try_borrow() else {
                return NativeLoopStep::Fallback;
            };
            let total = buffer.len();
            let start = clamp_start(pos, total);
            if start >= total {
                None
            } else {
                let rest = &buffer[start..];
                let count = memchr::memchr(b'\n', rest).map_or(rest.len(), |index| index + 1);
                Some((Value::bytes(rest[..count].to_vec()), start + count))
            }
        }
    };
    match next {
        Some((line, end)) => {
            st.pos = end as i64;
            NativeLoopStep::Item(line)
        }
        None => NativeLoopStep::Exhausted,
    }
}

#[cold]
#[inline(never)]
fn not_initialized(fn_name: &str) -> PyError {
    PyError::named(
        "TypeError",
        format!("{fn_name}() BytesIO object is not initialized"),
    )
}

#[cold]
#[inline(never)]
fn reentrant_error() -> PyError {
    PyError::named(
        "RuntimeError",
        "reentrant mutable borrow of 'BytesIO' internal state".to_string(),
    )
}

/// Run `f` on the native `BytesIoState` of `inst` without cloning the state `Rc`.
/// `f` must not call back into Python or borrow `inst`.
#[inline]
fn with_state<R>(
    inst: &Rc<RefCell<PyInstance>>,
    fn_name: &str,
    f: impl FnOnce(&mut BytesIoState) -> R,
) -> Result<R> {
    let inst_borrow = inst.borrow();
    let Some(state) = inst_borrow.attrs.native_state_inline_ops() else {
        return Err(not_initialized(fn_name));
    };
    if !is_ops(state.ops) {
        return Err(not_initialized(fn_name));
    }
    // SAFETY: `is_ops(state.ops)` verifies private `BYTESIO_STATE_OPS`, which
    // is only ever constructed with `BytesIoState`.
    let mut guard = unsafe { state.cell_unchecked::<BytesIoState>() }
        .try_borrow_mut()
        .map_err(|_| reentrant_error())?;
    Ok(f(&mut guard))
}

/// Run `f` on `BytesIoState` if present on `inst`, returning `Ok(None)` when
/// `inst` is uninitialized.
#[inline]
fn try_with_state<R>(
    inst: &Rc<RefCell<PyInstance>>,
    f: impl FnOnce(&mut BytesIoState) -> R,
) -> Result<Option<R>> {
    let inst_borrow = inst.borrow();
    let Some(state) = inst_borrow.attrs.native_state_inline_ops() else {
        return Ok(None);
    };
    if !is_ops(state.ops) {
        return Ok(None);
    }
    // SAFETY: `is_ops(state.ops)` verifies private `BYTESIO_STATE_OPS`, which
    // is only ever constructed with `BytesIoState`.
    let mut guard = unsafe { state.cell_unchecked::<BytesIoState>() }
        .try_borrow_mut()
        .map_err(|_| reentrant_error())?;
    Ok(Some(f(&mut guard)))
}

#[inline]
pub(super) fn initialize(inst: &Rc<RefCell<PyInstance>>, initial: Vec<u8>) {
    let cell: InlineOpsStateRc = Rc::new(InlineOpsCell::new(
        &BYTESIO_STATE_OPS,
        BytesIoState::new(initial),
    ));
    let replaced = inst.borrow_mut().attrs.set_native_state_inline_ops(cell);
    drop(replaced);
}

pub(super) fn check_resizable(inst: &Rc<RefCell<PyInstance>>) -> Result<()> {
    let _ = try_with_state(inst, |st| st.backing.check_resizable())?.transpose()?;
    Ok(())
}

pub(super) fn buffer_handle(
    inst: &Rc<RefCell<PyInstance>>,
    fn_name: &str,
) -> Result<ByteArrayBuffer> {
    with_state(inst, fn_name, |st| st.backing.promote())
}

pub(super) fn close(inst: &Rc<RefCell<PyInstance>>) -> Result<()> {
    let existed = try_with_state(inst, |st| -> Result<()> {
        st.backing.check_resizable()?;
        st.closed = true;
        Ok(())
    })?;
    match existed {
        Some(res) => res,
        None => {
            let cell: InlineOpsStateRc = Rc::new(InlineOpsCell::new(
                &BYTESIO_STATE_OPS,
                BytesIoState::new_closed(),
            ));
            let replaced = inst.borrow_mut().attrs.set_native_state_inline_ops(cell);
            drop(replaced);
            Ok(())
        }
    }
}

/// Full copy of the buffer; only `getvalue()` needs this.
pub(super) fn contents(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<Vec<u8>> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        Ok(st.backing.clone_bytes())
    })?
}

/// Clamp the stored cursor to the buffer length.
#[inline]
fn clamp_start(position: i64, total: usize) -> usize {
    usize::try_from(position).unwrap_or(usize::MAX).min(total)
}

/// CPython only advances the cursor when it is not already past EOF.
#[inline]
fn advance_cursor(st: &mut BytesIoState, position: i64, total: usize, new_pos: usize) {
    if position <= total as i64 {
        st.pos = new_pos as i64;
    }
}

pub(super) fn read(
    inst: &Rc<RefCell<PyInstance>>,
    size: Option<usize>,
    fn_name: &str,
) -> Result<Vec<u8>> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        let position = st.pos;
        let (result, total, end) = st.backing.with_slice(|buffer| {
            let total = buffer.len();
            let start = clamp_start(position, total);
            let end = match size {
                None => total,
                Some(size) => start.saturating_add(size).min(total),
            };
            (buffer[start..end].to_vec(), total, end)
        });
        advance_cursor(st, position, total, end);
        Ok(result)
    })?
}

pub(super) fn read_line(
    inst: &Rc<RefCell<PyInstance>>,
    size_limit: Option<usize>,
    fn_name: &str,
) -> Result<Vec<u8>> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        let position = st.pos;
        let (result, total, end) = st.backing.with_slice(|buffer| {
            let total = buffer.len();
            let start = clamp_start(position, total);
            let available = total - start;
            let window_len = size_limit.map_or(available, |limit| limit.min(available));
            let window = &buffer[start..start + window_len];
            let count = memchr::memchr(b'\n', window).map_or(window_len, |index| index + 1);
            (buffer[start..start + count].to_vec(), total, start + count)
        });
        advance_cursor(st, position, total, end);
        Ok(result)
    })?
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
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        let position = st.pos;
        let (lines, total, end) = st.backing.with_slice(|buffer| {
            let total = buffer.len();
            let start = clamp_start(position, total);
            let remaining = &buffer[start..];
            if remaining.is_empty() {
                return (Vec::new(), total, start);
            }
            if hint <= 0 {
                let cap = if remaining.len() >= 64 {
                    memchr::memchr_iter(b'\n', remaining).count()
                        + usize::from(remaining.last() != Some(&b'\n'))
                } else {
                    4
                };
                let mut lines = Vec::with_capacity(cap);
                let mut line_start = 0usize;
                for nl in memchr::memchr_iter(b'\n', remaining) {
                    let line_end = nl + 1;
                    lines.push(remaining[line_start..line_end].to_vec());
                    line_start = line_end;
                }
                if line_start < remaining.len() {
                    lines.push(remaining[line_start..].to_vec());
                }
                return (lines, total, total);
            }

            let mut lines = Vec::new();
            let mut consumed = 0usize;
            while consumed < remaining.len() {
                let rest = &remaining[consumed..];
                let line_len = memchr::memchr(b'\n', rest).map_or(rest.len(), |index| index + 1);
                lines.push(rest[..line_len].to_vec());
                consumed += line_len;
                if i64::try_from(consumed).unwrap_or(i64::MAX) >= hint {
                    break;
                }
            }
            (lines, total, start + consumed)
        });
        advance_cursor(st, position, total, end);
        Ok(lines)
    })?
}

/// Splice bytes at the current cursor, overwriting existing data, NUL-padding
/// a gap past EOF, and advancing the cursor.
pub(super) fn write(inst: &Rc<RefCell<PyInstance>>, data: &[u8]) -> Result<usize> {
    let outcome = try_with_state(inst, |st| -> Result<usize> {
        if st.closed {
            return Err(closed_error_dot());
        }
        st.backing.check_resizable()?;
        // CPython leaves both the cursor and backing buffer untouched for an
        // empty write, including when the cursor is positioned far beyond EOF.
        if data.is_empty() {
            return Ok(0);
        }
        let written_len = data.len();
        let written_len_i64 = i64::try_from(written_len).map_err(|_| {
            PyError::named("OverflowError", "new buffer size too large".to_string())
        })?;
        let pos_i64 = st.pos;
        let new_pos_i64 = pos_i64.checked_add(written_len_i64).ok_or_else(|| {
            PyError::named("OverflowError", "new buffer size too large".to_string())
        })?;
        let pos = usize::try_from(pos_i64).map_err(|_| {
            PyError::named("OverflowError", "new buffer size too large".to_string())
        })?;
        let new_pos = usize::try_from(new_pos_i64).map_err(|_| {
            PyError::named("OverflowError", "new buffer size too large".to_string())
        })?;
        st.backing.with_vec_mut(|buffer| -> Result<()> {
            let total = buffer.len();
            let target_len = total.max(new_pos);
            if target_len > total {
                buffer
                    .try_reserve(target_len - total)
                    .map_err(|_| PyError::named("MemoryError", String::new()))?;
                buffer.resize(target_len, 0);
            }
            buffer[pos..pos + written_len].copy_from_slice(data);
            Ok(())
        })?;
        st.pos = new_pos_i64;
        Ok(written_len)
    })?;
    match outcome {
        Some(res) => res,
        None if data.is_empty() => Ok(0),
        None => Err(not_initialized("write")),
    }
}

pub(super) fn seek(
    inst: &Rc<RefCell<PyInstance>>,
    offset: i64,
    whence: i64,
    fn_name: &str,
) -> Result<i64> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        let buffer_len = i64::try_from(st.backing.len())
            .map_err(|_| PyError::named("OverflowError", "new position too large".to_string()))?;
        let new_pos = match whence {
            0 => offset,
            1 => st.pos.checked_add(offset).ok_or_else(|| {
                PyError::named("OverflowError", "new position too large".to_string())
            })?,
            2 => buffer_len.checked_add(offset).ok_or_else(|| {
                PyError::named("OverflowError", "new position too large".to_string())
            })?,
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
        st.pos = new_pos;
        Ok(new_pos)
    })?
}

pub(super) fn truncate(inst: &Rc<RefCell<PyInstance>>, size: i64, fn_name: &str) -> Result<i64> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        st.backing.check_resizable()?;
        st.backing.with_vec_mut(|buffer| {
            if size < buffer.len() as i64 {
                let new_len =
                    usize::try_from(size).expect("truncate size is validated as non-negative");
                buffer.truncate(new_len);
            }
        });
        // CPython reports the requested size even though truncating past EOF
        // does not extend an in-memory stream.
        Ok(size)
    })?
}

/// Copy up to `dest_len` bytes from the cursor into
/// `dest_data[dest_offset..dest_offset + dest_len]`.
///
/// The destination may be a view of the stream's own buffer (e.g.
/// `b.readinto(b.getbuffer())`), so when the backing is `Shared` the two
/// handles are compared by identity: an aliasing copy takes one `borrow_mut`
/// and uses `copy_within` (memmove semantics), while a distinct destination
/// takes one shared and one exclusive borrow of different cells.
pub(super) fn read_into(
    inst: &Rc<RefCell<PyInstance>>,
    dest_data: &Rc<RefCell<Vec<u8>>>,
    dest_offset: usize,
    dest_len: usize,
    fn_name: &str,
) -> Result<usize> {
    with_state(inst, fn_name, |st| {
        let position = st.pos;
        let (read_len, total, end) = match &st.backing {
            BytesBacking::Inline(buffer) => {
                let mut dest = dest_data.borrow_mut();
                let total = buffer.len();
                let start = clamp_start(position, total);
                let read_len = (total - start).min(dest_len);
                dest[dest_offset..dest_offset + read_len]
                    .copy_from_slice(&buffer[start..start + read_len]);
                (read_len, total, start + read_len)
            }
            BytesBacking::Shared { buf: src_data, .. } => {
                if Rc::ptr_eq(dest_data, src_data) {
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
                    dest[dest_offset..dest_offset + read_len]
                        .copy_from_slice(&buffer[start..start + read_len]);
                    (read_len, total, start + read_len)
                }
            }
        };
        advance_cursor(st, position, total, end);
        read_len
    })
}

pub(super) fn next_line(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<Option<Vec<u8>>> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        let position = st.pos;
        let next = st.backing.with_slice(|buffer| {
            let total = buffer.len();
            let start = clamp_start(position, total);
            if start >= total {
                return None;
            }
            let rest = &buffer[start..];
            let count = memchr::memchr(b'\n', rest).map_or(rest.len(), |index| index + 1);
            Some((rest[..count].to_vec(), start + count))
        });
        match next {
            Some((line, end)) => {
                st.pos = end as i64;
                Ok(Some(line))
            }
            None => Ok(None),
        }
    })?
}

#[cfg(test)]
mod loop_step_tests {
    use super::BYTESIO_STATE_OPS;
    use crate::interpreter::Interpreter;
    use crate::value::ValueKind;

    #[test]
    fn loop_step_names_the_wired_bytesio_next() {
        let mut interp = Interpreter::default();
        let io_mod = interp.load_module("io").expect("io module");
        let cls_val = interp.get_attr(&io_mod, "BytesIO").expect("BytesIO class");
        let ValueKind::PyClass(class) = cls_val.kind() else {
            panic!("io.BytesIO must be a class");
        };
        let next =
            crate::interpreter::lookup_class_attr(class, "__next__").expect("BytesIO.__next__");
        let ValueKind::BuiltinFunction(name) = next.kind() else {
            panic!("BytesIO.__next__ must be a native method");
        };
        assert_eq!(Some(name), BYTESIO_STATE_OPS.loop_step_next_name);
        assert!(BYTESIO_STATE_OPS.loop_step.is_some());
    }
}
