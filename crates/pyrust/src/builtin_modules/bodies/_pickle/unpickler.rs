//! The unpickler: `UnpicklerObject` and `load()` of CPython 3.12's
//! `Modules/_pickle.c`.
//!
//! The stack keeps C's "fence" (the position of the innermost `MARK`), so
//! underflows report `unpickling stack underflow` / `unexpected MARK found`
//! exactly where CPython does.  Input comes from memory (`loads`) or from a
//! file's `read` / `readline`, read the way `_Unpickler_Read` /
//! `_Unpickler_Readline` do: a whole `FRAME` is read at once and served
//! from the buffer, and nothing past `STOP` is consumed.  Lengths taken
//! from the stream are checked against the available data before anything
//! is allocated.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::buffer::{buffer_parts, memoryview};
use super::opcodes::*;
use super::support::{
    call, call_method, dict_get, int_from_bigint, is_dict_like, is_type, lookup_attr, module_attr,
    next_item, repr, set_item, str_text, tp_name, truncated, tuple_items, type_error,
    unpickling_error, value_error,
};

/// The unpickler memo (`self->memo`, an array indexed by memo id).
#[derive(Default, Clone)]
pub(crate) struct UnpicklerMemo {
    dense: Vec<Option<Value>>,
    sparse: BTreeMap<usize, Value>,
    len: usize,
}

/// Indices past the dense array by more than this go to the sparse map, so
/// a hostile `LONG_BINPUT` cannot make the memo allocate gigabytes.
const DENSE_SLACK: usize = 1 << 16;

impl UnpicklerMemo {
    /// `_Unpickler_MemoGet`.
    pub(crate) fn get(&self, idx: usize) -> Option<Value> {
        match self.dense.get(idx) {
            Some(slot) => slot.clone(),
            None => self.sparse.get(&idx).cloned(),
        }
    }

    /// `_Unpickler_MemoPut`.
    pub(crate) fn put(&mut self, idx: usize, value: Value) {
        if idx < self.dense.len() {
            if self.dense[idx].replace(value).is_none() {
                self.len += 1;
            }
            return;
        }
        if idx < self.dense.len() + DENSE_SLACK {
            self.dense.resize(idx + 1, None);
            self.dense[idx] = Some(value);
            self.len += 1;
            return;
        }
        if self.sparse.insert(idx, value).is_none() {
            self.len += 1;
        }
    }

    /// `memo_len`: the number of stored entries.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// `_Unpickler_MemoCleanup`.
    pub(crate) fn clear(&mut self) {
        *self = UnpicklerMemo::default();
    }

    /// The entries of `self` with `memo_len` set to `len`: assigning
    /// `Unpickler.memo` replaces the array but keeps the old `memo_len`.
    pub(crate) fn with_len(mut self, len: usize) -> Self {
        self.len = len;
        self
    }

    /// The entries as `(index, obj)`, by index.
    pub(crate) fn entries(&self) -> Vec<(usize, Value)> {
        let mut out: Vec<(usize, Value)> = self
            .dense
            .iter()
            .enumerate()
            .filter_map(|(i, v)| v.clone().map(|v| (i, v)))
            .collect();
        out.extend(self.sparse.iter().map(|(i, v)| (*i, v.clone())));
        out
    }
}

/// The state of one `_pickle.Unpickler` object.
#[derive(Default)]
pub(crate) struct UnpicklerState {
    /// The input file's `read` / `readline` / `readinto`; `read` is `None`
    /// until `__init__` ran.
    pub(crate) read: Option<Value>,
    pub(crate) readline: Option<Value>,
    pub(crate) encoding: String,
    pub(crate) errors: String,
    /// The iterator over the `buffers` argument.
    pub(crate) buffers: Option<Value>,
    pub(crate) fix_imports: bool,
    /// A `persistent_load` assigned through the attribute setter.
    pub(crate) pers_func: Option<Value>,
    pub(crate) memo: UnpicklerMemo,
    /// The protocol of the pickle being loaded (`find_class` reads it).
    pub(crate) proto: i64,
    /// Input read from the file but not consumed yet (kept across loads,
    /// like `self->input_buffer`).
    pub(crate) input_buf: Vec<u8>,
    pub(crate) input_pos: usize,
}

/// The native slot of an `Unpickler` instance.
pub(crate) struct UnpicklerHandle(pub(crate) Rc<RefCell<UnpicklerState>>);

/// Where the pickle bytes come from.
pub(crate) enum Input {
    /// `loads(data)`.
    Memory { data: Rc<Vec<u8>>, pos: usize },
    /// `Unpickler(file)` / `load(file)`.
    File {
        read: Value,
        readline: Value,
        buf: Vec<u8>,
        pos: usize,
    },
}

/// The bytes of a `read()` / `readline()` result (`_Unpickler_SetStringInput`).
fn input_bytes(interp: &mut Interpreter, data: &Value) -> Result<Vec<u8>> {
    if let ValueKind::Bytes(bytes) = data.kind() {
        return Ok(bytes.as_ref().clone());
    }
    if let Some(bytes) = pyrust_builtins::bytearray::as_bytearray_snapshot(data) {
        return Ok(bytes);
    }
    match crate::builtin_modules::bz2::support::try_except(interp, "TypeError", |i| {
        memoryview(i, data)
    })? {
        Ok(view) => {
            let bytes = call_method(interp, &view, "tobytes", &[])?;
            match bytes.kind() {
                ValueKind::Bytes(bytes) => Ok(bytes.as_ref().clone()),
                _ => Err(type_error("memoryview.tobytes() did not return bytes")),
            }
        }
        Err(_) => Err(type_error(format!(
            "a bytes-like object is required, not '{}'",
            crate::interpreter::value_type_name_str(data)
        ))),
    }
}

impl Input {
    /// `_Unpickler_Read(n)`: `None` when the input is truncated.
    fn read(&mut self, interp: &mut Interpreter, n: usize) -> Result<Option<Vec<u8>>> {
        match self {
            Input::Memory { data, pos } => {
                if data.len() - *pos < n {
                    return Ok(None);
                }
                let out = data[*pos..*pos + n].to_vec();
                *pos += n;
                Ok(Some(out))
            }
            Input::File { read, buf, pos, .. } => {
                if buf.len() - *pos >= n {
                    let out = buf[*pos..*pos + n].to_vec();
                    *pos += n;
                    return Ok(Some(out));
                }
                let read = read.clone();
                let data = call(interp, &read, &[Value::int(n as i64)])?;
                let data = input_bytes(interp, &data)?;
                if data.len() < n {
                    *buf = data;
                    *pos = buf.len();
                    return Ok(None);
                }
                *buf = data;
                *pos = n;
                Ok(Some(buf[..n].to_vec()))
            }
        }
    }

    /// `_Unpickler_Read(1)`.
    fn read_byte(&mut self, interp: &mut Interpreter) -> Result<Option<u8>> {
        match self {
            Input::Memory { data, pos } => {
                let byte = data.get(*pos).copied();
                if byte.is_some() {
                    *pos += 1;
                }
                Ok(byte)
            }
            Input::File { buf, pos, .. } if *pos < buf.len() => {
                let byte = buf[*pos];
                *pos += 1;
                Ok(Some(byte))
            }
            Input::File { .. } => Ok(self.read(interp, 1)?.map(|b| b[0])),
        }
    }

