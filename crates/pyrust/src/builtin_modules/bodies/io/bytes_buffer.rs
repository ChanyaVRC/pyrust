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
use std::ptr::NonNull;
use std::rc::Rc;

use pyrust_builtins::bytearray::ByteArrayBuffer;
use pyrust_core::{InlineNativeStateOps, InlineOpsCell, InlineOpsStateRc, NativeLoopStep};

use crate::error::{PyError, Result};
use crate::value::{PyInstance, Value};

use super::open_helpers::closed_error_dot;

enum BytesBacking {
    /// Unexported backing buffer: zero extra `Rc<RefCell<...>>` or export counter.
    Inline(Vec<u8>),
    /// Copy-on-write reference to an immutable exact `bytes` `Value` supplied to
    /// `BytesIO(b)`. Any mutating op (`write`, `truncate`, `getbuffer`, `close`)
    /// promotes or replaces this before modifying the bytes.
    ///
    /// # Safety invariant
    /// `owner` is always an immutable exact `bytes` `Value`
    /// (`Opaque::Bytes(Rc<Vec<u8>>)` or `Opaque::SmallBytes` in a heap
    /// `OpaqueSlot`). `ptr` and `len` mirror `owner.as_bytes()` (or
    /// `NonNull::dangling()` with `len == 0` when empty), so the slice
    /// `(ptr, len)` stays valid, initialized, and immutable for the entire
    /// lifetime of `owner`.
    Borrowed {
        owner: Value,
        ptr: NonNull<u8>,
        len: usize,
    },
    /// Promoted lazily by `getbuffer()` so `memoryview` shares the buffer and
    /// tracks active exports.
    Shared {
        buf: Rc<RefCell<Vec<u8>>>,
        exports: Rc<Cell<usize>>,
    },
}

/// Validated `(ptr, len)` cursor captured from an immutable exact `bytes`
/// `Value` before allocating a `BytesIO` instance.
#[derive(Clone, Copy)]
pub(super) struct BorrowedSliceSpec {
    ptr: NonNull<u8>,
    len: usize,
}

impl BytesBacking {
    #[inline]
    fn from_exact_bytes_value(owner: Value) -> Self {
        let slice = owner
            .as_bytes()
            .expect("BytesBacking::Borrowed only holds exact bytes Values");
        let len = slice.len();
        let ptr = if len == 0 {
            NonNull::dangling()
        } else {
            NonNull::from(slice).cast::<u8>()
        };
        BytesBacking::Borrowed { owner, ptr, len }
    }

    #[inline]
    fn check_resizable(&self) -> Result<()> {
        match self {
            BytesBacking::Inline(_) | BytesBacking::Borrowed { .. } => Ok(()),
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
            BytesBacking::Borrowed { ptr, len, .. } => {
                // SAFETY: `self` still owns `owner` (immutable exact `bytes`)
                // throughout `to_vec()`, keeping `(ptr, *len)` valid.
                let data = unsafe { std::slice::from_raw_parts(ptr.as_ptr(), *len) }.to_vec();
                let buf = Rc::new(RefCell::new(data));
                let exports = Rc::new(Cell::new(0));
                let handle = (Rc::clone(&buf), Rc::clone(&exports));
                *self = BytesBacking::Shared { buf, exports };
                handle
            }
        }
    }

    fn clone_backing(&self) -> BytesBacking {
        match self {
            BytesBacking::Inline(vec) => BytesBacking::Inline(vec.clone()),
            BytesBacking::Borrowed { owner, .. } => Self::from_exact_bytes_value(owner.clone()),
            BytesBacking::Shared { buf, .. } => BytesBacking::Inline(buf.borrow().clone()),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            BytesBacking::Inline(vec) => vec.len(),
            BytesBacking::Borrowed { len, .. } => *len,
            BytesBacking::Shared { buf, .. } => buf.borrow().len(),
        }
    }

