//! Character-oriented buffer policy for `io.StringIO`.
//!
//! The `io` module facade owns Python argument validation and closed-stream
//! errors. This module owns Unicode-character cursor semantics, the `newline`
//! translation / line-splitting policy (CPython's `Modules/_io/stringio.c`), and
//! the per-instance buffer state.
//!
//! # State layout (#4009, #4137)
//!
//! The text, its codepoint length, the `newline` mode, the line endings seen
//! so far, the character cursor `pos`, and the `closed` flag all live in a
//! [`StringIoState`] attached with [`set_native_state_with_ops`]
//! (`STRINGIO_STATE_OPS`): an invisible native slot, so nothing about it shows
//! through `vars()`, `dir()`, or `hasattr()`. A missing state means `__new__`
//! ran without `__init__` (CPython's `CHECK_INITIALIZED`).
//!
//! `STRINGIO_STATE_OPS` publishes [`BuiltinTypeOps::loop_step`] so `for line
//! in sio:` steps directly through `IterState::NativeStep` while sharing `pos`
//! and `closed` with `readline()`, `next()`, `tell()`, `seek()`, `truncate()`,
//! and `close()`.
//!
//! # Linear-time cursor
//!
//! The buffer is UTF-8 (CESU-8 for lone surrogates), so a character cursor
//! has to be resolved to a byte offset. The state memoises one
//! `(codepoint, byte)` boundary pair (the end of the last read or write) and
//! resolves a cursor from the nearest of the buffer start, that memo, and the
//! buffer end. Sequential `readline()` / iteration / `read(k)` therefore cost
//! O(line) and appends at EOF are amortised O(len), instead of re-walking
//! (and, before #4009, copying) the whole buffer on every call. A buffer that
//! has only ever held ASCII text skips the resolution entirely: there a
//! character index *is* the byte index.
//!
//! Character cursors are resolved by counting codepoint lead bytes, never by
//! decoding `char`s: the buffer may hold lone surrogates (e.g.
//! `surrogateescape`-decoded text that `email` feeds through a StringIO), and
//! a surrogate is not a valid `char` (#3315).

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use pyrust_core::{
    InlineNativeStateOps, InlineOpsCell, InlineOpsStateRc, NativeLoopStep, str_codepoint_count,
    str_codepoint_offset,
};

use crate::error::{PyError, Result};
use crate::value::{PyClass, PyInstance, Value};

use super::open_helpers::{closed_error, closed_error_dot};

/// The `newline` mode of a `StringIO`: CPython's `readuniversal` /
/// `readtranslate` / `readnl` / `writenl` quadruple.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Newline {
    /// `newline=None`: universal newlines, translated to `\n` on write.
    Universal,
    /// `newline=""`: universal line splitting, no translation.
    Untranslated,
    /// `newline="\n"` (the default): no translation, split on `\n` only.
    Lf,
    /// `newline="\r"`: `\n` is written as `\r`, lines split on `\r` only.
    Cr,
    /// `newline="\r\n"`: `\n` is written as `\r\n`, lines split on `\r\n`.
    CrLf,
}

impl Newline {
    /// The mode of a legal `newline` text. CPython compares C strings, so a
    /// text starting with NUL counts as the empty string.
    pub(super) fn from_text(text: &str) -> Option<Newline> {
        match text {
            "\n" => Some(Newline::Lf),
            "\r" => Some(Newline::Cr),
            "\r\n" => Some(Newline::CrLf),
            _ if text.is_empty() || text.starts_with('\0') => Some(Newline::Untranslated),
            _ => None,
        }
    }

    /// The `readnl` value reported by `__getstate__`.
    fn to_value(self) -> Value {
        match self {
            Newline::Universal => Value::none(),
            Newline::Untranslated => Value::string(""),
            Newline::Lf => Value::string("\n"),
            Newline::Cr => Value::string("\r"),
            Newline::CrLf => Value::string("\r\n"),
        }
    }
}

const SEEN_LF: u8 = 1;
const SEEN_CR: u8 = 2;
const SEEN_CRLF: u8 = 4;

/// Per-instance `StringIO` buffer state (see the module docs).
pub(super) struct StringIoState {
    /// The stream contents.
    buf: String,
    /// Codepoints in `buf`, maintained incrementally.
    char_len: usize,
    /// Every byte of `buf` is ASCII, so codepoint and byte indices coincide.
    /// Writes only ever clear it; `truncate` and `__setstate__` recompute it.
    ascii: bool,
    /// Memoised boundary: codepoint `memo_char` starts at byte `memo_byte`.
    /// Always a valid pair for the current `buf`.
    memo_char: usize,
    memo_byte: usize,
    /// The `newline` mode the stream was created with.
    newline: Newline,
    /// `SEEN_*` bits: the line endings written so far.
    seen: u8,
    /// Current character cursor (non-negative; may exceed `char_len`).
    pub(super) pos: i64,
    /// True once `close()` / `__exit__()` has closed the stream.
    pub(super) closed: bool,
}

impl StringIoState {
    fn new(newline: Newline) -> Self {
        StringIoState {
            buf: String::new(),
            char_len: 0,
            ascii: true,
            memo_char: 0,
            memo_byte: 0,
            newline,
            seen: 0,
            pos: 0,
            closed: false,
        }
    }

    fn write_text(&mut self, text: &str) -> Result<usize> {
        if text.is_empty() {
            return Ok(0);
        }
        let text_ascii = text.is_ascii();
        let input_len = if text_ascii {
            text.len()
        } else {
            str_codepoint_count(text)
        };
        let (stored, seen) = translate_for_write(self.newline, text);
        let written_len = match &stored {
            Cow::Borrowed(_) => input_len,
            Cow::Owned(stored) if text_ascii => stored.len(),
            Cow::Owned(stored) => str_codepoint_count(stored),
        };
        let written_len_i64 = i64::try_from(written_len).map_err(|_| position_too_large())?;
        let pos_i64 = self.pos;
        let new_pos_i64 = pos_i64
            .checked_add(written_len_i64)
            .ok_or_else(position_too_large)?;
        let pos = usize::try_from(pos_i64).map_err(|_| position_too_large())?;
        let new_pos = usize::try_from(new_pos_i64).map_err(|_| position_too_large())?;
        self.splice(pos, new_pos, &stored, text_ascii)?;
        self.seen |= seen;
        self.pos = new_pos_i64;
        Ok(input_len)
    }