    /// `_Unpickler_ReadInto(n)`: a large payload, served from the buffer
    /// first and then by one `read()` of the rest.
    fn read_into(&mut self, interp: &mut Interpreter, n: usize) -> Result<Option<Vec<u8>>> {
        match self {
            Input::Memory { .. } => self.read(interp, n),
            Input::File { read, buf, pos, .. } => {
                let available = buf.len() - *pos;
                if available >= n {
                    let out = buf[*pos..*pos + n].to_vec();
                    *pos += n;
                    return Ok(Some(out));
                }
                let mut out = buf[*pos..].to_vec();
                *pos = buf.len();
                let rest = n - out.len();
                let read = read.clone();
                let data = call(interp, &read, &[Value::int(rest as i64)])?;
                if !matches!(data.kind(), ValueKind::Bytes(_)) {
                    let shown = repr(interp, &crate::interpreter::value_class(&data))?;
                    return Err(value_error(format!(
                        "read() returned non-bytes object ({shown})"
                    )));
                }
                let data = input_bytes(interp, &data)?;
                if data.len() < rest {
                    return Ok(None);
                }
                out.extend_from_slice(&data[..rest]);
                Ok(Some(out))
            }
        }
    }

    /// `_Unpickler_Readline`: a line including its `\n`, `None` when the
    /// input is truncated.
    fn readline(&mut self, interp: &mut Interpreter) -> Result<Option<Vec<u8>>> {
        match self {
            Input::Memory { data, pos } => {
                let rest = &data[*pos..];
                let Some(nl) = rest.iter().position(|&b| b == b'\n') else {
                    return Ok(None);
                };
                let out = rest[..=nl].to_vec();
                *pos += nl + 1;
                Ok(Some(out))
            }
            Input::File {
                readline, buf, pos, ..
            } => {
                if let Some(nl) = buf[*pos..].iter().position(|&b| b == b'\n') {
                    let out = buf[*pos..*pos + nl + 1].to_vec();
                    *pos += nl + 1;
                    return Ok(Some(out));
                }
                let readline = readline.clone();
                let data = call(interp, &readline, &[])?;
                let data = input_bytes(interp, &data)?;
                *buf = data;
                *pos = buf.len();
                if buf.last() != Some(&b'\n') {
                    return Ok(None);
                }
                Ok(Some(buf.clone()))
            }
        }
    }

    /// The bytes available without reading from a file.
    fn buffered(&self) -> usize {
        match self {
            Input::Memory { data, pos } => data.len() - *pos,
            Input::File { buf, pos, .. } => buf.len() - *pos,
        }
    }

    /// The read position in the current buffer (`next_read_idx`).
    fn position(&self) -> usize {
        match self {
            Input::Memory { pos, .. } | Input::File { pos, .. } => *pos,
        }
    }

    /// The bytes still unread in memory (`loads`) or `None` for a file.
    fn remaining_in_memory(&self) -> Option<usize> {
        match self {
            Input::Memory { data, pos } => Some(data.len() - *pos),
            Input::File { .. } => None,
        }
    }
}

/// Values a load looks up at most once.
#[derive(Default)]
struct Cache {
    newobj: Option<Value>,
    newobj_ex: Option<Value>,
}

/// The configuration of one `load()`.
pub(crate) struct LoadConfig {
    pub(crate) state: Rc<RefCell<UnpicklerState>>,
    /// The `find_class` to call; `None` for the native one.
    pub(crate) find_class: Option<Value>,
    /// The persistent load hook, if any.
    pub(crate) pers_func: Option<Value>,
}

/// One running `load()`.
pub(crate) struct Loader {
    cfg: LoadConfig,
    input: Input,
    stack: Vec<Value>,
    marks: Vec<usize>,
    fence: usize,
    encoding: String,
    errors: String,
    cache: Cache,
}

fn read_or_truncated<T>(value: Option<T>) -> Result<T> {
    value.ok_or_else(truncated)
}

/// Payload sizes from 2**48 bytes on exceed every real address space, so
/// CPython's up-front allocation of the object fails with `MemoryError`.
const UNALLOCATABLE: u64 = 1 << 48;

/// `calc_binsize`: an unsigned little-endian size.
fn binsize(bytes: &[u8]) -> u64 {
    let mut out = [0u8; 8];
    out[..bytes.len()].copy_from_slice(bytes);
    u64::from_le_bytes(out)
}

impl Loader {
    pub(crate) fn new(cfg: LoadConfig, input: Input) -> Self {
        let (encoding, errors) = {
            let state = cfg.state.borrow();
            (state.encoding.clone(), state.errors.clone())
        };
        Loader {
            cfg,
            input,
            stack: Vec::new(),
            marks: Vec::new(),
            fence: 0,
            encoding,
            errors,
            cache: Cache::default(),
        }
    }

    /// The input, once the load is over (a `loads` buffer or a file).
    pub(crate) fn into_input(self) -> Input {
        self.input
    }

    // ── Stack ───────────────────────────────────────────────────────────────

    /// `Pdata_stack_underflow`.
    fn underflow(&self) -> PyError {
        unpickling_error(if self.marks.is_empty() {
            "unpickling stack underflow"
        } else {
            "unexpected MARK found"
        })
    }

    /// `Pdata_pop`.
    fn pop(&mut self) -> Result<Value> {
        if self.stack.len() <= self.fence {
            return Err(self.underflow());
        }
        Ok(self.stack.pop().unwrap_or_else(Value::none))
    }

    /// The top of the stack (above the fence).
    fn top(&self) -> Result<Value> {
        if self.stack.len() <= self.fence {
            return Err(self.underflow());
        }
        Ok(self.stack[self.stack.len() - 1].clone())
    }

    fn push(&mut self, value: Value) {
        self.stack.push(value);
    }

    /// `marker`: pop the innermost mark.
    fn marker(&mut self) -> Result<usize> {
        let Some(mark) = self.marks.pop() else {
            return Err(unpickling_error("could not find MARK"));
        };
        self.fence = self.marks.last().copied().unwrap_or(0);
        Ok(mark)
    }

    /// `Pdata_poptuple`.
    fn pop_from(&mut self, start: usize) -> Result<Vec<Value>> {
        if start < self.fence {
            return Err(self.underflow());
        }
        Ok(self.stack.split_off(start.min(self.stack.len())))
    }

    // ── Reading ─────────────────────────────────────────────────────────────

    fn read(&mut self, interp: &mut Interpreter, n: usize) -> Result<Vec<u8>> {
        read_or_truncated(self.input.read(interp, n)?)
    }

    fn read_u8(&mut self, interp: &mut Interpreter) -> Result<u8> {
        read_or_truncated(self.input.read_byte(interp)?)
    }

    fn readline(&mut self, interp: &mut Interpreter) -> Result<Vec<u8>> {
        read_or_truncated(self.input.readline(interp)?)
    }

    /// A counted `bytes` / `bytearray` payload of `size` bytes: CPython
    /// allocates the object first (`byte string is too large` past
    /// `PY_SSIZE_T_MAX`, `MemoryError` for sizes no allocator can satisfy),
    /// then fills it through `_Unpickler_ReadInto`.
    fn read_payload(
        &mut self,
        interp: &mut Interpreter,
        size: u64,
        bytes: bool,
    ) -> Result<Vec<u8>> {
        const BYTES_OBJECT_OVERHEAD: u64 = 33;
        if bytes && size > isize::MAX as u64 - BYTES_OBJECT_OVERHEAD {
            return Err(PyError::named("OverflowError", "byte string is too large"));
        }
        if size >= UNALLOCATABLE {
            return Err(PyError::named("MemoryError", ""));
        }
        if let Some(remaining) = self.input.remaining_in_memory()
            && size > remaining as u64
        {
            return Err(truncated());
        }
        let size = usize::try_from(size).map_err(|_| truncated())?;
        read_or_truncated(self.input.read_into(interp, size)?)
    }