    #[inline]
    fn with_slice<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        let shared_guard;
        let slice: &[u8] = match self {
            BytesBacking::Borrowed { ptr, len, .. } => {
                // SAFETY: `self` keeps `owner` alive for the entire duration of `f`.
                unsafe { std::slice::from_raw_parts(ptr.as_ptr(), *len) }
            }
            BytesBacking::Inline(vec) => vec.as_slice(),
            BytesBacking::Shared { buf, .. } => {
                shared_guard = buf.borrow();
                shared_guard.as_slice()
            }
        };
        f(slice)
    }

    #[inline]
    fn with_vec_mut<R>(&mut self, f: impl FnOnce(&mut Vec<u8>) -> R) -> R {
        match self {
            BytesBacking::Inline(vec) => f(vec),
            BytesBacking::Borrowed { ptr, len, .. } => {
                // SAFETY: `self` keeps `owner` alive throughout `to_vec()`,
                // before replacing `*self` with `BytesBacking::Inline(data)`.
                let data = unsafe { std::slice::from_raw_parts(ptr.as_ptr(), *len) }.to_vec();
                *self = BytesBacking::Inline(data);
                let BytesBacking::Inline(vec) = self else {
                    unreachable!()
                };
                f(vec)
            }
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

    fn new_borrowed(backing: BytesBacking) -> Self {
        BytesIoState {
            backing,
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

/// Bounded number of reset `InlineOpsCell<BytesIoState>` shells parked per
/// thread (#4166).
const POOL_BYTESIO_STATE_CAP: usize = 16;

/// Maximum `Vec<u8>` buffer capacity retained inside a parked `BytesIoState`
/// so large streams never pin memory in `POOL_BYTESIO_STATE` (#4166).
const POOL_BYTESIO_MAX_BUF_CAP: usize = 1024;

// Thread-local justification:
// (a) Why `thread_local!`: Parked `InlineOpsCell<BytesIoState>` cells hold
//     emptied scratch buffers (`Inline(empty vec), pos = 0, closed = false`)
//     with no Python-observable state, reused purely as an allocator
//     optimization on the `BytesIO()` constructor hot path.
// (b) Multi-interpreter / multi-threaded impact: Interpreters on one thread
//     safely share the bounded scratch pool; each OS thread owns an
//     independent pool drained cleanly on exit.
thread_local! {
    static POOL_BYTESIO_STATE: RefCell<Vec<InlineOpsStateRc>> =
        const { RefCell::new(Vec::new()) };
}

#[inline]
fn pool_bytesio_state_take() -> Option<InlineOpsStateRc> {
    POOL_BYTESIO_STATE
        .try_with(|pool| pool.try_borrow_mut().ok().and_then(|mut p| p.pop()))
        .ok()
        .flatten()
}

#[inline(never)]
fn bytesio_recycle_storage(state: InlineOpsStateRc) {
    debug_assert!(is_ops(state.ops));
    debug_assert_eq!(Rc::strong_count(&state), 1);
    debug_assert_eq!(Rc::weak_count(&state), 0);
    // SAFETY: `bytesio_recycle_storage` is only registered on private
    // `BYTESIO_STATE_OPS`, which is only ever paired with `BytesIoState`.
    let (reusable, released_owner) =
        match unsafe { state.cell_unchecked::<BytesIoState>() }.try_borrow_mut() {
            Ok(mut st) => match &mut st.backing {
                BytesBacking::Inline(vec) if vec.capacity() <= POOL_BYTESIO_MAX_BUF_CAP => {
                    vec.clear();
                    st.pos = 0;
                    st.closed = false;
                    (true, None)
                }
                BytesBacking::Borrowed { .. } => {
                    let old = std::mem::replace(&mut st.backing, BytesBacking::Inline(Vec::new()));
                    st.pos = 0;
                    st.closed = false;
                    let owner = match old {
                        BytesBacking::Borrowed { owner, .. } => owner,
                        _ => unreachable!(),
                    };
                    (true, Some(owner))
                }
                // Never retain exported `Shared` buffers (`memoryview`) or
                // oversized buffers (`cap > 1024`).
                BytesBacking::Inline(_) | BytesBacking::Shared { .. } => (false, None),
            },
            Err(_) => (false, None),
        };
    drop(released_owner);
    if !reusable {
        return;
    }
    let _ = POOL_BYTESIO_STATE.try_with(move |pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < POOL_BYTESIO_STATE_CAP
        {
            pool.push(state);
        }
    });
}

#[inline]
pub(super) fn alloc_empty_state() -> InlineOpsStateRc {
    if let Some(cell) = pool_bytesio_state_take() {
        return cell;
    }
    Rc::new(InlineOpsCell::new(
        &BYTESIO_STATE_OPS,
        BytesIoState::new(Vec::new()),
    ))
}

#[cfg(test)]
#[inline]
fn alloc_state_from_slice(initial: &[u8]) -> InlineOpsStateRc {
    if initial.is_empty() {
        return alloc_empty_state();
    }
    if initial.len() <= POOL_BYTESIO_MAX_BUF_CAP
        && let Some(cell) = pool_bytesio_state_take()
    {
        {
            // SAFETY: `POOL_BYTESIO_STATE` only parks cells tagged with private
            // `BYTESIO_STATE_OPS` (`BytesIoState`), already reset to
            // `Inline(empty), pos = 0, closed = false`.
            let mut st = unsafe { cell.cell_unchecked::<BytesIoState>() }.borrow_mut();
            if let BytesBacking::Inline(vec) = &mut st.backing {
                vec.extend_from_slice(initial);
            }
        }
        return cell;
    }
    Rc::new(InlineOpsCell::new(
        &BYTESIO_STATE_OPS,
        BytesIoState::new(initial.to_vec()),
    ))
}

#[cold]
#[inline(never)]
fn drop_backing_cold(backing: BytesBacking) {
    drop(backing);
}

#[inline]
fn alloc_state_from_backing(backing: BytesBacking) -> InlineOpsStateRc {
    if let Some(cell) = pool_bytesio_state_take() {
        {
            // SAFETY: `POOL_BYTESIO_STATE` only parks reset `BytesIoState` cells
            // (`BytesBacking::Inline(empty)`, `pos == 0`, `closed == false`).
            let mut st = unsafe { cell.cell_unchecked::<BytesIoState>() }.borrow_mut();
            let old = std::mem::replace(&mut st.backing, backing);
            match old {
                BytesBacking::Inline(vec) if vec.capacity() == 0 => std::mem::forget(vec),
                other => drop_backing_cold(other),
            }
        }
        return cell;
    }
    Rc::new(InlineOpsCell::new(
        &BYTESIO_STATE_OPS,
        BytesIoState::new_borrowed(backing),
    ))
}

/// Validate that `value` is an exact `bytes` object and capture its stable
/// `(ptr, len)` slice cursor in a single tag check before allocating the
/// `BytesIO` instance.
#[inline]
pub(super) fn prepare_borrowed(value: &Value) -> Option<BorrowedSliceSpec> {
    let slice = value.as_bytes()?;
    let len = slice.len();
    let ptr = if len == 0 {
        NonNull::dangling()
    } else {
        NonNull::from(slice).cast::<u8>()
    };
    Some(BorrowedSliceSpec { ptr, len })
}

#[cfg(test)]
#[inline]
fn alloc_state_borrowed(bytes: Value) -> InlineOpsStateRc {
    alloc_state_from_backing(BytesBacking::from_exact_bytes_value(bytes))
}

#[inline]
fn alloc_state_from_vec(initial: Vec<u8>) -> InlineOpsStateRc {
    if initial.is_empty() {
        return alloc_empty_state();
    }
    if initial.capacity() <= POOL_BYTESIO_MAX_BUF_CAP
        && let Some(cell) = pool_bytesio_state_take()
    {
        {
            // SAFETY: `POOL_BYTESIO_STATE` only parks reset `BytesIoState` cells.
            let mut st = unsafe { cell.cell_unchecked::<BytesIoState>() }.borrow_mut();
            st.backing = BytesBacking::Inline(initial);
        }
        return cell;
    }
    Rc::new(InlineOpsCell::new(
        &BYTESIO_STATE_OPS,
        BytesIoState::new(initial),
    ))
}

static BYTESIO_STATE_OPS: InlineNativeStateOps = InlineNativeStateOps {
    is_internal_storage: true,
    copy_storage: Some(bytesio_copy_storage),
    loop_step: Some(bytesio_loop_step),
    loop_step_next_name: Some(super::__pyfn_BytesIO____next___NAME),
    loop_step_admits_class: None,
    gc_traverse: None,
    gc_clear: None,
    recycle: Some(bytesio_recycle_storage),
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
        backing: st.backing.clone_backing(),
        pos: st.pos,
        closed: st.closed,
    };
    Some(Rc::new(InlineOpsCell::new(&BYTESIO_STATE_OPS, cloned)))
}

#[inline]
fn next_line_from_slice(buffer: &[u8], pos: i64) -> Option<(Value, usize)> {
    let total = buffer.len();
    let start = clamp_start(pos, total);
    if start >= total {
        return None;
    }
    let rest = &buffer[start..];
    let count = memchr::memchr(b'\n', rest).map_or(rest.len(), |index| index + 1);
    Some((Value::bytes_from_slice(&rest[..count]), start + count))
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
    let next = {
        let shared_guard;
        let buffer: &[u8] = match &st.backing {
            BytesBacking::Borrowed { ptr, len, .. } => {
                // SAFETY: `st.backing` keeps `owner` alive for this block.
                unsafe { std::slice::from_raw_parts(ptr.as_ptr(), *len) }
            }
            BytesBacking::Inline(buffer) => buffer.as_slice(),
            BytesBacking::Shared { buf, .. } => {
                let Ok(guard) = buf.try_borrow() else {
                    return NativeLoopStep::Fallback;
                };
                shared_guard = guard;
                shared_guard.as_slice()
            }
        };
        next_line_from_slice(buffer, pos)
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
pub(super) fn attach_state(inst: &Rc<RefCell<PyInstance>>, cell: InlineOpsStateRc) {
    let replaced = inst.borrow_mut().attrs.set_native_state_inline_ops(cell);
    replaced.recycle_or_drop();
}

#[cold]
#[inline(never)]
fn recycle_replaced_cold(replaced: pyrust_core::NativeStatePayload) {
    replaced.recycle_or_drop();
}

/// Attach `cell` to a freshly allocated `PyInstance` whose `native_state` is
/// expected to be `None`, keeping replacement cleanup off the constructor hot
/// path.
#[inline]
pub(super) fn attach_fresh_state(inst: &Rc<RefCell<PyInstance>>, cell: InlineOpsStateRc) {
    let replaced = inst.borrow_mut().attrs.set_native_state_inline_ops(cell);
    debug_assert!(replaced.is_none());
    if replaced.is_none() {
        std::mem::forget(replaced);
    } else {
        recycle_replaced_cold(replaced);
    }
}

#[inline]
pub(super) fn attach_fresh_borrowed(
    inst: &Rc<RefCell<PyInstance>>,
    owner: Value,
    spec: BorrowedSliceSpec,
) {
    attach_fresh_state(inst, alloc_prepared_borrowed_state(owner, spec));
}

#[inline]
pub(super) fn alloc_prepared_borrowed_state(
    owner: Value,
    spec: BorrowedSliceSpec,
) -> InlineOpsStateRc {
    debug_assert_eq!(
        owner.as_bytes().map(|s| (
            if s.is_empty() {
                NonNull::dangling()
            } else {
                NonNull::from(s).cast::<u8>()
            },
            s.len()
        )),
        Some((spec.ptr, spec.len))
    );
    alloc_state_from_backing(BytesBacking::Borrowed {
        owner,
        ptr: spec.ptr,
        len: spec.len,
    })
}

#[inline]
pub(super) fn initialize_prepared_borrowed(
    inst: &Rc<RefCell<PyInstance>>,
    owner: Value,
    spec: BorrowedSliceSpec,
) {
    attach_state(inst, alloc_prepared_borrowed_state(owner, spec));
}

#[cfg(test)]
#[inline]
pub(super) fn initialize_from_slice(inst: &Rc<RefCell<PyInstance>>, initial: &[u8]) {
    attach_state(inst, alloc_state_from_slice(initial));
}

#[cfg(test)]
#[inline]
pub(super) fn initialize_borrowed(inst: &Rc<RefCell<PyInstance>>, bytes: Value) {
    attach_state(inst, alloc_state_borrowed(bytes));
}

#[inline]
pub(super) fn initialize(inst: &Rc<RefCell<PyInstance>>, initial: Vec<u8>) {
    attach_state(inst, alloc_state_from_vec(initial));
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
        if matches!(st.backing, BytesBacking::Borrowed { .. }) {
            st.backing = BytesBacking::Inline(Vec::new());
        }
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
            replaced.recycle_or_drop();
            Ok(())
        }
    }
}

/// Full copy of the buffer as a `bytes` `Value`; only `getvalue()` /
/// `__getstate__()` need this.
pub(super) fn contents(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<Value> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        if let BytesBacking::Borrowed { owner, .. } = &st.backing {
            return Ok(owner.clone());
        }
        Ok(st.backing.with_slice(Value::bytes_from_slice))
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
) -> Result<Value> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        let position = st.pos;
        let (result, total, end) = match &st.backing {
            BytesBacking::Borrowed { owner, ptr, len } => {
                // SAFETY: `st.backing` keeps `owner` alive for this arm.
                let buffer = unsafe { std::slice::from_raw_parts(ptr.as_ptr(), *len) };
                let total = buffer.len();
                let start = clamp_start(position, total);
                let end = match size {
                    None => total,
                    Some(size) => start.saturating_add(size).min(total),
                };
                let slice_val = if start == 0 && end == total {
                    owner.clone()
                } else {
                    Value::bytes_from_slice(&buffer[start..end])
                };
                (slice_val, total, end)
            }
            _ => st.backing.with_slice(|buffer| {
                let total = buffer.len();
                let start = clamp_start(position, total);
                let end = match size {
                    None => total,
                    Some(size) => start.saturating_add(size).min(total),
                };
                (Value::bytes_from_slice(&buffer[start..end]), total, end)
            }),
        };
        advance_cursor(st, position, total, end);
        Ok(result)
    })?
}