    /// Replace the contents verbatim (`__setstate__`).
    fn replace_buffer(&mut self, text: &str) {
        self.buf.clear();
        self.buf.push_str(text);
        self.ascii = text.is_ascii();
        self.char_len = if self.ascii {
            text.len()
        } else {
            str_codepoint_count(text)
        };
        self.memo_char = 0;
        self.memo_byte = 0;
    }

    #[inline]
    fn remember(&mut self, char_pos: usize, byte_pos: usize) {
        debug_assert!(char_pos <= self.char_len && byte_pos <= self.buf.len());
        self.memo_char = char_pos;
        self.memo_byte = byte_pos;
    }

    /// Byte offset of the codepoint boundary `index` (`<= char_len`),
    /// walking from the nearest known boundary. Memoises the result.
    fn byte_offset(&mut self, index: usize) -> usize {
        debug_assert!(index <= self.char_len);
        if self.ascii {
            return index;
        }
        let (memo_char, memo_byte) = (self.memo_char, self.memo_byte);
        let byte = if index >= memo_char {
            let ahead = index - memo_char;
            let to_end = self.char_len - index;
            if to_end < ahead {
                codepoint_offset_back(self.buf.as_bytes(), self.buf.len(), to_end)
            } else {
                memo_byte + str_codepoint_offset(&self.buf[memo_byte..], ahead)
            }
        } else {
            let behind = memo_char - index;
            if index < behind {
                str_codepoint_offset(&self.buf, index)
            } else {
                codepoint_offset_back(self.buf.as_bytes(), memo_byte, behind)
            }
        };
        self.remember(index, byte);
        byte
    }

    /// Byte offset `count` codepoints past the boundary at byte `from`,
    /// clamped to the end of the buffer.
    #[inline]
    fn advance(&self, from: usize, count: usize) -> usize {
        if self.ascii {
            from.saturating_add(count).min(self.buf.len())
        } else {
            from + str_codepoint_offset(&self.buf[from..], count)
        }
    }

    /// `read(size)` from codepoint `start` (`<= char_len`): the byte range of
    /// the text read and the codepoint the read ends at.
    fn read_span(&mut self, start: usize, size: Option<usize>) -> (usize, usize, usize) {
        let end = match size {
            None => self.char_len,
            Some(size) => start.saturating_add(size).min(self.char_len),
        };
        let start_byte = self.byte_offset(start);
        let end_byte = if end == self.char_len {
            self.buf.len()
        } else {
            self.advance(start_byte, end - start)
        };
        self.remember(end, end_byte);
        (start_byte, end_byte, end)
    }

    /// The line starting at codepoint `start` (`<= char_len`), at most
    /// `limit` codepoints long: its byte range and the codepoint it ends at.
    fn line_span(&mut self, start: usize, limit: Option<usize>) -> (usize, usize, usize) {
        let start_byte = self.byte_offset(start);
        let (bytes, chars) = line_extent(&self.buf[start_byte..], self.ascii, limit, self.newline);
        let end_byte = start_byte + bytes;
        self.remember(start + chars, end_byte);
        (start_byte, end_byte, start + chars)
    }

    /// Store `text` (ASCII iff `text_ascii`) at codepoint `pos`, overwriting
    /// existing characters and NUL-padding a gap past EOF; `new_pos` is `pos`
    /// plus the codepoints in `text`. On error nothing changes.
    fn splice(&mut self, pos: usize, new_pos: usize, text: &str, text_ascii: bool) -> Result<()> {
        let total = self.char_len;
        if pos >= total {
            // Append at (or NUL-pad up to and append past) EOF.
            let pad = pos - total;
            let capacity = self
                .buf
                .len()
                .checked_add(pad)
                .and_then(|size| size.checked_add(text.len()))
                .ok_or_else(buffer_too_large)?;
            check_capacity(capacity)?;
            reserve(&mut self.buf, capacity)?;
            self.buf.extend(std::iter::repeat_n('\0', pad));
            self.buf.push_str(text);
            self.char_len = new_pos;
            self.ascii &= text_ascii;
            self.remember(new_pos, self.buf.len());
            return Ok(());
        }
        // Overwrite inside the buffer, possibly running past EOF.
        let prefix_byte = self.byte_offset(pos);
        let end = new_pos.min(total);
        let end_byte = if end == total {
            self.buf.len()
        } else {
            self.advance(prefix_byte, end - pos)
        };
        let capacity = prefix_byte
            .checked_add(text.len())
            .and_then(|size| size.checked_add(self.buf.len() - end_byte))
            .ok_or_else(buffer_too_large)?;
        check_capacity(capacity)?;
        reserve(&mut self.buf, capacity)?;
        self.buf.replace_range(prefix_byte..end_byte, text);
        self.char_len = total.max(new_pos);
        self.ascii &= text_ascii;
        self.remember(new_pos, prefix_byte + text.len());
        Ok(())
    }

    /// Cut the buffer to its first `size` codepoints (`size < char_len`).
    fn truncate(&mut self, size: usize) {
        let byte = self.byte_offset(size);
        self.buf.truncate(byte);
        // Like CPython's `resize_buffer`, release a mostly unused allocation.
        if byte < self.buf.capacity() / 2 {
            self.buf.shrink_to(byte);
        }
        self.char_len = size;
        if !self.ascii {
            self.ascii = self.buf.is_ascii();
        }
        self.remember(size, byte);
    }
}

/// Byte offset `n` codepoints before the boundary at byte `end`. Counts
/// codepoint lead bytes, so lone surrogates are single codepoints (#3315).
fn codepoint_offset_back(bytes: &[u8], end: usize, n: usize) -> usize {
    let mut i = end;
    let mut remaining = n;
    while remaining > 0 {
        i -= 1;
        if bytes[i] & 0xC0 != 0x80 {
            remaining -= 1;
        }
    }
    i
}

fn buffer_too_large() -> PyError {
    PyError::named("OverflowError", "new buffer size too large".to_string())
}

fn position_too_large() -> PyError {
    PyError::named("OverflowError", "new position too large".to_string())
}