    /// `_Unpickler_Read(size)` for a counted argument.
    fn read_counted(&mut self, interp: &mut Interpreter, size: u64) -> Result<Vec<u8>> {
        if size > self.input.buffered() as u64 {
            if let Some(overflow) = self.read_overflow(size) {
                return Err(overflow);
            }
            if self.input.remaining_in_memory().is_some() {
                return Err(truncated());
            }
        }
        let size = usize::try_from(size).map_err(|_| truncated())?;
        self.read(interp, size)
    }

    /// `_Unpickler_ReadImpl`'s guard against a read past `PY_SSIZE_T_MAX`.
    fn read_overflow(&self, size: u64) -> Option<PyError> {
        let position = self.input.position() as u64;
        (position > (isize::MAX as u64).saturating_sub(size))
            .then(|| unpickling_error("read would overflow (invalid bytecode)"))
    }

    // ── load ────────────────────────────────────────────────────────────────

    /// `load()`: run opcodes until `STOP` and return the top of the stack.
    pub(crate) fn load(&mut self, interp: &mut Interpreter) -> Result<Value> {
        self.cfg.state.borrow_mut().proto = 0;
        loop {
            let op = match self.input.read_byte(interp)? {
                Some(op) => op,
                None => return Err(PyError::named("EOFError", "Ran out of input")),
            };
            if op == STOP {
                return self.pop();
            }
            self.dispatch(interp, op)?;
        }
    }

    fn dispatch(&mut self, interp: &mut Interpreter, op: u8) -> Result<()> {
        match op {
            NONE => self.push(Value::none()),
            BININT => {
                let b = self.read(interp, 4)?;
                self.push(Value::int(i64::from(i32::from_le_bytes([
                    b[0], b[1], b[2], b[3],
                ]))));
            }
            BININT1 => {
                let b = self.read_u8(interp)?;
                self.push(Value::int(i64::from(b)));
            }
            BININT2 => {
                let b = self.read(interp, 2)?;
                self.push(Value::int(i64::from(u16::from_le_bytes([b[0], b[1]]))));
            }
            INT => self.load_int(interp)?,
            LONG => self.load_long(interp)?,
            LONG1 => {
                let n = usize::from(self.read_u8(interp)?);
                self.load_counted_long(interp, n as i64)?;
            }
            LONG4 => {
                let b = self.read(interp, 4)?;
                let n = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                if n < 0 {
                    return Err(unpickling_error("LONG pickle has negative byte count"));
                }
                self.load_counted_long(interp, i64::from(n))?;
            }
            FLOAT => self.load_float(interp)?,
            BINFLOAT => {
                let b = self.read(interp, 8)?;
                let mut raw = [0u8; 8];
                raw.copy_from_slice(&b);
                self.push(Value::float(f64::from_be_bytes(raw)));
            }
            BINBYTES => {
                let b = self.read(interp, 4)?;
                self.load_counted_binbytes(interp, binsize(&b))?;
            }
            SHORT_BINBYTES => {
                let n = self.read_u8(interp)?;
                self.load_counted_binbytes(interp, u64::from(n))?;
            }
            BINBYTES8 => {
                let b = self.read(interp, 8)?;
                let size = binsize(&b);
                if size > isize::MAX as u64 {
                    return Err(unpickling_error(format!(
                        "BINBYTES exceeds system's maximum size of {} bytes",
                        isize::MAX
                    )));
                }
                self.load_counted_binbytes(interp, size)?;
            }
            BYTEARRAY8 => {
                let b = self.read(interp, 8)?;
                let size = binsize(&b);
                if size > isize::MAX as u64 {
                    return Err(unpickling_error(format!(
                        "BYTEARRAY8 exceeds system's maximum size of {} bytes",
                        isize::MAX
                    )));
                }
                let data = self.read_payload(interp, size, false)?;
                self.push(pyrust_builtins::bytearray::bytearray(data));
            }
            NEXT_BUFFER => self.load_next_buffer(interp)?,
            READONLY_BUFFER => self.load_readonly_buffer(interp)?,
            SHORT_BINSTRING => {
                let n = self.read_u8(interp)?;
                self.load_counted_binstring(interp, u64::from(n))?;
            }
            BINSTRING => {
                let b = self.read(interp, 4)?;
                self.load_counted_binstring(interp, binsize(&b))?;
            }
            STRING => self.load_string(interp)?,
            UNICODE => self.load_unicode(interp)?,
            SHORT_BINUNICODE => {
                let n = self.read_u8(interp)?;
                self.load_counted_binunicode(interp, u64::from(n))?;
            }
            BINUNICODE => {
                let b = self.read(interp, 4)?;
                self.load_counted_binunicode(interp, binsize(&b))?;
            }
            BINUNICODE8 => {
                let b = self.read(interp, 8)?;
                let size = binsize(&b);
                if size > isize::MAX as u64 {
                    return Err(PyError::named(
                        "OverflowError",
                        format!(
                            "BINUNICODE exceeds system's maximum size of {} bytes",
                            isize::MAX
                        ),
                    ));
                }
                self.load_counted_binunicode(interp, size)?;
            }
            EMPTY_TUPLE => self.load_counted_tuple(0)?,
            TUPLE1 => self.load_counted_tuple(1)?,
            TUPLE2 => self.load_counted_tuple(2)?,
            TUPLE3 => self.load_counted_tuple(3)?,
            TUPLE => {
                let i = self.marker()?;
                let items = self.pop_from(i)?;
                self.push(Value::tuple(items));
            }
            EMPTY_LIST => self.push(Value::list(Vec::new())),
            EMPTY_DICT => self.push(Value::dict(crate::value::PyDict::default())),
            EMPTY_SET => self.push(Value::set(crate::value::PySet::default())),
            FROZENSET => {
                let i = self.marker()?;
                let items = self.pop_from(i)?;
                let frozenset = super::support::builtin(interp, "frozenset")?;
                let value = call(interp, &frozenset, &[Value::tuple(items)])?;
                self.push(value);
            }
            LIST => {
                let i = self.marker()?;
                let items = self.pop_from(i)?;
                self.push(Value::list(items));
            }
            DICT => self.load_dict(interp)?,
            OBJ => self.load_obj(interp)?,
            INST => self.load_inst(interp)?,
            NEWOBJ => self.load_newobj(interp, false)?,
            NEWOBJ_EX => self.load_newobj(interp, true)?,
            GLOBAL => self.load_global(interp)?,
            STACK_GLOBAL => self.load_stack_global(interp)?,
            APPEND => {
                if self.stack.len() < self.fence + 2 {
                    return Err(self.underflow());
                }
                self.do_append(interp, self.stack.len() - 1)?;
            }
            APPENDS => {
                let i = self.marker()?;
                self.do_append(interp, i)?;
            }
            BUILD => self.load_build(interp)?,
            DUP => {
                let top = self.top()?;
                self.push(top);
            }
            BINGET => {
                let idx = usize::from(self.read_u8(interp)?);
                self.load_memo(idx)?;
            }
            LONG_BINGET => {
                let b = self.read(interp, 4)?;
                self.load_memo(binsize(&b) as usize)?;
            }
            GET => self.load_get(interp)?,
            EXT1 => {
                let b = self.read(interp, 1)?;
                self.load_extension(interp, i64::from(b[0]))?;
            }
            EXT2 => {
                let b = self.read(interp, 2)?;
                self.load_extension(interp, i64::from(u16::from_le_bytes([b[0], b[1]])))?;
            }
            EXT4 => {
                let b = self.read(interp, 4)?;
                self.load_extension(
                    interp,
                    i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                )?;
            }
            MARK => {
                self.fence = self.stack.len();
                self.marks.push(self.fence);
            }
            BINPUT => {
                let idx = usize::from(self.read_u8(interp)?);
                let value = self.top()?;
                self.memo_put(idx, value);
            }
            LONG_BINPUT => {
                let b = self.read(interp, 4)?;
                let value = self.top()?;
                self.memo_put(binsize(&b) as usize, value);
            }
            PUT => self.load_put(interp)?,
            MEMOIZE => {
                let value = self.top()?;
                let idx = self.cfg.state.borrow().memo.len();
                self.memo_put(idx, value);
            }
            POP => self.load_pop()?,
            POP_MARK => {
                let i = self.marker()?;
                self.stack.truncate(i);
            }
            SETITEM => {
                if self.stack.len() < 2 {
                    return Err(self.underflow());
                }
                self.do_setitems(interp, self.stack.len() - 2)?;
            }
            SETITEMS => {
                let i = self.marker()?;
                self.do_setitems(interp, i)?;
            }
            ADDITEMS => self.load_additems(interp)?,
            REDUCE => self.load_reduce(interp)?,
            PROTO => {
                let proto = self.read_u8(interp)?;
                if i64::from(proto) > HIGHEST_PROTOCOL {
                    return Err(value_error(format!("unsupported pickle protocol: {proto}")));
                }
                self.cfg.state.borrow_mut().proto = i64::from(proto);
            }
            FRAME => {
                let b = self.read(interp, 8)?;
                let frame_len = binsize(&b);
                if frame_len > isize::MAX as u64 {
                    return Err(PyError::named(
                        "OverflowError",
                        format!(
                            "FRAME length exceeds system's maximum of {} bytes",
                            isize::MAX
                        ),
                    ));
                }
                self.load_frame(interp, frame_len)?;
            }
            NEWTRUE => self.push(Value::bool_(true)),
            NEWFALSE => self.push(Value::bool_(false)),
            PERSID => self.load_persid(interp)?,
            BINPERSID => self.load_binpersid(interp)?,
            _ => {
                let shown = if (0x20..=0x7e).contains(&op) && op != b'\'' && op != b'\\' {
                    format!("'{}'", char::from(op))
                } else {
                    format!("'\\x{op:02x}'")
                };
                return Err(unpickling_error(format!("invalid load key, {shown}.")));
            }
        }
        Ok(())
    }