pub(super) fn read_line(
    inst: &Rc<RefCell<PyInstance>>,
    size_limit: Option<usize>,
    fn_name: &str,
) -> Result<Value> {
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
            (
                Value::bytes_from_slice(&buffer[start..start + count]),
                total,
                start + count,
            )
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
) -> Result<Vec<Value>> {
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
                let mut iter = memchr::memchr_iter(b'\n', remaining);
                let Some(first_nl) = iter.next() else {
                    return (vec![Value::bytes_from_slice(remaining)], total, total);
                };
                let first_end = first_nl + 1;
                let mut lines = Vec::with_capacity((remaining.len() / first_end.max(16)).max(4));
                lines.push(Value::bytes_from_slice(&remaining[..first_end]));
                let mut line_start = first_end;
                for nl in iter {
                    let line_end = nl + 1;
                    lines.push(Value::bytes_from_slice(&remaining[line_start..line_end]));
                    line_start = line_end;
                }
                if line_start < remaining.len() {
                    lines.push(Value::bytes_from_slice(&remaining[line_start..]));
                }
                return (lines, total, total);
            }

            let mut lines = Vec::new();
            let mut consumed = 0usize;
            while consumed < remaining.len() {
                let rest = &remaining[consumed..];
                let line_len = memchr::memchr(b'\n', rest).map_or(rest.len(), |index| index + 1);
                lines.push(Value::bytes_from_slice(&rest[..line_len]));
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
        if let BytesBacking::Inline(buffer) = &mut st.backing
            && st.pos == buffer.len() as i64
        {
            let written_len = data.len();
            if written_len == 0 {
                return Ok(0);
            }
            let new_pos = buffer
                .len()
                .checked_add(written_len)
                .and_then(|n| i64::try_from(n).ok())
                .ok_or_else(|| {
                    PyError::named("OverflowError", "new buffer size too large".to_string())
                })?;
            buffer
                .try_reserve(written_len)
                .map_err(|_| PyError::named("MemoryError", String::new()))?;
            buffer.extend_from_slice(data);
            st.pos = new_pos;
            return Ok(written_len);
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

/// Compute `max(0, base + offset)` for non-negative `base` (`0 <= base <= i64::MAX`),
/// returning `None` only on positive `i64` overflow (`base + offset > i64::MAX`),
/// matching CPython 3.12.3 `_io_BytesIO_seek_impl`.
#[inline]
fn add_clamped_seek(base: i64, offset: i64) -> Option<i64> {
    debug_assert!(base >= 0);
    if offset >= 0 {
        base.checked_add(offset)
    } else {
        // Since `base >= 0` and `offset < 0`, `base + offset` cannot overflow
        // `i64` in either direction (`i64::MIN <= base + offset <= i64::MAX - 1`).
        Some((base + offset).max(0))
    }
}

/// Single-borrow open-state fast path for `io.BytesIO.tell()`.
/// Returns `None` for uninitialized or closed streams so the slow path runs.
#[inline]
pub(super) fn tell_open_fast(inst: &Rc<RefCell<PyInstance>>) -> Option<i64> {
    let inst_borrow = inst.try_borrow().ok()?;
    let state = inst_borrow.attrs.native_state_inline_ops()?;
    if !is_ops(state.ops) {
        return None;
    }
    // SAFETY: `is_ops(state.ops)` verifies private `BYTESIO_STATE_OPS`,
    // which is only ever constructed with `BytesIoState`.
    let st = unsafe { state.cell_unchecked::<BytesIoState>() }
        .try_borrow()
        .ok()?;
    if st.closed {
        return None;
    }
    Some(st.pos)
}

/// Single-borrow open-state fast path for `io.BytesIO.seek(offset)` (`SEEK_SET`).
/// Caller guarantees `offset >= 0`. Does not touch or materialize `st.backing`.
#[inline]
pub(super) fn seek_set_open_fast(inst: &Rc<RefCell<PyInstance>>, offset: i64) -> Option<i64> {
    debug_assert!(offset >= 0);
    let inst_borrow = inst.try_borrow().ok()?;
    let state = inst_borrow.attrs.native_state_inline_ops()?;
    if !is_ops(state.ops) {
        return None;
    }
    // SAFETY: `is_ops(state.ops)` verifies private `BYTESIO_STATE_OPS`,
    // which is only ever constructed with `BytesIoState`.
    let mut st = unsafe { state.cell_unchecked::<BytesIoState>() }
        .try_borrow_mut()
        .ok()?;
    if st.closed {
        return None;
    }
    st.pos = offset;
    Some(offset)
}

/// Single-borrow open-state fast path for `io.BytesIO.seek(offset, whence)`.
/// Returns `None` for uninitialized, closed, negative `SEEK_SET`, invalid
/// `whence`, or positive `i64` overflow so the slow path raises exact errors.
/// Matches CPython 3.12.3 `SEEK_CUR`/`SEEK_END` clamping to 0 without
/// materializing `BytesBacking::Borrowed`.
#[inline]
pub(super) fn seek_open_fast(
    inst: &Rc<RefCell<PyInstance>>,
    offset: i64,
    whence: i64,
) -> Option<i64> {
    match whence {
        0 => {
            if offset < 0 {
                return None;
            }
            seek_set_open_fast(inst, offset)
        }
        1 | 2 => {
            let inst_borrow = inst.try_borrow().ok()?;
            let state = inst_borrow.attrs.native_state_inline_ops()?;
            if !is_ops(state.ops) {
                return None;
            }
            // SAFETY: `is_ops(state.ops)` verifies private `BYTESIO_STATE_OPS`,
            // which is only ever constructed with `BytesIoState`.
            let mut st = unsafe { state.cell_unchecked::<BytesIoState>() }
                .try_borrow_mut()
                .ok()?;
            if st.closed {
                return None;
            }
            let base = if whence == 1 {
                st.pos
            } else {
                i64::try_from(st.backing.len()).ok()?
            };
            let new_pos = add_clamped_seek(base, offset)?;
            st.pos = new_pos;
            Some(new_pos)
        }
        _ => None,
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
        let new_pos = match whence {
            0 => {
                if offset < 0 {
                    return Err(PyError::named(
                        "ValueError",
                        format!("negative seek value {offset}"),
                    ));
                }
                offset
            }
            1 => add_clamped_seek(st.pos, offset).ok_or_else(|| {
                PyError::named("OverflowError", "new position too large".to_string())
            })?,
            2 => {
                let buffer_len = i64::try_from(st.backing.len()).map_err(|_| {
                    PyError::named("OverflowError", "new position too large".to_string())
                })?;
                add_clamped_seek(buffer_len, offset).ok_or_else(|| {
                    PyError::named("OverflowError", "new position too large".to_string())
                })?
            }
            _ => {
                return Err(PyError::named(
                    "ValueError",
                    format!("invalid whence ({whence}, should be 0, 1 or 2)"),
                ));
            }
        };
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
        if size < st.backing.len() as i64 {
            let new_len =
                usize::try_from(size).expect("truncate size is validated as non-negative");
            match &mut st.backing {
                BytesBacking::Borrowed { ptr, len, .. } => {
                    // SAFETY: `st.backing` keeps `owner` alive during slice copy;
                    // `new_len < *len` is guaranteed by the enclosing `size < len` check.
                    let prefix = unsafe { std::slice::from_raw_parts(ptr.as_ptr(), *len) }
                        [..new_len]
                        .to_vec();
                    st.backing = BytesBacking::Inline(prefix);
                }
                _ => {
                    st.backing.with_vec_mut(|buffer| {
                        buffer.truncate(new_len);
                    });
                }
            }
        }
        // CPython reports the requested size even though truncating past EOF
        // does not extend an in-memory stream.
        Ok(size)
    })?
}

/// Copy up to `dest_len` bytes from an open stream cursor into
/// `dest_data[dest_offset..dest_offset + dest_len]`, rejecting a closed stream
/// inside the same `BytesIoState` borrow.
///
/// The destination may be a view of the stream's own buffer (e.g.
/// `b.readinto(b.getbuffer())`), so when the backing is `Shared` the two
/// handles are compared by identity: an aliasing copy takes one `borrow_mut`
/// and uses `copy_within` (memmove semantics), while a distinct destination
/// takes one shared and one exclusive borrow of different cells.
#[inline]
pub(super) fn read_into_open(
    inst: &Rc<RefCell<PyInstance>>,
    dest_data: &Rc<RefCell<Vec<u8>>>,
    dest_offset: usize,
    dest_len: usize,
    fn_name: &str,
) -> Result<usize> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        let position = st.pos;
        let (read_len, total, end) = match &st.backing {
            BytesBacking::Shared { buf: src_data, .. } if Rc::ptr_eq(dest_data, src_data) => {
                let mut buffer = dest_data.borrow_mut();
                let total = buffer.len();
                let start = clamp_start(position, total);
                let read_len = (total - start).min(dest_len);
                if read_len != 0 {
                    buffer.copy_within(start..start + read_len, dest_offset);
                }
                (read_len, total, start + read_len)
            }
            _ => st.backing.with_slice(|buffer| {
                let mut dest = dest_data.borrow_mut();
                let total = buffer.len();
                let start = clamp_start(position, total);
                let read_len = (total - start).min(dest_len);
                if read_len != 0 {
                    dest[dest_offset..dest_offset + read_len]
                        .copy_from_slice(&buffer[start..start + read_len]);
                }
                (read_len, total, start + read_len)
            }),
        };
        advance_cursor(st, position, total, end);
        Ok(read_len)
    })?
}