fn check_capacity(capacity: usize) -> Result<()> {
    if capacity > u32::MAX as usize {
        return Err(buffer_too_large());
    }
    Ok(())
}

/// Grow `buf` to hold `capacity` bytes: amortised doubling, falling back to
/// an exact reservation before reporting `MemoryError`.
fn reserve(buf: &mut String, capacity: usize) -> Result<()> {
    let additional = capacity.saturating_sub(buf.len());
    if buf.capacity() - buf.len() >= additional {
        return Ok(());
    }
    if buf.try_reserve(additional).is_ok() {
        return Ok(());
    }
    buf.try_reserve_exact(additional)
        .map_err(|_| PyError::named("MemoryError", String::new()))
}

/// `StringIO`'s native step reads the buffer directly, which CPython only does
/// for the exact type; a subclass iterates through `self.readline()` so an
/// overriding `readline` must run.
fn stringio_loop_step_admits_class(class: &PyClass) -> bool {
    class.error_name == Some("_io.StringIO")
}

static STRINGIO_STATE_OPS: InlineNativeStateOps = InlineNativeStateOps {
    is_internal_storage: true,
    copy_storage: Some(stringio_copy_storage),
    loop_step: Some(stringio_loop_step),
    loop_step_next_name: Some(super::__pyfn_StringIO____next___NAME),
    loop_step_admits_class: Some(stringio_loop_step_admits_class),
    gc_traverse: None,
    gc_clear: None,
    recycle: None,
};

#[inline]
pub(super) fn is_ops(ops: &'static InlineNativeStateOps) -> bool {
    std::ptr::eq(ops, &STRINGIO_STATE_OPS)
}

fn stringio_copy_storage(state: &InlineOpsStateRc) -> Option<InlineOpsStateRc> {
    if !is_ops(state.ops) {
        return None;
    }
    // SAFETY: `STRINGIO_STATE_OPS` is private to this module and only ever
    // paired with `StringIoState` in `InlineOpsCell::new`.
    let st = unsafe { state.cell_unchecked::<StringIoState>() }.borrow();
    let cloned = StringIoState {
        buf: st.buf.clone(),
        char_len: st.char_len,
        ascii: st.ascii,
        memo_char: st.memo_char,
        memo_byte: st.memo_byte,
        newline: st.newline,
        seen: st.seen,
        pos: st.pos,
        closed: st.closed,
    };
    Some(Rc::new(InlineOpsCell::new(&STRINGIO_STATE_OPS, cloned)))
}

fn stringio_loop_step(state: &InlineOpsStateRc) -> NativeLoopStep {
    debug_assert!(is_ops(state.ops));
    // SAFETY: `stringio_loop_step` is only registered on private
    // `STRINGIO_STATE_OPS`, which is only ever constructed with `StringIoState`.
    let Ok(mut st) = unsafe { state.cell_unchecked::<StringIoState>() }.try_borrow_mut() else {
        return NativeLoopStep::Fallback;
    };
    if st.closed {
        return NativeLoopStep::Error(closed_error());
    }
    let start = clamp_start(st.pos, st.char_len);
    if start >= st.char_len {
        return NativeLoopStep::Exhausted;
    }
    let (start_byte, end_byte, end) = st.line_span(start, None);
    let line = Value::string(&st.buf[start_byte..end_byte]);
    st.pos = end as i64;
    NativeLoopStep::Item(line)
}

/// CPython's `CHECK_INITIALIZED` error (`__new__` ran but `__init__` did not).
#[cold]
#[inline(never)]
fn uninitialized() -> PyError {
    PyError::named(
        "ValueError",
        "I/O operation on uninitialized object".to_string(),
    )
}

#[cold]
#[inline(never)]
fn reentrant_error() -> PyError {
    PyError::named(
        "RuntimeError",
        "reentrant mutable borrow of 'StringIO' internal state".to_string(),
    )
}

/// Run `f` on the native state of `inst`. A missing state is CPython's
/// `CHECK_INITIALIZED` error. `f` never calls back into Python or borrows
/// `inst`, so the state borrow cannot be re-entered and no `Rc::clone` is
/// needed.
#[inline]
fn with_state<R>(
    inst: &Rc<RefCell<PyInstance>>,
    f: impl FnOnce(&mut StringIoState) -> R,
) -> Result<R> {
    let inst_borrow = inst.borrow();
    let Some(state) = inst_borrow.attrs.native_state_inline_ops() else {
        return Err(uninitialized());
    };
    if !is_ops(state.ops) {
        return Err(uninitialized());
    }
    // SAFETY: `is_ops(state.ops)` verifies private `STRINGIO_STATE_OPS`, which
    // is only ever constructed with `StringIoState`.
    let mut guard = unsafe { state.cell_unchecked::<StringIoState>() }
        .try_borrow_mut()
        .map_err(|_| reentrant_error())?;
    Ok(f(&mut guard))
}

/// The cursor clamped into the buffer, as CPython's overseek checks see it.
#[inline]
fn clamp_start(position: i64, char_len: usize) -> usize {
    usize::try_from(position)
        .unwrap_or(usize::MAX)
        .min(char_len)
}

/// `StringIO.__init__` state set-up: the initial value goes through the same
/// translation as `write()`, then the cursor returns to 0.
#[inline]
pub(super) fn initialize(
    inst: &Rc<RefCell<PyInstance>>,
    initial: &str,
    newline: Newline,
) -> Result<()> {
    let mut state = StringIoState::new(newline);
    if !initial.is_empty() {
        state.write_text(initial)?;
        state.pos = 0;
    }
    let cell: InlineOpsStateRc = Rc::new(InlineOpsCell::new(&STRINGIO_STATE_OPS, state));
    let replaced = inst.borrow_mut().attrs.set_native_state_inline_ops(cell);
    drop(replaced);
    Ok(())
}

/// `StringIO.__setstate__`: re-run `__init__(initial, newline)`, then keep the
/// already-translated text verbatim (it was translated when it was written).
pub(super) fn restore(
    inst: &Rc<RefCell<PyInstance>>,
    initial: &str,
    newline: Newline,
) -> Result<()> {
    let mut state = StringIoState::new(newline);
    if !initial.is_empty() {
        state.write_text(initial)?;
        state.pos = 0;
        state.replace_buffer(initial);
    }
    let cell: InlineOpsStateRc = Rc::new(InlineOpsCell::new(&STRINGIO_STATE_OPS, state));
    let replaced = inst.borrow_mut().attrs.set_native_state_inline_ops(cell);
    drop(replaced);
    Ok(())
}