    /// `load_frame`: make sure the whole frame is buffered, then serve the
    /// following reads from it.
    fn load_frame(&mut self, interp: &mut Interpreter, frame_len: u64) -> Result<()> {
        let overflow = self.read_overflow(frame_len);
        match &mut self.input {
            Input::Memory { data, pos } => {
                if (data.len() - *pos) as u64 >= frame_len {
                    Ok(())
                } else {
                    Err(overflow.unwrap_or_else(truncated))
                }
            }
            Input::File { buf, pos, read, .. } => {
                if (buf.len() - *pos) as u64 >= frame_len {
                    return Ok(());
                }
                if let Some(overflow) = overflow {
                    return Err(overflow);
                }
                let frame_len = usize::try_from(frame_len).map_err(|_| truncated())?;
                let read = read.clone();
                let data = call(interp, &read, &[Value::int(frame_len as i64)])?;
                let data = input_bytes(interp, &data)?;
                if data.len() < frame_len {
                    *buf = data;
                    *pos = buf.len();
                    return Err(truncated());
                }
                *buf = data;
                *pos = 0;
                Ok(())
            }
        }
    }

    // ── Numbers ─────────────────────────────────────────────────────────────

    /// `load_int`: `strtol(s, 0)`, falling back on `int(s, 0)`.
    fn load_int(&mut self, interp: &mut Interpreter) -> Result<()> {
        let line = self.readline(interp)?;
        if line.len() < 2 {
            return Err(truncated());
        }
        let value = match strtol(&line) {
            Some(x) if line.len() == 3 && (x == 0 || x == 1) => Value::bool_(x == 1),
            Some(x) => Value::int(x),
            None => {
                let text: String = line.iter().map(|&b| char::from(b)).collect();
                match crate::builtin_modules::bz2::support::try_except(interp, "ValueError", |i| {
                    call(
                        i,
                        &Value::builtin_function("int"),
                        &[Value::string(&text), Value::int(0)],
                    )
                })? {
                    Ok(value) => value,
                    Err(_) => return Err(value_error("could not convert string to int")),
                }
            }
        };
        self.push(value);
        Ok(())
    }

    /// `load_long`: `int(s, 0)` without the trailing `L`.
    fn load_long(&mut self, interp: &mut Interpreter) -> Result<()> {
        let line = self.readline(interp)?;
        if line.len() < 2 {
            return Err(truncated());
        }
        let end = if line[line.len() - 2] == b'L' {
            line.len() - 2
        } else {
            line.len()
        };
        let text: String = line[..end].iter().map(|&b| char::from(b)).collect();
        let value = parse_int(interp, &text, 0)?;
        self.push(value);
        Ok(())
    }

    /// `load_counted_long`.
    fn load_counted_long(&mut self, interp: &mut Interpreter, size: i64) -> Result<()> {
        if size == 0 {
            self.push(Value::int(0));
            return Ok(());
        }
        let data = self.read_counted(interp, size as u64)?;
        self.push(int_from_bigint(num_bigint::BigInt::from_signed_bytes_le(
            &data,
        )));
        Ok(())
    }

    /// `load_float`: `PyOS_string_to_double`.
    fn load_float(&mut self, interp: &mut Interpreter) -> Result<()> {
        let line = self.readline(interp)?;
        if line.len() < 2 {
            return Err(truncated());
        }
        let raw: String = line.iter().map(|&b| char::from(b)).collect();
        let Some((value, end)) = parse_float_prefix(&line) else {
            return Err(value_error(format!(
                "could not convert string to float: '{raw}'"
            )));
        };
        if value.is_infinite() && !is_inf_literal(&line[..end]) {
            return Err(PyError::named(
                "OverflowError",
                format!("value too large to convert to float: '{raw}'"),
            ));
        }
        if !matches!(line.get(end), Some(b'\n') | None) {
            return Err(value_error("could not convert string to float"));
        }
        self.push(Value::float(value));
        Ok(())
    }

    // ── Strings ─────────────────────────────────────────────────────────────

    /// `bytes.decode(encoding, errors)`.
    fn decode(&mut self, interp: &mut Interpreter, data: Vec<u8>) -> Result<Value> {
        if self.encoding == "bytes" {
            return Ok(Value::bytes(data));
        }
        let (encoding, errors) = (self.encoding.clone(), self.errors.clone());
        call_method(
            interp,
            &Value::bytes(data),
            "decode",
            &[Value::string(encoding), Value::string(errors)],
        )
    }