/// Copy up to `dest.len()` bytes from an open stream cursor into a distinct
/// mutable byte slice (such as an exact `bytearray` whose backing `Vec<u8>`
/// cannot alias `BytesBacking::Shared`), checking `st.closed` inside the same
/// `BytesIoState` borrow.
#[inline]
pub(super) fn read_into_slice_open(
    inst: &Rc<RefCell<PyInstance>>,
    dest: &mut [u8],
    fn_name: &str,
) -> Result<usize> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        let position = st.pos;
        debug_assert!(position >= 0);
        let (read_len, total, end) = st.backing.with_slice(|buffer| {
            let total = buffer.len();
            let start = clamp_start(position, total);
            let read_len = (total - start).min(dest.len());
            if read_len != 0 {
                dest[..read_len].copy_from_slice(&buffer[start..start + read_len]);
            }
            (read_len, total, start + read_len)
        });
        if read_len != 0 {
            st.pos = end as i64;
        } else {
            advance_cursor(st, position, total, end);
        }
        Ok(read_len)
    })?
}

pub(super) fn next_line(inst: &Rc<RefCell<PyInstance>>, fn_name: &str) -> Result<Option<Value>> {
    with_state(inst, fn_name, |st| {
        if st.closed {
            return Err(closed_error_dot());
        }
        let position = st.pos;
        let next = st
            .backing
            .with_slice(|buffer| next_line_from_slice(buffer, position));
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
    use super::{
        BYTESIO_STATE_OPS, POOL_BYTESIO_MAX_BUF_CAP, POOL_BYTESIO_STATE, POOL_BYTESIO_STATE_CAP,
        alloc_state_from_slice, buffer_handle, bytesio_recycle_storage, close, contents,
        initialize_borrowed, initialize_from_slice, seek, truncate, write,
    };
    use crate::interpreter::Interpreter;
    use crate::value::{PyClass, Value, ValueKind};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn pool_len() -> usize {
        POOL_BYTESIO_STATE.with(|pool| pool.borrow().len())
    }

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

        // Verify fast-method registry keys match the wired class methods.
        let sio_cls_val = interp
            .get_attr(&io_mod, "StringIO")
            .expect("StringIO class");
        let ValueKind::PyClass(sio_class) = sio_cls_val.kind() else {
            panic!("io.StringIO must be a class");
        };
        for (method, expected) in [
            ("readline", "io.StringIO.readline"),
            ("write", "io.StringIO.write"),
            ("getvalue", "io.StringIO.getvalue"),
            ("seek", "io.StringIO.seek"),
            ("tell", "io.StringIO.tell"),
        ] {
            let attr = crate::interpreter::lookup_class_attr(sio_class, method).expect(method);
            assert!(
                matches!(attr.kind(), ValueKind::BuiltinFunction(n) if n == expected),
                "unexpected StringIO.{method} registry name: {attr:?}"
            );
        }
        for (method, expected) in [
            ("read", "io.BytesIO.read"),
            ("readline", "io.BytesIO.readline"),
            ("readlines", "io.BytesIO.readlines"),
            ("write", "io.BytesIO.write"),
            ("getvalue", "io.BytesIO.getvalue"),
            ("readinto", "io.BytesIO.readinto"),
            ("seek", "io.BytesIO.seek"),
            ("tell", "io.BytesIO.tell"),
        ] {
            let attr = crate::interpreter::lookup_class_attr(class, method).expect(method);
            assert!(
                matches!(attr.kind(), ValueKind::BuiltinFunction(n) if n == expected),
                "unexpected BytesIO.{method} registry name: {attr:?}"
            );
        }
    }

    #[test]
    fn bytesio_borrowed_cow_and_pool_recycle() {
        std::thread::spawn(|| {
            assert_eq!(pool_len(), 0);
            let cls = Rc::new(RefCell::new(PyClass::new(
                "BytesIO",
                "BytesIO",
                None,
                indexmap::IndexMap::new(),
            )));
            let original = Value::bytes(vec![b'a'; POOL_BYTESIO_MAX_BUF_CAP + 128]);
            let (bio, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
            let rc = bio.as_py_instance_rc().unwrap();
            initialize_borrowed(rc, original.clone());

            // Read-only getvalue returns identical immutable bytes without copying.
            let gv = contents(rc, "getvalue").unwrap();
            assert!(gv.is_identical_to(&original));

            // Dropping a Borrowed BytesIO (even for >1024 B bytes) releases the
            // borrowed Value and parks the empty cell in POOL_BYTESIO_STATE.
            drop(bio);
            assert_eq!(pool_len(), 1);

            // COW promotion on write and truncate leaves `original` untouched.
            let (bio2, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
            let rc2 = bio2.as_py_instance_rc().unwrap();
            initialize_borrowed(rc2, original.clone());
            assert_eq!(pool_len(), 0);
            write(rc2, b"XYZ").unwrap();
            let gv2 = contents(rc2, "getvalue").unwrap();
            let bytes_slice = |v: &Value| -> Vec<u8> {
                match v.kind() {
                    ValueKind::Bytes(b) => b.as_slice().to_vec(),
                    _ => panic!("expected bytes, got {v:?}"),
                }
            };
            assert_eq!(&bytes_slice(&gv2)[..4], b"XYZa");
            assert_eq!(&bytes_slice(&original)[..4], b"aaaa");
            truncate(rc2, 5, "truncate").unwrap();
            assert_eq!(bytes_slice(&contents(rc2, "getvalue").unwrap()), b"XYZaa");
            assert_eq!(bytes_slice(&original).len(), POOL_BYTESIO_MAX_BUF_CAP + 128);
            drop(bio2);
        })
        .join()
        .expect("bytesio borrowed cow test thread");
    }

    #[test]
    fn bytesio_state_pool_recycles_inline_skips_shared_and_oversized() {
        std::thread::spawn(|| {
            assert_eq!(pool_len(), 0);
            let cls = Rc::new(RefCell::new(PyClass::new(
                "BytesIO",
                "BytesIO",
                None,
                indexmap::IndexMap::new(),
            )));

            // 1. Inline small buffer recycles with pos/closed/data reset.
            let (bio, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
            let rc = bio.as_py_instance_rc().unwrap();
            initialize_from_slice(rc, b"hello");
            write(rc, b" world").unwrap();
            seek(rc, 3, 0, "seek").unwrap();
            close(rc).unwrap();
            drop(bio);
            assert_eq!(pool_len(), 1);

            let (bio2, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
            let rc2 = bio2.as_py_instance_rc().unwrap();
            initialize_from_slice(rc2, b"");
            assert_eq!(pool_len(), 0);
            let val2 = contents(rc2, "getvalue").unwrap();
            let ValueKind::Bytes(bytes2) = val2.kind() else {
                panic!("expected bytes");
            };
            assert_eq!(bytes2.as_slice(), b"");
            assert_eq!(seek(rc2, 0, 1, "tell").unwrap(), 0);
            drop(bio2);
            assert_eq!(pool_len(), 1);

            // 2. Promoted Shared (memoryview getbuffer) must NEVER park.
            let (bio_shared, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
            let rc_s = bio_shared.as_py_instance_rc().unwrap();
            initialize_from_slice(rc_s, b"abc");
            assert_eq!(pool_len(), 0);
            let _buf = buffer_handle(rc_s, "getbuffer").unwrap();
            drop(_buf);
            drop(bio_shared);
            assert_eq!(pool_len(), 0);

            // 3. Oversized buffer (> 1024 B) must NEVER park.
            let (bio_big, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
            let rc_b = bio_big.as_py_instance_rc().unwrap();
            let big_data = vec![b'z'; POOL_BYTESIO_MAX_BUF_CAP + 64];
            initialize_from_slice(rc_b, &big_data);
            drop(bio_big);
            assert_eq!(pool_len(), 0);

            // 4. Capacity bound (16) is strictly enforced.
            let cells: Vec<_> = (0..POOL_BYTESIO_STATE_CAP + 5)
                .map(|_| alloc_state_from_slice(b"ab"))
                .collect();
            for cell in cells {
                bytesio_recycle_storage(cell);
            }
            assert_eq!(pool_len(), POOL_BYTESIO_STATE_CAP);
        })
        .join()
        .expect("bytesio state pool test thread");
    }

    #[test]
    fn bytesio_borrowed_cursor_handles_empty_small_heap_and_shared_loop_step() {
        use super::{bytesio_loop_step, read, read_line, read_lines};
        use pyrust_core::NativeLoopStep;

        let cls = Rc::new(RefCell::new(PyClass::new(
            "BytesIO",
            "BytesIO",
            None,
            indexmap::IndexMap::new(),
        )));
        let samples: [&[u8]; 4] = [
            b"",
            b"x",
            b"a\nbb\nccc",
            b"line_0001_padded_to_heap_bytes\nline_0002_padded_to_heap_bytes\nlast",
        ];
        for sample in samples {
            let val = Value::bytes_from_slice(sample);
            let (bio, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
            let rc = bio.as_py_instance_rc().unwrap();
            initialize_borrowed(rc, val.clone());

            let expected: Vec<Vec<u8>> = if sample.is_empty() {
                Vec::new()
            } else {
                sample
                    .split_inclusive(|&b| b == b'\n')
                    .map(|s| s.to_vec())
                    .collect()
            };

            // 1. Direct `bytesio_loop_step` on Borrowed backing.
            let state = rc
                .borrow()
                .attrs
                .native_state_inline_ops()
                .expect("state attached")
                .clone();
            let mut got = Vec::new();
            loop {
                match bytesio_loop_step(&state) {
                    NativeLoopStep::Item(line) => got.push(line.as_bytes().unwrap().to_vec()),
                    NativeLoopStep::Exhausted => break,
                    NativeLoopStep::Fallback => panic!("unexpected Fallback loop step"),
                    NativeLoopStep::Error(e) => panic!("unexpected Error loop step: {e}"),
                }
            }
            assert_eq!(got, expected);

            // 2. Seek back and verify read / readline / readlines.
            seek(rc, 0, 0, "seek").unwrap();
            let full = read(rc, None, "read").unwrap();
            assert_eq!(full.as_bytes().unwrap(), sample);
            seek(rc, 0, 0, "seek").unwrap();
            let lines = read_lines(rc, -1, "readlines").unwrap();
            let got_lines: Vec<Vec<u8>> = lines
                .iter()
                .map(|v| v.as_bytes().unwrap().to_vec())
                .collect();
            assert_eq!(got_lines, expected);

            // 3. Promote to Shared and verify `bytesio_loop_step` & `readline`.
            let _buf = buffer_handle(rc, "getbuffer").unwrap();
            seek(rc, 0, 0, "seek").unwrap();
            let mut got_shared = Vec::new();
            loop {
                match bytesio_loop_step(&state) {
                    NativeLoopStep::Item(line) => {
                        got_shared.push(line.as_bytes().unwrap().to_vec())
                    }
                    NativeLoopStep::Exhausted => break,
                    NativeLoopStep::Fallback => panic!("unexpected Fallback shared loop step"),
                    NativeLoopStep::Error(e) => panic!("unexpected Error shared loop step: {e}"),
                }
            }
            assert_eq!(got_shared, expected);
            seek(rc, 0, 0, "seek").unwrap();
            if let Some(first) = expected.first() {
                let line0 = read_line(rc, None, "readline").unwrap();
                assert_eq!(line0.as_bytes().unwrap(), first.as_slice());
            } else {
                let line0 = read_line(rc, None, "readline").unwrap();
                assert_eq!(line0.as_bytes().unwrap(), b"");
            }
        }
    }

    #[test]
    fn bytesio_read_into_open_and_slice_open_cover_all_backings_closed_and_aliasing() {
        use super::{read_into_open, read_into_slice_open};

        let cls = Rc::new(RefCell::new(PyClass::new(
            "BytesIO",
            "BytesIO",
            None,
            indexmap::IndexMap::new(),
        )));

        // 1. Borrowed backing: partial, zero-len, EOF, past-EOF, closed.
        let (bio, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
        let rc = bio.as_py_instance_rc().unwrap();
        initialize_borrowed(rc, Value::bytes_from_slice(b"abcdef"));

        let mut dst = [b'Z'; 4];
        assert_eq!(read_into_slice_open(rc, &mut dst, "readinto").unwrap(), 4);
        assert_eq!(&dst, b"abcd");
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 4);

        let mut empty = [];
        assert_eq!(read_into_slice_open(rc, &mut empty, "readinto").unwrap(), 0);
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 4);

        assert_eq!(read_into_slice_open(rc, &mut dst, "readinto").unwrap(), 2);
        assert_eq!(&dst, b"efcd");
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 6);

        assert_eq!(read_into_slice_open(rc, &mut dst, "readinto").unwrap(), 0);
        seek(rc, 20, 0, "seek").unwrap();
        assert_eq!(read_into_slice_open(rc, &mut dst, "readinto").unwrap(), 0);
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 20);

        // 2. Inline backing after write.
        seek(rc, 0, 0, "seek").unwrap();
        write(rc, b"XY").unwrap();
        seek(rc, 0, 0, "seek").unwrap();
        let mut dst2 = [0u8; 6];
        assert_eq!(read_into_slice_open(rc, &mut dst2, "readinto").unwrap(), 6);
        assert_eq!(&dst2, b"XYcdef");

        // 3. Shared backing: self-aliasing via read_into_open + distinct slice.
        let (shared_buf, _exports) = buffer_handle(rc, "getbuffer").unwrap();
        seek(rc, 2, 0, "seek").unwrap();
        assert_eq!(
            read_into_open(rc, &shared_buf, 0, 6, "readinto").unwrap(),
            4
        );
        assert_eq!(shared_buf.borrow().as_slice(), b"cdefef");
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 6);

        seek(rc, 1, 0, "seek").unwrap();
        let mut dst3 = [0u8; 3];
        assert_eq!(read_into_slice_open(rc, &mut dst3, "readinto").unwrap(), 3);
        assert_eq!(&dst3, b"def");

        // 4. Closed stream raises ValueError inside single borrow.
        drop(_exports);
        close(rc).unwrap();
        let err1 = read_into_slice_open(rc, &mut dst3, "readinto").unwrap_err();
        assert!(err1.class_name_is("ValueError"));
        let err2 = read_into_open(rc, &shared_buf, 0, 2, "readinto").unwrap_err();
        assert!(err2.class_name_is("ValueError"));
    }

    #[test]
    fn bytesio_seek_and_tell_open_fast_preserve_cow_and_clamp() {
        use super::{seek_open_fast, seek_set_open_fast, tell_open_fast};

        let cls = Rc::new(RefCell::new(PyClass::new(
            "BytesIO",
            "BytesIO",
            None,
            indexmap::IndexMap::new(),
        )));

        // Uninitialized instance bails out cleanly.
        let (uninit, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
        let uninit_rc = uninit.as_py_instance_rc().unwrap();
        assert_eq!(tell_open_fast(uninit_rc), None);
        assert_eq!(seek_set_open_fast(uninit_rc, 0), None);
        assert_eq!(seek_open_fast(uninit_rc, 0, 1), None);

        // Borrowed COW backing: seek/tell never materialize the borrowed bytes.
        let original = Value::bytes(vec![b'k'; 2048]);
        let (bio, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
        let rc = bio.as_py_instance_rc().unwrap();
        initialize_borrowed(rc, original.clone());

        assert_eq!(tell_open_fast(rc), Some(0));
        assert_eq!(seek_set_open_fast(rc, 100), Some(100));
        assert_eq!(tell_open_fast(rc), Some(100));
        assert_eq!(seek_open_fast(rc, -25, 1), Some(75));
        assert_eq!(seek_open_fast(rc, -500, 1), Some(0));
        assert_eq!(seek_open_fast(rc, -8, 2), Some(2040));
        assert_eq!(seek_open_fast(rc, -5000, 2), Some(0));
        assert_eq!(seek_open_fast(rc, 50, 2), Some(2098));
        assert_eq!(tell_open_fast(rc), Some(2098));
        assert_eq!(seek_open_fast(rc, i64::MIN, 1), Some(0));

        // Negative SEEK_SET, invalid whence, and positive overflow bail out.
        assert_eq!(seek_open_fast(rc, -1, 0), None);
        assert_eq!(seek_open_fast(rc, 0, 3), None);
        assert_eq!(seek_open_fast(rc, 0, -1), None);
        assert_eq!(seek_set_open_fast(rc, 10), Some(10));
        assert_eq!(seek_open_fast(rc, i64::MAX, 1), None);
        assert_eq!(seek_open_fast(rc, i64::MAX, 2), None);
        assert_eq!(tell_open_fast(rc), Some(10));

        // Still borrowed (identical Value object on getvalue).
        assert!(contents(rc, "getvalue").unwrap().is_identical_to(&original));

        // Closed stream bails out cleanly.
        close(rc).unwrap();
        assert_eq!(tell_open_fast(rc), None);
        assert_eq!(seek_set_open_fast(rc, 0), None);
        assert_eq!(seek_open_fast(rc, 0, 1), None);
    }

    #[test]
    fn bytesio_write_covers_inline_eof_overwrite_gap_overflow_uninit_and_closed() {
        let cls = Rc::new(RefCell::new(PyClass::new(
            "BytesIO",
            "BytesIO",
            None,
            indexmap::IndexMap::new(),
        )));

        // Uninitialized instance: empty write is Ok(0), non-empty raises TypeError.
        let (uninit, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
        let uninit_rc = uninit.as_py_instance_rc().unwrap();
        assert_eq!(write(uninit_rc, b"").unwrap(), 0);
        let uninit_err = write(uninit_rc, b"a").unwrap_err();
        assert!(uninit_err.class_name_is("TypeError"));

        // Inline EOF append (empty and non-empty), overwrite, straddle, and NUL gap.
        let (bio, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
        let rc = bio.as_py_instance_rc().unwrap();
        initialize_from_slice(rc, b"");
        assert_eq!(write(rc, b"").unwrap(), 0);
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 0);
        assert_eq!(write(rc, b"abcd").unwrap(), 4);
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 4);
        assert_eq!(write(rc, b"").unwrap(), 0);
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 4);
        assert_eq!(write(rc, b"ef").unwrap(), 2);
        assert_eq!(
            contents(rc, "getvalue").unwrap().as_bytes().unwrap(),
            b"abcdef"
        );

        seek(rc, 1, 0, "seek").unwrap();
        assert_eq!(write(rc, b"XY").unwrap(), 2);
        assert_eq!(
            contents(rc, "getvalue").unwrap().as_bytes().unwrap(),
            b"aXYdef"
        );
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 3);

        seek(rc, 5, 0, "seek").unwrap();
        assert_eq!(write(rc, b"Z!").unwrap(), 2);
        assert_eq!(
            contents(rc, "getvalue").unwrap().as_bytes().unwrap(),
            b"aXYdeZ!"
        );
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 7);

        seek(rc, 10, 0, "seek").unwrap();
        assert_eq!(write(rc, b"Q").unwrap(), 1);
        assert_eq!(
            contents(rc, "getvalue").unwrap().as_bytes().unwrap(),
            b"aXYdeZ!\x00\x00\x00Q"
        );
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), 11);

        // Cursor overflow leaves position and contents untouched.
        seek(rc, i64::MAX, 0, "seek").unwrap();
        let ov_err = write(rc, b"a").unwrap_err();
        assert!(ov_err.class_name_is("OverflowError"));
        assert_eq!(seek(rc, 0, 1, "tell").unwrap(), i64::MAX);
        assert_eq!(
            contents(rc, "getvalue").unwrap().as_bytes().unwrap(),
            b"aXYdeZ!\x00\x00\x00Q"
        );

        // Borrowed COW backing EOF append leaves original bytes intact.
        let orig = Value::bytes_from_slice(b"seed");
        let (bio_b, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
        let rc_b = bio_b.as_py_instance_rc().unwrap();
        initialize_borrowed(rc_b, orig.clone());
        seek(rc_b, 4, 0, "seek").unwrap();
        assert_eq!(write(rc_b, b"_ok").unwrap(), 3);
        assert_eq!(
            contents(rc_b, "getvalue").unwrap().as_bytes().unwrap(),
            b"seed_ok"
        );
        assert_eq!(orig.as_bytes().unwrap(), b"seed");

        // Shared backing: BufferError while exported, append succeeds after release.
        let (_buf, exports) = buffer_handle(rc_b, "getbuffer").unwrap();
        exports.set(1);
        assert!(write(rc_b, b"x").unwrap_err().class_name_is("BufferError"));
        assert!(write(rc_b, b"").unwrap_err().class_name_is("BufferError"));
        exports.set(0);
        drop(exports);
        assert_eq!(write(rc_b, b"!").unwrap(), 1);
        assert_eq!(
            contents(rc_b, "getvalue").unwrap().as_bytes().unwrap(),
            b"seed_ok!"
        );

        // Closed stream rejects both empty and non-empty writes with ValueError.
        close(rc_b).unwrap();
        assert!(write(rc_b, b"").unwrap_err().class_name_is("ValueError"));
        assert!(write(rc_b, b"a").unwrap_err().class_name_is("ValueError"));
    }
}