/// The `readnl` item of `__getstate__`.
pub(super) fn newline_state(inst: &Rc<RefCell<PyInstance>>) -> Result<Value> {
    with_state(inst, |state| state.newline.to_value())
}

pub(super) fn is_initialized(inst: &Rc<RefCell<PyInstance>>) -> bool {
    with_state(inst, |_| ()).is_ok()
}

pub(super) fn close(inst: &Rc<RefCell<PyInstance>>) {
    let _ = with_state(inst, |state| {
        state.closed = true;
    });
}

/// The `newlines` property: the line endings seen so far, in the order
/// CPython's `IncrementalNewlineDecoder` reports them.
pub(super) fn newlines(inst: &Rc<RefCell<PyInstance>>) -> Result<Value> {
    let (newline, seen) = with_state(inst, |state| (state.newline, state.seen))?;
    if newline != Newline::Universal && newline != Newline::Untranslated {
        return Ok(Value::none());
    }
    let mut kinds = Vec::new();
    if seen & SEEN_CR != 0 {
        kinds.push(Value::string("\r"));
    }
    if seen & SEEN_LF != 0 {
        kinds.push(Value::string("\n"));
    }
    if seen & SEEN_CRLF != 0 {
        kinds.push(Value::string("\r\n"));
    }
    Ok(match kinds.len() {
        0 => Value::none(),
        1 => kinds.remove(0),
        _ => Value::tuple(kinds),
    })
}

/// What `write()` stores for `text`, and the line-ending bits it contained.
/// Every rewrite maps ASCII to ASCII, so the result is ASCII iff `text` is.
fn translate_for_write(mode: Newline, text: &str) -> (Cow<'_, str>, u8) {
    match mode {
        Newline::Lf => (Cow::Borrowed(text), 0),
        Newline::Cr => (replace_lf(text, "\r"), 0),
        Newline::CrLf => (replace_lf(text, "\r\n"), 0),
        Newline::Universal | Newline::Untranslated => {
            let bytes = text.as_bytes();
            let (mut crlf, mut cr, mut lf) = (0usize, 0usize, 0usize);
            let mut i = 0;
            while i < bytes.len() {
                match bytes[i] {
                    b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                        crlf += 1;
                        i += 1;
                    }
                    b'\r' => cr += 1,
                    b'\n' => lf += 1,
                    _ => {}
                }
                i += 1;
            }
            let mut seen = 0;
            if lf > 0 {
                seen |= SEEN_LF;
            }
            if cr > 0 {
                seen |= SEEN_CR;
            }
            if crlf > 0 {
                seen |= SEEN_CRLF;
            }
            if mode == Newline::Universal && (crlf > 0 || cr > 0) {
                let translated = text.replace("\r\n", "\n").replace('\r', "\n");
                (Cow::Owned(translated), seen)
            } else {
                (Cow::Borrowed(text), seen)
            }
        }
    }
}

fn replace_lf<'a>(text: &'a str, with: &str) -> Cow<'a, str> {
    if text.as_bytes().contains(&b'\n') {
        Cow::Owned(text.replace('\n', with))
    } else {
        Cow::Borrowed(text)
    }
}

/// `getvalue()` / the `value` item of `__getstate__`.
pub(super) fn getvalue(inst: &Rc<RefCell<PyInstance>>) -> Result<Value> {
    with_state(inst, |state| {
        if state.closed {
            return Err(closed_error());
        }
        Ok(Value::string(&state.buf))
    })?
}

/// Byte length of the line at the start of `window` (CPython's
/// `_PyIO_find_line_ending`): through the line terminator, or all of `window`
/// when it holds none. Every terminator is ASCII, so the result is a
/// codepoint boundary whenever it is not `window.len()`.
fn line_end(window: &[u8], mode: Newline) -> usize {
    let len = window.len();
    match mode {
        // The text was already translated on write: only `\n` is a terminator.
        Newline::Universal | Newline::Lf => memchr::memchr(b'\n', window).map_or(len, |i| i + 1),
        Newline::Cr => memchr::memchr(b'\r', window).map_or(len, |i| i + 1),
        Newline::CrLf => memchr::memmem::find(window, b"\r\n").map_or(len, |i| i + 2),
        Newline::Untranslated => match memchr::memchr2(b'\n', b'\r', window) {
            Some(i) if window[i] == b'\r' && window.get(i + 1) == Some(&b'\n') => i + 2,
            Some(i) => i + 1,
            None => len,
        },
    }
}

/// Byte and codepoint length of the line at the start of `rest`, cut to at
/// most `limit` codepoints. Equals CPython's search of the `limit`-codepoint
/// window (`_stringio_readline`), but only scans up to the first terminator,
/// so it costs O(line) rather than O(limit) or O(rest).
fn line_extent(rest: &str, ascii: bool, limit: Option<usize>, mode: Newline) -> (usize, usize) {
    let bytes = rest.as_bytes();
    match limit {
        None => {
            let end = line_end(bytes, mode);
            let chars = if ascii {
                end
            } else {
                str_codepoint_count(&rest[..end])
            };
            (end, chars)
        }
        Some(limit) if ascii => {
            let end = line_end(&bytes[..limit.min(bytes.len())], mode);
            (end, end)
        }
        Some(limit) => {
            // The first `limit` codepoints fit in `4 * limit` bytes, so a
            // terminator found in this prefix is the one CPython's window
            // search would find if it lies within the window, and a cut
            // through `\r\n` at `cap` lies past the window.
            let cap = limit.saturating_mul(4).min(bytes.len());
            let end = line_end(&bytes[..cap], mode);
            if end < cap || cap == bytes.len() {
                let chars = str_codepoint_count(&rest[..end]);
                if chars <= limit {
                    return (end, chars);
                }
            }
            // The line runs past the window: `rest` holds at least `limit`
            // codepoints and the result is exactly the window.
            (str_codepoint_offset(rest, limit), limit)
        }
    }
}