    /// `load_string`: a quoted, escaped Python 2 `str`.
    fn load_string(&mut self, interp: &mut Interpreter) -> Result<()> {
        let line = self.readline(interp)?;
        let len = line.len() - 1;
        let body = &line[..len];
        if !(len >= 2 && body[0] == body[len - 1] && (body[0] == b'\'' || body[0] == b'"')) {
            return Err(unpickling_error(
                "the STRING opcode argument must be quoted",
            ));
        }
        let decoded = escape_decode(&body[1..len - 1])?;
        let value = self.decode(interp, decoded)?;
        self.push(value);
        Ok(())
    }

    /// `load_counted_binstring`.
    fn load_counted_binstring(&mut self, interp: &mut Interpreter, size: u64) -> Result<()> {
        let data = self.read_counted(interp, size)?;
        let value = self.decode(interp, data)?;
        self.push(value);
        Ok(())
    }

    /// `load_counted_binbytes`.
    fn load_counted_binbytes(&mut self, interp: &mut Interpreter, size: u64) -> Result<()> {
        let data = self.read_payload(interp, size, true)?;
        self.push(Value::bytes(data));
        Ok(())
    }

    /// `load_unicode`: `raw-unicode-escape` text.
    fn load_unicode(&mut self, interp: &mut Interpreter) -> Result<()> {
        let line = self.readline(interp)?;
        if line.is_empty() {
            return Err(truncated());
        }
        let data = line[..line.len() - 1].to_vec();
        let value = call_method(
            interp,
            &Value::bytes(data),
            "decode",
            &[Value::string("raw-unicode-escape")],
        )?;
        self.push(value);
        Ok(())
    }

    /// `load_counted_binunicode`: UTF-8 with `surrogatepass`.
    fn load_counted_binunicode(&mut self, interp: &mut Interpreter, size: u64) -> Result<()> {
        let data = self.read_counted(interp, size)?;
        let value = match std::str::from_utf8(&data) {
            Ok(text) => Value::string(text),
            Err(_) => pyrust_builtins::bytes::decode_bytes(&data, "utf-8", "surrogatepass")?,
        };
        self.push(value);
        Ok(())
    }

    // ── Containers ──────────────────────────────────────────────────────────

    /// `load_counted_tuple`.
    fn load_counted_tuple(&mut self, len: usize) -> Result<()> {
        if self.stack.len() < len {
            return Err(self.underflow());
        }
        let items = self.pop_from(self.stack.len() - len)?;
        self.push(Value::tuple(items));
        Ok(())
    }

    /// `load_dict`.
    fn load_dict(&mut self, interp: &mut Interpreter) -> Result<()> {
        let i = self.marker()?;
        let j = self.stack.len();
        if !(j - i).is_multiple_of(2) {
            return Err(unpickling_error("odd number of items for DICT"));
        }
        let dict = Value::dict(crate::value::PyDict::default());
        let items = self.stack[i..].to_vec();
        for pair in items.chunks(2) {
            interp.dict_set_value(&dict, pair[0].clone(), pair[1].clone())?;
        }
        self.stack.truncate(i);
        self.push(dict);
        Ok(())
    }

    /// `do_append`: extend the list below position `x` with the items from
    /// `x` on.
    fn do_append(&mut self, interp: &mut Interpreter, x: usize) -> Result<()> {
        let len = self.stack.len();
        if x > len || x <= self.fence {
            return Err(self.underflow());
        }
        if len == x {
            return Ok(());
        }
        let list = self.stack[x - 1].clone();
        let items = self.stack.split_off(x);
        if list.is_list() {
            list.list_with_mut(|l| l.extend(items));
            return Ok(());
        }
        if let Some(extend) = lookup_attr(interp, &list, "extend")? {
            call(interp, &extend, &[Value::list(items)])?;
            return Ok(());
        }
        let append = interp.get_attr(&list, "append")?;
        for item in items {
            call(interp, &append, &[item])?;
        }
        Ok(())
    }

    /// `do_setitems`: `obj[key] = value` for the pairs from `x` on.
    fn do_setitems(&mut self, interp: &mut Interpreter, x: usize) -> Result<()> {
        let len = self.stack.len();
        if x > len || x <= self.fence {
            return Err(self.underflow());
        }
        if len == x {
            return Ok(());
        }
        if !(len - x).is_multiple_of(2) {
            return Err(unpickling_error("odd number of items for SETITEMS"));
        }
        let dict = self.stack[x - 1].clone();
        let items = self.stack.split_off(x);
        let exact = matches!(dict.kind(), ValueKind::Dict(_));
        for pair in items.chunks(2) {
            if exact {
                interp.dict_set_value(&dict, pair[0].clone(), pair[1].clone())?;
            } else {
                set_item(interp, &dict, pair[0].clone(), pair[1].clone())?;
            }
        }
        Ok(())
    }

    /// `load_additems`.
    fn load_additems(&mut self, interp: &mut Interpreter) -> Result<()> {
        let mark = self.marker()?;
        let len = self.stack.len();
        if mark > len || mark <= self.fence {
            return Err(self.underflow());
        }
        if len == mark {
            return Ok(());
        }
        let set = self.stack[mark - 1].clone();
        let items = self.stack.split_off(mark);
        if matches!(set.kind(), ValueKind::Set(_)) {
            for item in items {
                interp.set_insert_value(&set, item)?;
            }
            return Ok(());
        }
        let add = interp.get_attr(&set, "add")?;
        for item in items {
            call(interp, &add, &[item])?;
        }
        Ok(())
    }

    // ── Objects ─────────────────────────────────────────────────────────────

    /// `instantiate`: `cls.__new__(cls)` for a class without
    /// `__getinitargs__` and no arguments, `cls(*args)` otherwise.
    fn instantiate(
        &mut self,
        interp: &mut Interpreter,
        cls: &Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        if args.is_empty() && is_type(cls) && lookup_attr(interp, cls, "__getinitargs__")?.is_none()
        {
            return call_method(interp, cls, "__new__", std::slice::from_ref(cls));
        }
        call(interp, cls, &args)
    }

    /// `load_obj`.
    fn load_obj(&mut self, interp: &mut Interpreter) -> Result<()> {
        let i = self.marker()?;
        if self.stack.len() < i + 1 {
            return Err(self.underflow());
        }
        let args = self.pop_from(i + 1)?;
        let cls = self.pop()?;
        let obj = self.instantiate(interp, &cls, args)?;
        self.push(obj);
        Ok(())
    }

    /// `load_inst`.
    fn load_inst(&mut self, interp: &mut Interpreter) -> Result<()> {
        let i = self.marker()?;
        let module_name = self.read_name(interp, "ascii")?;
        let class_name = self.read_name(interp, "ascii")?;
        let cls = self.find_class(interp, module_name, class_name)?;
        let args = self.pop_from(i)?;
        let obj = self.instantiate(interp, &cls, args)?;
        self.push(obj);
        Ok(())
    }

    /// One `GLOBAL` / `INST` line, decoded strictly.
    fn read_name(&mut self, interp: &mut Interpreter, encoding: &str) -> Result<Value> {
        let line = self.readline(interp)?;
        if line.len() < 2 {
            return Err(truncated());
        }
        let data = &line[..line.len() - 1];
        if let Ok(text) = std::str::from_utf8(data)
            && (encoding == "utf-8" || text.is_ascii())
        {
            return Ok(Value::string(text));
        }
        pyrust_builtins::bytes::decode_bytes(data, encoding, "strict")
    }

    /// `load_newobj`: `cls.__new__(cls, *args[, **kwargs])`.
    fn load_newobj(&mut self, interp: &mut Interpreter, use_kwargs: bool) -> Result<()> {
        let kwargs = if use_kwargs { Some(self.pop()?) } else { None };
        let args = self.pop()?;
        let cls = self.pop()?;
        let opname = if use_kwargs { "NEWOBJ_EX" } else { "NEWOBJ" };
        if !is_type(&cls) {
            return Err(unpickling_error(format!(
                "{opname} class argument must be a type, not {}",
                tp_name(&cls)
            )));
        }
        let Some(positional) = tuple_items(&args) else {
            return Err(unpickling_error(format!(
                "{opname} args argument must be a tuple, not {}",
                tp_name(&args)
            )));
        };
        if let Some(kwargs) = &kwargs
            && !is_dict_like(kwargs)
        {
            return Err(unpickling_error(format!(
                "{opname} kwargs argument must be a dict, not {}",
                tp_name(kwargs)
            )));
        }
        let obj = match kwargs {
            None => {
                let newobj = match &self.cache.newobj {
                    Some(f) => f.clone(),
                    None => {
                        let f = module_attr(interp, "copyreg", "__newobj__")?;
                        self.cache.newobj = Some(f.clone());
                        f
                    }
                };
                let mut call_args = Vec::with_capacity(positional.len() + 1);
                call_args.push(cls);
                call_args.extend(positional);
                call(interp, &newobj, &call_args)?
            }
            Some(kwargs) => {
                let newobj_ex = match &self.cache.newobj_ex {
                    Some(f) => f.clone(),
                    None => {
                        let f = module_attr(interp, "copyreg", "__newobj_ex__")?;
                        self.cache.newobj_ex = Some(f.clone());
                        f
                    }
                };
                call(interp, &newobj_ex, &[cls, Value::tuple(positional), kwargs])?
            }
        };
        self.push(obj);
        Ok(())
    }

    /// `load_global`.
    fn load_global(&mut self, interp: &mut Interpreter) -> Result<()> {
        let module_name = self.read_name(interp, "utf-8")?;
        let global_name = self.read_name(interp, "utf-8")?;
        let global = self.find_class(interp, module_name, global_name)?;
        self.push(global);
        Ok(())
    }

    /// `load_stack_global`.
    fn load_stack_global(&mut self, interp: &mut Interpreter) -> Result<()> {
        let global_name = self.pop()?;
        let module_name = self.pop()?;
        if !module_name.is_str() || !global_name.is_str() {
            return Err(unpickling_error("STACK_GLOBAL requires str"));
        }
        let global = self.find_class(interp, module_name, global_name)?;
        self.push(global);
        Ok(())
    }

    /// `find_class(self, module_name, global_name)`: the unpickler's own
    /// (possibly overridden) method.
    fn find_class(
        &mut self,
        interp: &mut Interpreter,
        module_name: Value,
        global_name: Value,
    ) -> Result<Value> {
        match self.cfg.find_class.clone() {
            Some(method) => call(interp, &method, &[module_name, global_name]),
            None => {
                let (proto, fix_imports) = {
                    let state = self.cfg.state.borrow();
                    (state.proto, state.fix_imports)
                };
                find_class_impl(interp, proto, fix_imports, module_name, global_name)
            }
        }
    }

    /// `load_extension`.
    fn load_extension(&mut self, interp: &mut Interpreter, code: i64) -> Result<()> {
        if code <= 0 {
            return Err(unpickling_error("EXT specifies code <= 0"));
        }
        let py_code = Value::int(code);
        let cache = module_attr(interp, "copyreg", "_extension_cache")?;
        if let Some(obj) = dict_get(interp, &cache, &py_code)? {
            self.push(obj);
            return Ok(());
        }
        let inverted = module_attr(interp, "copyreg", "_inverted_registry")?;
        let Some(pair) = dict_get(interp, &inverted, &py_code)? else {
            return Err(value_error(format!("unregistered extension code {code}")));
        };
        let bad = || {
            value_error(format!(
                "_inverted_registry[{code}] isn't a 2-tuple of strings"
            ))
        };
        let items = tuple_items(&pair)
            .filter(|items| items.len() == 2)
            .ok_or_else(bad)?;
        if str_text(&items[0]).is_none() || str_text(&items[1]).is_none() {
            return Err(bad());
        }
        let obj = self.find_class(interp, items[0].clone(), items[1].clone())?;
        set_item(interp, &cache, py_code, obj.clone())?;
        self.push(obj);
        Ok(())
    }

    /// `load_reduce`: `callable(*argtup)`.
    fn load_reduce(&mut self, interp: &mut Interpreter) -> Result<()> {
        let argtup = self.pop()?;
        let callable = self.pop()?;
        let Some(args) = tuple_items(&argtup) else {
            return Err(type_error("argument list must be a tuple"));
        };
        let obj = call(interp, &callable, &args)?;
        self.push(obj);
        Ok(())
    }

    /// `load_pop`: drop the top item, or an empty innermost mark.
    fn load_pop(&mut self) -> Result<()> {
        let len = self.stack.len();
        if self.marks.last() == Some(&len) {
            self.marks.pop();
            self.fence = self.marks.last().copied().unwrap_or(0);
        } else if len <= self.fence {
            return Err(self.underflow());
        } else {
            self.stack.pop();
        }
        Ok(())
    }

    // ── Memo ────────────────────────────────────────────────────────────────

    fn memo_put(&mut self, idx: usize, value: Value) {
        self.cfg.state.borrow_mut().memo.put(idx, value);
    }

    fn load_memo(&mut self, idx: usize) -> Result<()> {
        let value = self.cfg.state.borrow().memo.get(idx);
        match value {
            Some(value) => {
                self.push(value);
                Ok(())
            }
            None => Err(unpickling_error(format!(
                "Memo value not found at index {idx}"
            ))),
        }
    }

    /// The index argument of `GET` / `PUT` (`int(line, 10)`).
    fn memo_index(&mut self, interp: &mut Interpreter, line: &[u8]) -> Result<i64> {
        let text: String = line.iter().map(|&b| char::from(b)).collect();
        let key = parse_int(interp, &text, 10)?;
        super::support::as_ssize(interp, &key)
    }

    /// `load_get`.
    fn load_get(&mut self, interp: &mut Interpreter) -> Result<()> {
        let line = self.readline(interp)?;
        if line.len() < 2 {
            return Err(truncated());
        }
        let idx = self.memo_index(interp, &line)?;
        let value = usize::try_from(idx)
            .ok()
            .and_then(|idx| self.cfg.state.borrow().memo.get(idx));
        match value {
            Some(value) => {
                self.push(value);
                Ok(())
            }
            None => Err(unpickling_error(format!(
                "Memo value not found at index {idx}"
            ))),
        }
    }