pub(super) fn read(
    inst: &Rc<RefCell<PyInstance>>,
    size: Option<usize>,
    _fn_name: &str,
) -> Result<Value> {
    with_state(inst, |state| {
        if state.closed {
            return Err(closed_error());
        }
        let position = state.pos;
        let total = state.char_len;
        let (start_byte, end_byte, end) = state.read_span(clamp_start(position, total), size);
        let result = Value::string(&state.buf[start_byte..end_byte]);
        if position <= total as i64 {
            state.pos = end as i64;
        }
        Ok(result)
    })?
}

pub(super) fn read_line(
    inst: &Rc<RefCell<PyInstance>>,
    size_limit: Option<usize>,
    _fn_name: &str,
) -> Result<Value> {
    with_state(inst, |state| {
        if state.closed {
            return Err(closed_error());
        }
        let position = state.pos;
        let total = state.char_len;
        let (start_byte, end_byte, end) = state.line_span(clamp_start(position, total), size_limit);
        let line = Value::string(&state.buf[start_byte..end_byte]);
        if position <= total as i64 {
            state.pos = end as i64;
        }
        Ok(line)
    })?
}

/// `readlines(hint)`: whole lines until their accumulated length would exceed
/// `hint` (`IOBase.readlines`: the line that crosses the bound is kept).
/// `hint <= 0` reads every remaining line.
pub(super) fn read_lines(
    inst: &Rc<RefCell<PyInstance>>,
    hint: i64,
    _fn_name: &str,
) -> Result<Vec<Value>> {
    with_state(inst, |state| {
        if state.closed {
            return Err(closed_error_dot());
        }
        let position = state.pos;
        let total = state.char_len;
        let start = clamp_start(position, total);
        let mut offset = state.byte_offset(start);
        let buf_len = state.buf.len();
        if offset >= buf_len {
            state.remember(start, offset);
            if position <= total as i64 {
                state.pos = start as i64;
            }
            return Ok(Vec::new());
        }
        // Fast path (#4159): `Lf` / `Universal` (already translated to `\n` on
        // write) with `hint <= 0` reads every remaining line to EOF. `b'\n'` is
        // never a UTF-8 or CESU-8 continuation byte, so `memchr_iter` splits
        // cleanly for both ASCII and non-ASCII/surrogate buffers without
        // per-line mode branching or `Vec` reallocations.
        if hint <= 0 && matches!(state.newline, Newline::Lf | Newline::Universal) {
            let remaining = &state.buf[offset..];
            let bytes = remaining.as_bytes();
            let cap = if bytes.len() >= 64 {
                memchr::memchr_iter(b'\n', bytes).count()
                    + usize::from(bytes.last() != Some(&b'\n'))
            } else {
                4
            };
            let mut lines = Vec::with_capacity(cap);
            let mut line_start = 0usize;
            for nl in memchr::memchr_iter(b'\n', bytes) {
                let line_end = nl + 1;
                lines.push(Value::string(&remaining[line_start..line_end]));
                line_start = line_end;
            }
            if line_start < bytes.len() {
                lines.push(Value::string(&remaining[line_start..]));
            }
            state.remember(total, buf_len);
            if position <= total as i64 {
                state.pos = total as i64;
            }
            return Ok(lines);
        }
        let mut end = start;
        let mut lines = Vec::new();
        let mut length = 0i64;
        while offset < state.buf.len() {
            let rest = &state.buf[offset..];
            let (bytes, chars) = line_extent(rest, state.ascii, None, state.newline);
            lines.push(Value::string(&rest[..bytes]));
            offset += bytes;
            end += chars;
            if hint > 0 {
                let chars = i64::try_from(chars).unwrap_or(i64::MAX);
                if chars > hint - length {
                    break;
                }
                length += chars;
            }
        }
        state.remember(end, offset);
        if position <= total as i64 {
            state.pos = end as i64;
        }
        Ok(lines)
    })?
}

/// `StringIO.write`: translate per the `newline` mode, record the line endings
/// seen, splice the result at the cursor, and return the length of the
/// *input* text (not of what was stored).
pub(super) fn write(inst: &Rc<RefCell<PyInstance>>, text: &str) -> Result<usize> {
    with_state(inst, |state| -> Result<usize> {
        if state.closed {
            return Err(closed_error());
        }
        state.write_text(text)
    })?
}

/// Single-borrow open-state fast path for `io.StringIO.tell()`.
/// Returns `None` for uninitialized or closed streams so the slow path runs.
#[inline]
pub(super) fn tell_open_fast(inst: &Rc<RefCell<PyInstance>>) -> Option<i64> {
    let inst_borrow = inst.try_borrow().ok()?;
    let state = inst_borrow.attrs.native_state_inline_ops()?;
    if !is_ops(state.ops) {
        return None;
    }
    // SAFETY: `is_ops(state.ops)` verifies private `STRINGIO_STATE_OPS`,
    // which is only ever constructed with `StringIoState`.
    let st = unsafe { state.cell_unchecked::<StringIoState>() }
        .try_borrow()
        .ok()?;
    if st.closed {
        return None;
    }
    Some(st.pos)
}

/// Single-borrow open-state fast path for `io.StringIO.seek(offset)` (`SEEK_SET`).
/// Caller guarantees `offset >= 0`.
#[inline]
pub(super) fn seek_set_open_fast(inst: &Rc<RefCell<PyInstance>>, offset: i64) -> Option<i64> {
    debug_assert!(offset >= 0);
    let inst_borrow = inst.try_borrow().ok()?;
    let state = inst_borrow.attrs.native_state_inline_ops()?;
    if !is_ops(state.ops) {
        return None;
    }
    // SAFETY: `is_ops(state.ops)` verifies private `STRINGIO_STATE_OPS`,
    // which is only ever constructed with `StringIoState`.
    let mut st = unsafe { state.cell_unchecked::<StringIoState>() }
        .try_borrow_mut()
        .ok()?;
    if st.closed {
        return None;
    }
    st.pos = offset;
    Some(offset)
}

/// Single-borrow open-state fast path for `io.StringIO.seek(offset, whence)`.
/// Returns `None` for uninitialized, closed, negative `SEEK_SET`, nonzero
/// `SEEK_CUR`/`SEEK_END` (`OSError`), invalid `whence`, or overflow so the
/// slow path raises exact CPython 3.12.3 errors.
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
            if offset != 0 {
                return None;
            }
            let inst_borrow = inst.try_borrow().ok()?;
            let state = inst_borrow.attrs.native_state_inline_ops()?;
            if !is_ops(state.ops) {
                return None;
            }
            // SAFETY: `is_ops(state.ops)` verifies private `STRINGIO_STATE_OPS`,
            // which is only ever constructed with `StringIoState`.
            let mut st = unsafe { state.cell_unchecked::<StringIoState>() }
                .try_borrow_mut()
                .ok()?;
            if st.closed {
                return None;
            }
            let new_pos = if whence == 1 {
                st.pos
            } else {
                i64::try_from(st.char_len).ok()?
            };
            st.pos = new_pos;
            Some(new_pos)
        }
        _ => None,
    }
}

/// `StringIO.seek`, with `_io_StringIO_seek_impl`'s check order and wording
/// (CPython reports a nonzero `whence=2` offset as "cur-relative" too).
pub(super) fn seek(
    inst: &Rc<RefCell<PyInstance>>,
    offset: i64,
    whence: i64,
    _fn_name: &str,
) -> Result<i64> {
    with_state(inst, |state| {
        if state.closed {
            return Err(closed_error());
        }
        let char_len = i64::try_from(state.char_len).map_err(|_| position_too_large())?;
        if !(0..=2).contains(&whence) {
            return Err(PyError::named(
                "ValueError",
                format!("Invalid whence ({whence}, should be 0, 1 or 2)"),
            ));
        }
        if whence == 0 && offset < 0 {
            return Err(PyError::named(
                "ValueError",
                format!("Negative seek position {offset}"),
            ));
        }
        if whence != 0 && offset != 0 {
            return Err(PyError::named(
                "OSError",
                "Can't do nonzero cur-relative seeks".to_string(),
            ));
        }
        let new_pos = match whence {
            0 => offset,
            1 => state.pos,
            _ => char_len,
        };
        state.pos = new_pos;
        Ok(new_pos)
    })?
}

pub(super) fn truncate(inst: &Rc<RefCell<PyInstance>>, size: i64, _fn_name: &str) -> Result<i64> {
    with_state(inst, |state| {
        if state.closed {
            return Err(closed_error());
        }
        if size < state.char_len as i64 {
            let new_len =
                usize::try_from(size).expect("truncate size is validated as non-negative");
            state.truncate(new_len);
        }
        Ok(size)
    })?
}

pub(super) fn next_line(inst: &Rc<RefCell<PyInstance>>, _fn_name: &str) -> Result<Option<Value>> {
    with_state(inst, |state| {
        if state.closed {
            return Err(closed_error());
        }
        let start = clamp_start(state.pos, state.char_len);
        if start >= state.char_len {
            return Ok(None);
        }
        let (start_byte, end_byte, end) = state.line_span(start, None);
        let line = Value::string(&state.buf[start_byte..end_byte]);
        state.pos = end as i64;
        Ok(Some(line))
    })?
}

#[cfg(test)]
mod tests {
    //! `StringIoState` against a codepoint-array model of CPython's
    //! `stringio.c` (UCS4 buffer, `_PyIO_find_line_ending` on the
    //! `limit`-codepoint window). The Python-level glue is covered by the
    //! `test_stringio_linear_cursor_4009.py` parity fixture.

    use super::*;

    const MODES: [Newline; 5] = [
        Newline::Universal,
        Newline::Untranslated,
        Newline::Lf,
        Newline::Cr,
        Newline::CrLf,
    ];

    /// ASCII, `\r` / `\n`, NUL, 2/3/4-byte UTF-8, and lone surrogates.
    const ALPHABET: [u32; 12] = [
        'a' as u32,
        'b' as u32,
        '\n' as u32,
        '\r' as u32,
        '\r' as u32,
        0,
        0xE9,
        0x20AC,
        0x1F600,
        0xD800,
        0xDC00,
        'z' as u32,
    ];