    /// `load_put`.
    fn load_put(&mut self, interp: &mut Interpreter) -> Result<()> {
        let line = self.readline(interp)?;
        if line.len() < 2 {
            return Err(truncated());
        }
        let value = self.top()?;
        let idx = self.memo_index(interp, &line)?;
        let Ok(idx) = usize::try_from(idx) else {
            return Err(value_error("negative PUT argument"));
        };
        self.memo_put(idx, value);
        Ok(())
    }

    // ── Persistent ids and buffers ──────────────────────────────────────────

    fn no_persistent_load() -> PyError {
        unpickling_error(
            "A load persistent id instruction was encountered, but no persistent_load function was specified.",
        )
    }

    /// `load_persid`.
    fn load_persid(&mut self, interp: &mut Interpreter) -> Result<()> {
        let Some(pers_func) = self.cfg.pers_func.clone() else {
            return Err(Self::no_persistent_load());
        };
        let line = self.readline(interp)?;
        let data = &line[..line.len() - 1];
        if !data.is_ascii() {
            return Err(unpickling_error(
                "persistent IDs in protocol 0 must be ASCII strings",
            ));
        }
        let pid = Value::string(std::str::from_utf8(data).unwrap_or_default());
        let obj = call(interp, &pers_func, &[pid])?;
        self.push(obj);
        Ok(())
    }

    /// `load_binpersid`.
    fn load_binpersid(&mut self, interp: &mut Interpreter) -> Result<()> {
        let Some(pers_func) = self.cfg.pers_func.clone() else {
            return Err(Self::no_persistent_load());
        };
        let pid = self.pop()?;
        let obj = call(interp, &pers_func, &[pid])?;
        self.push(obj);
        Ok(())
    }

    /// `load_next_buffer`.
    fn load_next_buffer(&mut self, interp: &mut Interpreter) -> Result<()> {
        let buffers = self.cfg.state.borrow().buffers.clone();
        let Some(buffers) = buffers else {
            return Err(unpickling_error(
                "pickle stream refers to out-of-band data but no *buffers* argument was given",
            ));
        };
        let Some(buffer) = next_item(interp, &buffers)? else {
            return Err(unpickling_error("not enough out-of-band buffers"));
        };
        self.push(buffer);
        Ok(())
    }

    /// `load_readonly_buffer`: make the top of the stack a read-only view.
    fn load_readonly_buffer(&mut self, interp: &mut Interpreter) -> Result<()> {
        let obj = self.top()?;
        if matches!(obj.kind(), ValueKind::Bytes(_)) {
            return Ok(());
        }
        if let Some(parts) = buffer_parts(&obj)
            && parts?.1
        {
            return Ok(());
        }
        let view = memoryview(interp, &obj)?;
        let readonly = interp.get_attr(&view, "readonly")?;
        if !interp.truthy_value(&readonly)? {
            let view = call_method(interp, &view, "toreadonly", &[])?;
            let top = self.stack.len() - 1;
            self.stack[top] = view;
        }
        Ok(())
    }

    // ── BUILD ───────────────────────────────────────────────────────────────

    /// `load_build`: `inst.__setstate__(state)`, or update `inst.__dict__`
    /// (and set the slot state's attributes).
    fn load_build(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.stack.len() < self.fence + 2 {
            return Err(self.underflow());
        }
        let state = self.pop()?;
        let inst = self.stack[self.stack.len() - 1].clone();
        if let Some(setstate) = lookup_attr(interp, &inst, "__setstate__")? {
            call(interp, &setstate, &[state])?;
            return Ok(());
        }
        let (state, slotstate) = match state.as_tuple() {
            Some([state, slotstate]) => (state.clone(), Some(slotstate.clone())),
            _ => (state, None),
        };
        if !state.is_none() {
            if !is_dict_like(&state) {
                return Err(unpickling_error("state is not a dictionary"));
            }
            let dict = interp.get_attr(&inst, "__dict__")?;
            for (key, value) in dict_items(&state) {
                set_item(interp, &dict, key, value)?;
            }
        }
        if let Some(slotstate) = slotstate {
            if !is_dict_like(&slotstate) {
                return Err(unpickling_error("slot state is not a dictionary"));
            }
            for (key, value) in dict_items(&slotstate) {
                let Some(name) = str_text(&key) else {
                    return Err(type_error(format!(
                        "attribute name must be string, not '{}'",
                        crate::interpreter::value_type_name_str(&key)
                    )));
                };
                interp.assign_attr(inst.clone(), &name, value)?;
            }
        }
        Ok(())
    }
}

/// The `(key, value)` pairs of a `dict` (or `dict` subclass instance).
fn dict_items(dict: &Value) -> Vec<(Value, Value)> {
    if super::support::is_exact_dict(dict) {
        return super::support::dict_pairs(dict);
    }
    match crate::interpreter::builtin_data_backing(dict) {
        Some(backing) if matches!(backing.kind(), ValueKind::Dict(_)) => {
            super::support::dict_pairs(&backing)
        }
        _ => Vec::new(),
    }
}

/// `Unpickler.find_class`: import `module_name` and fetch `global_name`
/// (a dotted path from protocol 4 on), after the Python 2 renames.
pub(crate) fn find_class_impl(
    interp: &mut Interpreter,
    proto: i64,
    fix_imports: bool,
    module_name: Value,
    global_name: Value,
) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    let audit = interp.get_attr(&sys, "audit")?;
    call(
        interp,
        &audit,
        &[
            Value::string("pickle.find_class"),
            module_name.clone(),
            global_name.clone(),
        ],
    )?;
    let (mut module_name, mut global_name) = (module_name, global_name);
    if proto < 3 && fix_imports {
        let name_mapping = module_attr(interp, "_compat_pickle", "NAME_MAPPING")?;
        let key = Value::tuple(vec![module_name.clone(), global_name.clone()]);
        if let Some(item) = dict_get(interp, &name_mapping, &key)? {
            let Some(pair) = tuple_items(&item).filter(|p| p.len() == 2) else {
                return Err(PyError::named(
                    "RuntimeError",
                    format!(
                        "_compat_pickle.NAME_MAPPING values should be 2-tuples, not {}",
                        tp_name(&item)
                    ),
                ));
            };
            if str_text(&pair[0]).is_none() || str_text(&pair[1]).is_none() {
                return Err(PyError::named(
                    "RuntimeError",
                    format!(
                        "_compat_pickle.NAME_MAPPING values should be pairs of str, not ({}, {})",
                        tp_name(&pair[0]),
                        tp_name(&pair[1])
                    ),
                ));
            }
            module_name = pair[0].clone();
            global_name = pair[1].clone();
        } else {
            let import_mapping = module_attr(interp, "_compat_pickle", "IMPORT_MAPPING")?;
            if let Some(item) = dict_get(interp, &import_mapping, &module_name)? {
                if str_text(&item).is_none() {
                    return Err(PyError::named(
                        "RuntimeError",
                        format!(
                            "_compat_pickle.IMPORT_MAPPING values should be strings, not {}",
                            tp_name(&item)
                        ),
                    ));
                }
                module_name = item;
            }
        }
    }
    let module = super::pickler::import_module(interp, &module_name)?;
    getattribute(interp, &module, &global_name, proto >= 4)
}