    fn encode(cps: &[u32]) -> String {
        let mut out = String::new();
        for &cp in cps {
            pyrust_core::push_codepoint(&mut out, cp);
        }
        out
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// CPython's line search over a window of codepoints.
    fn model_line_len(window: &[u32], mode: Newline) -> usize {
        let find = |needle: u32| {
            window
                .iter()
                .position(|&c| c == needle)
                .map_or(window.len(), |i| i + 1)
        };
        match mode {
            Newline::Universal | Newline::Lf => find('\n' as u32),
            Newline::Cr => find('\r' as u32),
            Newline::CrLf => window
                .windows(2)
                .position(|pair| pair == ['\r' as u32, '\n' as u32])
                .map_or(window.len(), |i| i + 2),
            Newline::Untranslated => {
                for (i, &c) in window.iter().enumerate() {
                    if c == '\n' as u32 {
                        return i + 1;
                    }
                    if c == '\r' as u32 {
                        return if window.get(i + 1) == Some(&('\n' as u32)) {
                            i + 2
                        } else {
                            i + 1
                        };
                    }
                }
                window.len()
            }
        }
    }

    fn model_translate(mode: Newline, text: &[u32]) -> Vec<u32> {
        let (cr, lf) = ('\r' as u32, '\n' as u32);
        let mut out = Vec::new();
        let mut i = 0;
        while i < text.len() {
            let c = text[i];
            match mode {
                Newline::Universal if c == cr => {
                    out.push(lf);
                    if text.get(i + 1) == Some(&lf) {
                        i += 1;
                    }
                }
                Newline::Cr if c == lf => out.push(cr),
                Newline::CrLf if c == lf => out.extend([cr, lf]),
                _ => out.push(c),
            }
            i += 1;
        }
        out
    }

    /// The state plus the `_pos` glue of the module-level functions.
    struct Real {
        state: StringIoState,
        pos: i64,
    }

    impl Real {
        fn write(&mut self, text: &str) -> usize {
            if text.is_empty() {
                return 0;
            }
            let (stored, seen) = translate_for_write(self.state.newline, text);
            let written = str_codepoint_count(&stored);
            let pos = usize::try_from(self.pos).unwrap();
            self.state
                .splice(pos, pos + written, &stored, text.is_ascii())
                .unwrap();
            self.state.seen |= seen;
            self.pos += written as i64;
            str_codepoint_count(text)
        }

        fn finish(&mut self, end: usize, total: usize) {
            if self.pos <= total as i64 {
                self.pos = end as i64;
            }
        }

        fn read(&mut self, size: Option<usize>) -> String {
            let total = self.state.char_len;
            let (a, b, end) = self.state.read_span(clamp_start(self.pos, total), size);
            let out = self.state.buf[a..b].to_string();
            self.finish(end, total);
            out
        }

        fn readline(&mut self, limit: Option<usize>) -> String {
            let total = self.state.char_len;
            let (a, b, end) = self.state.line_span(clamp_start(self.pos, total), limit);
            let out = self.state.buf[a..b].to_string();
            self.finish(end, total);
            out
        }
    }

    struct Model {
        cps: Vec<u32>,
        pos: usize,
        mode: Newline,
    }

    impl Model {
        fn write(&mut self, text: &[u32]) {
            if text.is_empty() {
                return;
            }
            let stored = model_translate(self.mode, text);
            if self.pos > self.cps.len() {
                self.cps.resize(self.pos, 0);
            }
            let end = (self.pos + stored.len()).min(self.cps.len());
            self.cps.splice(self.pos..end, stored.iter().copied());
            self.pos += stored.len();
        }

        fn read(&mut self, size: Option<usize>) -> Vec<u32> {
            if self.pos >= self.cps.len() {
                return Vec::new();
            }
            let avail = self.cps.len() - self.pos;
            let n = size.map_or(avail, |s| s.min(avail));
            let out = self.cps[self.pos..self.pos + n].to_vec();
            self.pos += n;
            out
        }

        fn readline(&mut self, limit: Option<usize>) -> Vec<u32> {
            if self.pos >= self.cps.len() {
                return Vec::new();
            }
            let avail = self.cps.len() - self.pos;
            let window = &self.cps[self.pos..self.pos + limit.map_or(avail, |l| l.min(avail))];
            let n = model_line_len(window, self.mode);
            let out = window[..n].to_vec();
            self.pos += n;
            out
        }
    }

    fn random_text(rng: &mut Rng) -> Vec<u32> {
        let len = rng.below(9);
        (0..len)
            .map(|_| ALPHABET[rng.below(ALPHABET.len())])
            .collect()
    }

    fn check(real: &Real, model: &Model, context: &str) {
        assert_eq!(real.state.buf, encode(&model.cps), "{context}: buffer");
        assert_eq!(real.state.char_len, model.cps.len(), "{context}: char_len");
        assert_eq!(real.pos, model.pos as i64, "{context}: pos");
        assert!(
            real.state.memo_char <= real.state.char_len,
            "{context}: memo"
        );
        assert_eq!(
            real.state.memo_byte,
            str_codepoint_offset(&real.state.buf, real.state.memo_char),
            "{context}: memo pair"
        );
        if real.state.ascii {
            assert!(real.state.buf.is_ascii(), "{context}: ascii flag");
        }
    }

    #[test]
    fn state_matches_codepoint_model_under_random_ops() {
        for (seed, &mode) in MODES.iter().enumerate() {
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (seed as u64 + 1));
            let mut real = Real {
                state: StringIoState::new(mode),
                pos: 0,
            };
            let mut model = Model {
                cps: Vec::new(),
                pos: 0,
                mode,
            };
            for step in 0..4000 {
                let context = format!("mode {mode:?} step {step}");
                match rng.below(8) {
                    0 | 1 => {
                        let text = random_text(&mut rng);
                        real.write(&encode(&text));
                        model.write(&text);
                    }
                    2 => {
                        let len = model.cps.len();
                        let target = rng.below(len + 4);
                        real.pos = target as i64;
                        model.pos = target;
                    }
                    3 => {
                        let size = match rng.below(3) {
                            0 => None,
                            _ => Some(rng.below(7)),
                        };
                        let got = real.read(size);
                        let want = model.read(size);
                        assert_eq!(got, encode(&want), "{context}: read({size:?})");
                    }
                    4 | 5 => {
                        let limit = match rng.below(3) {
                            0 => None,
                            1 => Some(rng.below(4)),
                            _ => Some(rng.below(40)),
                        };
                        let got = real.readline(limit);
                        let want = model.readline(limit);
                        assert_eq!(got, encode(&want), "{context}: readline({limit:?})");
                    }
                    6 => {
                        let size = rng.below(model.cps.len() + 3);
                        if size < real.state.char_len {
                            real.state.truncate(size);
                        }
                        model.cps.truncate(size);
                    }
                    _ => {
                        // Back to the start now and then so the buffer stays
                        // small and lines get re-read from cold memos.
                        if rng.below(4) == 0 {
                            real.pos = 0;
                            model.pos = 0;
                        }
                    }
                }
                check(&real, &model, &context);
            }
        }
    }

    #[test]
    fn line_extent_limit_never_scans_past_the_first_terminator() {
        // A short first line in a huge rest with a huge limit stays O(line).
        let mut text = String::from("\u{e9}\u{1F600}x\n");
        text.push_str(&"\u{20AC}".repeat(1 << 16));
        assert_eq!(
            line_extent(&text, false, Some(usize::MAX), Newline::Lf),
            (2 + 4 + 1 + 1, 4)
        );
        // A `\r\n` straddling the 4-byte-per-codepoint cap: CPython's window
        // holds `limit` codepoints, so only `\r` belongs to the line.
        assert_eq!(
            line_extent("ab\r\ncd", false, Some(3), Newline::Untranslated),
            (3, 3)
        );
        assert_eq!(
            line_extent("ab\r\ncd", false, Some(3), Newline::CrLf),
            (3, 3)
        );
        assert_eq!(
            line_extent("\u{e9}\r\n", false, Some(2), Newline::CrLf),
            (3, 2)
        );
        assert_eq!(
            line_extent("\u{e9}\r\n", false, Some(0), Newline::Lf),
            (0, 0)
        );
    }

    #[test]
    fn cursor_resolution_counts_lone_surrogates_as_one_codepoint() {
        let cps = [0xD800, 'a' as u32, 0x1F600, 0xDC00, '\n' as u32, 0xE9];
        let text = encode(&cps);
        let mut state = StringIoState::new(Newline::Lf);
        state.replace_buffer(&text);
        assert!(!state.ascii);
        assert_eq!(state.char_len, cps.len());
        // Forward from the memo, backward from the memo, backward from the end.
        for &index in &[3, 1, 5, 2, 6, 0, 4] {
            assert_eq!(
                state.byte_offset(index),
                str_codepoint_offset(&text, index),
                "index {index}"
            );
        }
        assert_eq!(
            codepoint_offset_back(text.as_bytes(), text.len(), 2),
            3 + 1 + 4 + 3
        );
    }

    #[test]
    fn ascii_flag_only_clears_on_write_and_recomputes_on_truncate() {
        let mut state = StringIoState::new(Newline::Lf);
        state.splice(0, 3, "abc", true).unwrap();
        assert!(state.ascii);
        state.splice(3, 4, "\u{e9}", false).unwrap();
        assert!(!state.ascii);
        // Overwriting the only non-ASCII character keeps the flag clear.
        state.splice(3, 4, "d", true).unwrap();
        assert!(!state.ascii);
        state.truncate(3);
        assert!(state.ascii);
        assert_eq!(state.buf, "abc");
    }

    #[test]
    fn overseek_write_pads_with_nul_and_append_is_amortised() {
        let mut state = StringIoState::new(Newline::Lf);
        state.splice(0, 2, "ab", true).unwrap();
        state.splice(5, 6, "\u{1F600}", false).unwrap();
        assert_eq!(state.buf, "ab\0\0\0\u{1F600}");
        assert_eq!(state.char_len, 6);
        assert_eq!((state.memo_char, state.memo_byte), (6, state.buf.len()));

        let mut state = StringIoState::new(Newline::Lf);
        let mut reallocations = 0;
        let mut capacity = state.buf.capacity();
        for i in 0..100_000 {
            state.splice(i, i + 1, "x", true).unwrap();
            if state.buf.capacity() != capacity {
                reallocations += 1;
                capacity = state.buf.capacity();
            }
        }
        assert_eq!(state.char_len, 100_000);
        assert!(reallocations < 40, "{reallocations} reallocations");
    }

    #[test]
    fn oversized_buffers_raise_overflow_without_mutating() {
        let mut state = StringIoState::new(Newline::Lf);
        state.splice(0, 2, "ab", true).unwrap();
        let pos = u32::MAX as usize;
        let err = state.splice(pos, pos + 1, "x", true).unwrap_err();
        assert!(
            err.to_string().contains("new buffer size too large"),
            "{err}"
        );
        assert_eq!(state.buf, "ab");
        assert_eq!(state.char_len, 2);
    }

    #[test]
    fn loop_step_names_the_wired_stringio_next() {
        use crate::value::ValueKind;
        let mut interp = crate::interpreter::Interpreter::default();
        let io_mod = interp.load_module("io").expect("io module");
        let cls_val = interp
            .get_attr(&io_mod, "StringIO")
            .expect("StringIO class");
        let ValueKind::PyClass(class) = cls_val.kind() else {
            panic!("io.StringIO must be a class");
        };
        let next =
            crate::interpreter::lookup_class_attr(class, "__next__").expect("StringIO.__next__");
        let ValueKind::BuiltinFunction(name) = next.kind() else {
            panic!("StringIO.__next__ must be a native method");
        };
        assert_eq!(Some(name), STRINGIO_STATE_OPS.loop_step_next_name);
        assert!(STRINGIO_STATE_OPS.loop_step.is_some());
        let admits = STRINGIO_STATE_OPS
            .loop_step_admits_class
            .expect("StringIO loop_step must guard against subclasses");
        assert!(admits(&class.borrow()));
        let sub = PyClass::new(
            "SubStringIO",
            "SubStringIO",
            Some(Rc::clone(class)),
            indexmap::IndexMap::new(),
        );
        assert!(!admits(&sub));
    }

    #[test]
    fn stringio_seek_and_tell_open_fast_semantics() {
        let cls = Rc::new(RefCell::new(PyClass::new(
            "StringIO",
            "StringIO",
            None,
            indexmap::IndexMap::new(),
        )));

        // Uninitialized instance bails out cleanly.
        let (uninit, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
        let uninit_rc = uninit.as_py_instance_rc().unwrap();
        assert_eq!(tell_open_fast(uninit_rc), None);
        assert_eq!(seek_set_open_fast(uninit_rc, 0), None);
        assert_eq!(seek_open_fast(uninit_rc, 0, 1), None);

        // Unicode buffer: char_len counts codepoints, not UTF-8 bytes.
        let (sio, _) = Value::py_instance_aux_tracked(Rc::clone(&cls));
        let rc = sio.as_py_instance_rc().unwrap();
        initialize(rc, "a\u{e9}\u{1F600}z", Newline::Lf).unwrap();

        assert_eq!(tell_open_fast(rc), Some(0));
        assert_eq!(seek_set_open_fast(rc, 2), Some(2));
        assert_eq!(tell_open_fast(rc), Some(2));
        assert_eq!(seek_open_fast(rc, 0, 1), Some(2));
        assert_eq!(seek_open_fast(rc, 0, 2), Some(4));
        assert_eq!(tell_open_fast(rc), Some(4));
        assert_eq!(seek_set_open_fast(rc, 100), Some(100));
        assert_eq!(tell_open_fast(rc), Some(100));

        // Nonzero cur/end, negative SEEK_SET, and invalid whence bail out.
        assert_eq!(seek_open_fast(rc, -1, 0), None);
        assert_eq!(seek_open_fast(rc, 1, 1), None);
        assert_eq!(seek_open_fast(rc, -1, 1), None);
        assert_eq!(seek_open_fast(rc, 1, 2), None);
        assert_eq!(seek_open_fast(rc, -1, 2), None);
        assert_eq!(seek_open_fast(rc, 0, 3), None);
        assert_eq!(seek_open_fast(rc, 0, -1), None);
        assert_eq!(tell_open_fast(rc), Some(100));

        // Closed stream bails out cleanly.
        close(rc);
        assert_eq!(tell_open_fast(rc), None);
        assert_eq!(seek_set_open_fast(rc, 0), None);
        assert_eq!(seek_open_fast(rc, 0, 1), None);
    }
}