/// `getattribute(module, name, allow_qualname)`.
fn getattribute(
    interp: &mut Interpreter,
    module: &Value,
    name: &Value,
    allow_qualname: bool,
) -> Result<Value> {
    let Some(text) = str_text(name) else {
        return Err(type_error(format!(
            "attribute name must be string, not '{}'",
            crate::interpreter::value_type_name_str(name)
        )));
    };
    let found = if allow_qualname {
        let dotted: Vec<String> = text.split('.').map(str::to_string).collect();
        if dotted.iter().any(|part| part == "<locals>") {
            let (name_repr, module_repr) = (repr(interp, name)?, repr(interp, module)?);
            return Err(PyError::named(
                "AttributeError",
                format!("Can't pickle local attribute {name_repr} on {module_repr}"),
            ));
        }
        super::pickler::get_deep_attribute(interp, module, &dotted)?.map(|(value, _)| value)
    } else {
        lookup_attr(interp, module, &text)?
    };
    match found {
        Some(value) => Ok(value),
        None => {
            let (name_repr, module_repr) = (repr(interp, name)?, repr(interp, module)?);
            Err(PyError::named(
                "AttributeError",
                format!("Can't get attribute {name_repr} on {module_repr}"),
            ))
        }
    }
}

/// `PyLong_FromString(text, NULL, base)`: `int(text, base)`, with CPython's
/// error message (the effective base and `%.200R` of the text).
fn parse_int(interp: &mut Interpreter, text: &str, base: i64) -> Result<Value> {
    let attempt = crate::builtin_modules::bz2::support::try_except(interp, "ValueError", |i| {
        call(
            i,
            &Value::builtin_function("int"),
            &[Value::string(text), Value::int(base)],
        )
    })?;
    match attempt {
        Ok(value) => Ok(value),
        Err(_) => {
            let shown: String = repr(interp, &Value::string(text))?
                .chars()
                .take(200)
                .collect();
            Err(value_error(format!(
                "invalid literal for int() with base {}: {shown}",
                effective_base(text, base)
            )))
        }
    }
}

/// The base `PyLong_FromString` reports for base 0: the prefix's base, 10
/// without a prefix, and 0 for a leading zero it rejects.
fn effective_base(text: &str, base: i64) -> i64 {
    if base != 0 {
        return base;
    }
    let digits = text.trim_start().trim_start_matches(['+', '-']);
    let mut chars = digits.chars();
    match (chars.next(), chars.next()) {
        (Some('0'), Some('x' | 'X')) => 16,
        (Some('0'), Some('o' | 'O')) => 8,
        (Some('0'), Some('b' | 'B')) => 2,
        (Some('0'), Some(c)) if c.is_ascii_digit() || c == '_' => 0,
        _ => 10,
    }
}

/// `strtol(s, &end, 0)` over a line ending in `\n`: the value when the
/// whole line (but the newline) is a C `long` literal.
fn strtol(line: &[u8]) -> Option<i64> {
    let mut i = 0;
    while i < line.len() && matches!(line[i], b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r') {
        i += 1;
    }
    let negative = match line.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let (radix, start) = match (line.get(i), line.get(i + 1), line.get(i + 2)) {
        (Some(b'0'), Some(b'x' | b'X'), Some(c)) if c.is_ascii_hexdigit() => (16, i + 2),
        (Some(b'0'), _, _) => (8, i),
        _ => (10, i),
    };
    let mut end = start;
    let mut value: i128 = 0;
    while let Some(&c) = line.get(end) {
        let digit = match c {
            b'0'..=b'9' => i128::from(c - b'0'),
            b'a'..=b'f' => i128::from(c - b'a' + 10),
            b'A'..=b'F' => i128::from(c - b'A' + 10),
            _ => break,
        };
        if digit >= i128::from(radix) {
            break;
        }
        value = value
            .saturating_mul(i128::from(radix))
            .saturating_add(digit);
        end += 1;
    }
    if end == start {
        return None;
    }
    if !matches!(line.get(end), Some(b'\n') | None) {
        return None;
    }
    let value = if negative { -value } else { value };
    let (min, max) = c_long_range();
    if value < min || value > max {
        return None;
    }
    Some(value as i64)
}

/// The range of a C `long` (32 bits on Windows).
#[cfg(windows)]
fn c_long_range() -> (i128, i128) {
    (i128::from(i32::MIN), i128::from(i32::MAX))
}

#[cfg(not(windows))]
fn c_long_range() -> (i128, i128) {
    (i128::from(i64::MIN), i128::from(i64::MAX))
}

/// The longest float literal at the start of `s` (`_PyOS_ascii_strtod`),
/// and where it ends.
fn parse_float_prefix(s: &[u8]) -> Option<(f64, usize)> {
    let mut i = 0;
    if matches!(s.first(), Some(b'+' | b'-')) {
        i = 1;
    }
    let lower: Vec<u8> = s[i..].iter().map(u8::to_ascii_lowercase).collect();
    let special = if lower.starts_with(b"infinity") {
        Some((f64::INFINITY, 8))
    } else if lower.starts_with(b"inf") {
        Some((f64::INFINITY, 3))
    } else if lower.starts_with(b"nan") {
        Some((f64::NAN, 3))
    } else {
        None
    };
    if let Some((value, len)) = special {
        let value = if s.first() == Some(&b'-') {
            -value
        } else {
            value
        };
        return Some((value, i + len));
    }
    let mut end = i;
    let mut digits = 0;
    while s.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
        digits += 1;
    }
    if s.get(end) == Some(&b'.') {
        end += 1;
        while s.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if matches!(s.get(end), Some(b'e' | b'E')) {
        let mut j = end + 1;
        if matches!(s.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if s.get(j).is_some_and(u8::is_ascii_digit) {
            while s.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            end = j;
        }
    }
    let text = std::str::from_utf8(&s[..end]).ok()?;
    let value: f64 = text.parse().ok()?;
    Some((value, end))
}

/// Whether a float literal spells an infinity.
fn is_inf_literal(s: &[u8]) -> bool {
    let s = s
        .strip_prefix(b"-")
        .or_else(|| s.strip_prefix(b"+"))
        .unwrap_or(s);
    s.eq_ignore_ascii_case(b"inf") || s.eq_ignore_ascii_case(b"infinity")
}

/// `PyBytes_DecodeEscape`: Python 2 `str` escapes.
fn escape_decode(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let c = data[i];
        i += 1;
        if c != b'\\' {
            out.push(c);
            continue;
        }
        let Some(&e) = data.get(i) else {
            return Err(value_error("Trailing \\ in string"));
        };
        i += 1;
        match e {
            b'\n' => {}
            b'\\' => out.push(b'\\'),
            b'\'' => out.push(b'\''),
            b'"' => out.push(b'"'),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b't' => out.push(b'\t'),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b'v' => out.push(0x0b),
            b'a' => out.push(0x07),
            b'0'..=b'7' => {
                let mut value = u32::from(e - b'0');
                for _ in 0..2 {
                    match data.get(i) {
                        Some(&d @ b'0'..=b'7') => {
                            value = (value << 3) + u32::from(d - b'0');
                            i += 1;
                        }
                        _ => break,
                    }
                }
                out.push(value as u8);
            }
            b'x' => {
                let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
                match (hex(data.get(i)), hex(data.get(i + 1))) {
                    (Some(hi), Some(lo)) => {
                        out.push((hi * 16 + lo) as u8);
                        i += 2;
                    }
                    _ => {
                        return Err(value_error(format!(
                            "invalid \\x escape at position {}",
                            i - 2
                        )));
                    }
                }
            }
            other => {
                out.push(b'\\');
                out.push(other);
            }
        }
    }
    Ok(out)
}
