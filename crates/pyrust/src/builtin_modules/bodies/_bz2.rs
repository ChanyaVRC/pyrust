// `_bz2` module — 100% native Rust port of CPython 3.12.3's
// `Modules/_bz2module.c` (issue #3499).
//
// `BZ2Compressor` and `BZ2Decompressor` drive the pure-Rust libbzip2 port
// (`bzip2` / `libbz2-rs-sys`, no C dependency) with the exact loops of the C
// module: the decompressor keeps CPython's unconsumed-input buffer, its
// `_BlocksOutputBuffer` growth schedule and its `needs_input` / `eof` /
// `unused_data` bookkeeping, so streaming and `max_length` chunking return the
// same pieces as CPython.  `bz2` re-exports both classes, like `Lib/bz2.py`'s
// `from _bz2 import BZ2Compressor, BZ2Decompressor`.
//
// Reference: CPython 3.12 `Modules/_bz2module.c`

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use bzip2::{
    Action as BzAction, Compress as BzCompress, Compression, Decompress as BzDecompress,
    Error as BzError, Status as BzStatus,
};
use indexmap::IndexSet;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{PyModule, PyToPrimitive, Value, ValueKind};

const COMPRESSOR_TP_NAME: &str = "_bz2.BZ2Compressor";
const DECOMPRESSOR_TP_NAME: &str = "_bz2.BZ2Decompressor";

const COMPRESSOR_DOC: &str = "Create a compressor object for compressing data incrementally.\n\
\n\
\x20 compresslevel\n\
\x20   Compression level, as a number between 1 and 9.\n\
\n\
For one-shot compression, use the compress() function instead.";

const DECOMPRESSOR_DOC: &str = "Create a decompressor object for decompressing data incrementally.\n\
\n\
For one-shot decompression, use the decompress() function instead.";

/// `_BlocksOutputBuffer`'s block sizes (`pycore_blocks_output_buffer.h`).
const BUFFER_BLOCK_SIZE: [usize; 17] = [
    32 * 1024,
    64 * 1024,
    256 * 1024,
    1024 * 1024,
    4 * 1024 * 1024,
    8 * 1024 * 1024,
    16 * 1024 * 1024,
    16 * 1024 * 1024,
    32 * 1024 * 1024,
    32 * 1024 * 1024,
    32 * 1024 * 1024,
    32 * 1024 * 1024,
    64 * 1024 * 1024,
    64 * 1024 * 1024,
    128 * 1024 * 1024,
    128 * 1024 * 1024,
    256 * 1024 * 1024,
];

// ── Errors ───────────────────────────────────────────────────────────────────

pub(crate) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(crate) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

/// `catch_bz2_error` for the codes the Rust binding reports as errors.
fn bz2_error(error: BzError) -> PyError {
    DecompressError::from(error).into()
}

/// A failed `decompress`: `Invalid` is `BZ_DATA_ERROR[_MAGIC]`, the
/// `OSError("Invalid data stream")` that `_compression.DecompressReader`
/// treats as trailing garbage after a complete stream.
pub(crate) enum DecompressError {
    Invalid,
    Other(PyError),
}

impl From<BzError> for DecompressError {
    fn from(error: BzError) -> Self {
        match error {
            BzError::Data | BzError::DataMagic => Self::Invalid,
            BzError::Param => Self::Other(value_error(
                "Internal error - invalid parameters passed to libbzip2",
            )),
            BzError::Sequence => Self::Other(PyError::named(
                "RuntimeError",
                "Internal error - Invalid sequence of commands sent to libbzip2",
            )),
        }
    }
}

impl From<DecompressError> for PyError {
    fn from(error: DecompressError) -> Self {
        match error {
            DecompressError::Invalid => PyError::named("OSError", "Invalid data stream"),
            DecompressError::Other(err) => err,
        }
    }
}

fn memory_error() -> PyError {
    PyError::named("MemoryError", String::new())
}

// ── Compressor core ──────────────────────────────────────────────────────────

/// `BZ2Compressor` state: the libbzip2 stream and the `flushed` flag.
pub(crate) struct CompressorState {
    inner: BzCompress,
    flushed: bool,
}

impl CompressorState {
    /// `_bz2_BZ2Compressor_impl`: validate `compresslevel` and initialise the
    /// stream (`BZ2_bzCompressInit(&bzs, compresslevel, 0, 0)`).
    pub(crate) fn new(compresslevel: i64) -> Result<Self> {
        let level = u32::try_from(compresslevel)
            .ok()
            .filter(|level| (1..=9).contains(level))
            .and_then(Compression::try_new)
            .ok_or_else(|| value_error("compresslevel must be between 1 and 9"))?;
        Ok(Self {
            inner: BzCompress::new(level, 0),
            flushed: false,
        })
    }

    /// `compress(c, data, len, action)`: feed `data` (all of it for
    /// `BZ_RUN`) and collect every output byte libbzip2 produces.
    fn run(&mut self, data: &[u8], action: BzAction) -> Result<Vec<u8>> {
        let mut out: Vec<u8> = Vec::new();
        let mut pos = 0usize;
        let mut blocks = 0usize;
        loop {
            // In regular compression mode, stop when input data is exhausted.
            if action == BzAction::Run && pos == data.len() {
                break;
            }
            if out.len() == out.capacity() {
                let block = BUFFER_BLOCK_SIZE[blocks.min(BUFFER_BLOCK_SIZE.len() - 1)];
                blocks += 1;
                out.try_reserve_exact(block).map_err(|_| memory_error())?;
            }
            let before_in = self.inner.total_in();
            let status = self
                .inner
                .compress_vec(&data[pos..], &mut out, action)
                .map_err(bz2_error)?;
            pos += (self.inner.total_in() - before_in) as usize;
            // In flushing mode, stop when all buffered data has been flushed.
            if action == BzAction::Finish && status == BzStatus::StreamEnd {
                break;
            }
        }
        Ok(out)
    }

    /// `BZ2Compressor.compress(data)`.
    pub(crate) fn compress(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        if self.flushed {
            return Err(value_error("Compressor has been flushed"));
        }
        self.run(data, BzAction::Run)
    }

    /// `BZ2Compressor.flush()`.
    pub(crate) fn flush(&mut self) -> Result<Vec<u8>> {
        if self.flushed {
            return Err(value_error("Repeated call to flush()"));
        }
        self.flushed = true;
        self.run(&[], BzAction::Finish)
    }
}

// ── Decompressor core ────────────────────────────────────────────────────────

/// `BZ2Decompressor` state, mirroring the C object's fields.
pub(crate) struct DecompressorState {
    inner: BzDecompress,
    /// Unconsumed input carried between calls (`input_buffer`, from `in_pos`).
    input: Vec<u8>,
    in_pos: usize,
    eof: bool,
    needs_input: bool,
    unused_data: Vec<u8>,
}

impl Default for DecompressorState {
    fn default() -> Self {
        Self::new()
    }
}

impl DecompressorState {
    /// `_bz2_BZ2Decompressor_impl` (`BZ2_bzDecompressInit(&bzs, 0, 0)`).
    pub(crate) fn new() -> Self {
        Self {
            inner: BzDecompress::new(false),
            input: Vec::new(),
            in_pos: 0,
            eof: false,
            needs_input: true,
            unused_data: Vec::new(),
        }
    }

    pub(crate) fn eof(&self) -> bool {
        self.eof
    }

    pub(crate) fn needs_input(&self) -> bool {
        self.needs_input
    }

    pub(crate) fn unused_data(&self) -> &[u8] {
        &self.unused_data
    }

    /// `decompress_buf`: run libbzip2 over the pending input into a
    /// `_BlocksOutputBuffer` limited to `max_length` bytes (`< 0`: no limit).
    fn decompress_buf(&mut self, max_length: i64) -> std::result::Result<Vec<u8>, DecompressError> {
        let oom = || DecompressError::Other(memory_error());
        let limit = usize::try_from(max_length).ok();
        let first = match limit {
            Some(limit) if limit < BUFFER_BLOCK_SIZE[0] => limit,
            _ => BUFFER_BLOCK_SIZE[0],
        };
        let mut out: Vec<u8> = Vec::new();
        out.try_reserve_exact(first).map_err(|_| oom())?;
        out.resize(first, 0);
        let mut filled = 0usize;
        let mut blocks = 1usize;
        loop {
            let before_in = self.inner.total_in();
            let before_out = self.inner.total_out();
            let status = self
                .inner
                .decompress(&self.input[self.in_pos..], &mut out[filled..])?;
            self.in_pos += (self.inner.total_in() - before_in) as usize;
            filled += (self.inner.total_out() - before_out) as usize;
            if status == BzStatus::MemNeeded {
                return Err(oom());
            }
            if status == BzStatus::StreamEnd {
                self.eof = true;
                break;
            } else if self.in_pos == self.input.len() {
                break;
            } else if filled == out.len() {
                if limit == Some(filled) {
                    break;
                }
                let mut block = BUFFER_BLOCK_SIZE[blocks.min(BUFFER_BLOCK_SIZE.len() - 1)];
                if let Some(limit) = limit {
                    block = block.min(limit - out.len());
                }
                blocks += 1;
                out.try_reserve_exact(block).map_err(|_| oom())?;
                out.resize(out.len() + block, 0);
            }
        }
        out.truncate(filled);
        Ok(out)
    }

    /// `_bz2_BZ2Decompressor_decompress_impl` / `decompress`.
    pub(crate) fn decompress(&mut self, data: &[u8], max_length: i64) -> Result<Vec<u8>> {
        self.try_decompress(data, max_length).map_err(Into::into)
    }

    /// [`Self::decompress`], telling an invalid data stream apart.
    pub(crate) fn try_decompress(
        &mut self,
        data: &[u8],
        max_length: i64,
    ) -> std::result::Result<Vec<u8>, DecompressError> {
        if self.eof {
            return Err(DecompressError::Other(PyError::named(
                "EOFError",
                "End of stream already reached",
            )));
        }
        // Prepend unconsumed input if necessary.
        if self.in_pos > 0 {
            self.input.drain(..self.in_pos);
            self.in_pos = 0;
        }
        self.input.extend_from_slice(data);

        let result = match self.decompress_buf(max_length) {
            Ok(result) => result,
            Err(err) => {
                self.input.clear();
                self.in_pos = 0;
                return Err(err);
            }
        };

        if self.eof {
            self.needs_input = false;
            if self.in_pos < self.input.len() {
                self.unused_data = self.input[self.in_pos..].to_vec();
            }
        } else if self.in_pos == self.input.len() {
            self.input.clear();
            self.in_pos = 0;
            self.needs_input = true;
        } else {
            self.needs_input = false;
        }
        Ok(result)
    }
}

// ── Argument conversion ──────────────────────────────────────────────────────

/// A `Py_buffer` (`PyBUF_SIMPLE`) argument: `bytes`, `bytearray`,
/// `memoryview`, `array.array`, PEP 688 exporters.
pub(crate) fn buffer_arg<'a>(interp: &mut Interpreter, value: &'a Value) -> Result<Cow<'a, [u8]>> {
    if PyBytesLike::matches(value) {
        return PyBytesLike::try_from_value_with_interp(interp, value, "", "").map(|b| b.0);
    }
    if let Some(snapshot) = crate::builtin_modules::array::buffer_snapshot(value) {
        return Ok(Cow::Owned(snapshot));
    }
    Err(type_error(format!(
        "a bytes-like object is required, not '{}'",
        value_type_name_str(value)
    )))
}

fn index_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            value_type_name_str(v)
        ))
    })
}

/// `_PyLong_AsInt`.
pub(crate) fn c_int_arg(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = index_of(interp, value)?;
    let n = match index.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        ValueKind::BigInt(n) => n.to_i64(),
        _ => None,
    };
    n.filter(|n| i32::try_from(*n).is_ok())
        .ok_or_else(|| PyError::named("OverflowError", "Python int too large to convert to C int"))
}

/// `PyNumber_AsSsize_t(_PyNumber_Index(value), PyExc_OverflowError)`.
pub(crate) fn ssize_arg(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = index_of(interp, value)?;
    let n = match index.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        ValueKind::BigInt(n) => n.to_i64(),
        _ => None,
    };
    n.ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t",
        )
    })
}

/// The receiver and positional arguments of a C method call, rejecting
/// keywords the way `METH_O` / `METH_NOARGS` do.
fn c_method<'a>(
    args: &'a [ExpandedCallArg],
    qualname: &str,
) -> Result<(&'a Value, Vec<&'a Value>)> {
    let mut positional = args.iter().filter(|a| a.name.is_none()).map(|a| &a.value);
    let Some(this) = positional.next() else {
        return Err(type_error(format!(
            "unbound method {qualname}() needs an argument"
        )));
    };
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{qualname}() takes no keyword arguments"
        )));
    }
    Ok((this, positional.collect()))
}

fn with_compressor<R>(
    this: &Value,
    f: impl FnOnce(&mut CompressorState) -> Result<R>,
) -> Result<R> {
    with_native_state_mut(this, COMPRESSOR_TP_NAME, f)
}

fn with_decompressor<R>(
    this: &Value,
    f: impl FnOnce(&mut DecompressorState) -> Result<R>,
) -> Result<R> {
    with_native_state_mut(this, DECOMPRESSOR_TP_NAME, f)
}

fn readonly_attribute() -> PyError {
    PyError::named("AttributeError", "readonly attribute")
}

/// `object.__reduce_ex__` on a C type without `__getstate__` support
/// (`copy.copy` and every pickle protocol go through it).
fn cannot_pickle(args: &[ExpandedCallArg]) -> PyError {
    let name = args
        .first()
        .map_or_else(String::new, |a| value_type_name_str(&a.value).to_string());
    let tp_name = match name.as_str() {
        "BZ2Compressor" => COMPRESSOR_TP_NAME.to_string(),
        "BZ2Decompressor" => DECOMPRESSOR_TP_NAME.to_string(),
        _ => name,
    };
    type_error(format!("cannot pickle '{tp_name}' object"))
}

/// Give the classes CPython's `tp_name`, no instance `__dict__`, and the
/// C type's `vars()` order.
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    for (name, tp_name, order) in [
        (
            "BZ2Compressor",
            COMPRESSOR_TP_NAME,
            &["compress", "flush", "__doc__", "__module__"][..],
        ),
        (
            "BZ2Decompressor",
            DECOMPRESSOR_TP_NAME,
            &[
                "decompress",
                "eof",
                "unused_data",
                "needs_input",
                "__doc__",
                "__module__",
            ][..],
        ),
    ] {
        let class = module.borrow().get_attr_value(name);
        let Some(ValueKind::PyClass(class)) = class.as_ref().map(Value::kind) else {
            return Err(PyError::runtime(format!("_bz2: missing {name}")));
        };
        let mut class = class.borrow_mut();
        class.error_name = Some(tp_name);
        class.slots = Some(IndexSet::new());
        for key in order {
            if let Some(value) = class.attrs.shift_remove(*key) {
                class.attrs.insert((*key).to_string(), value);
            }
        }
        class.bump_mutation_version();
    }
    Ok(())
}

pyrust_module! {
    class BZ2Compressor {
        constants {
            "__doc__" => Value::string(COMPRESSOR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut positional = args.iter().filter(|a| a.name.is_none()).map(|a| &a.value);
            let Some(this) = positional.next() else {
                return Err(type_error(
                    "descriptor '__init__' of '_bz2.BZ2Compressor' object needs an argument",
                ));
            };
            if args.iter().any(|a| a.name.is_some()) {
                return Err(type_error("BZ2Compressor() takes no keyword arguments"));
            }
            let rest: Vec<&Value> = positional.collect();
            if rest.len() > 1 {
                return Err(type_error(format!(
                    "BZ2Compressor expected at most 1 argument, got {}",
                    rest.len()
                )));
            }
            let level = match rest.first() {
                Some(value) => c_int_arg(_interp, value)?,
                None => 9,
            };
            let state = CompressorState::new(level)?;
            set_native_state(this, state)?;
            Ok(Value::none())
        }

        fn compress(args) -> Result<Value> {
            let (this, rest) = c_method(args, "BZ2Compressor.compress")?;
            if rest.len() != 1 {
                return Err(type_error(format!(
                    "BZ2Compressor.compress() takes exactly one argument ({} given)",
                    rest.len()
                )));
            }
            let data = buffer_arg(_interp, rest[0])?;
            let out = with_compressor(this, |c| c.compress(&data))?;
            Ok(Value::bytes(out))
        }

        fn flush(args) -> Result<Value> {
            let (this, rest) = c_method(args, "BZ2Compressor.flush")?;
            if !rest.is_empty() {
                return Err(type_error(format!(
                    "BZ2Compressor.flush() takes no arguments ({} given)",
                    rest.len()
                )));
            }
            let out = with_compressor(this, CompressorState::flush)?;
            Ok(Value::bytes(out))
        }

        fn __reduce_ex__(args) -> Result<Value> {
            Err(cannot_pickle(args))
        }
    }

    #[native_state(DecompressorState)]
    class BZ2Decompressor {
        constants {
            "__doc__" => Value::string(DECOMPRESSOR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut positional = args.iter().filter(|a| a.name.is_none()).map(|a| &a.value);
            let Some(this) = positional.next() else {
                return Err(type_error(
                    "descriptor '__init__' of '_bz2.BZ2Decompressor' object needs an argument",
                ));
            };
            if positional.next().is_some() {
                return Err(type_error("BZ2Decompressor() takes no positional arguments"));
            }
            if args.iter().any(|a| a.name.is_some()) {
                return Err(type_error("BZ2Decompressor() takes no keyword arguments"));
            }
            set_native_state(this, DecompressorState::new())?;
            Ok(Value::none())
        }

        fn decompress(args) -> Result<Value> {
            let Some(this) = args.first().filter(|a| a.name.is_none()).map(|a| &a.value) else {
                return Err(type_error(
                    "unbound method BZ2Decompressor.decompress() needs an argument",
                ));
            };
            let slots = crate::builtin_modules::json::args::parse_c(
                "decompress",
                &["data", "max_length"],
                1,
                &args[1..],
            )?;
            let data_value = slots[0].clone().unwrap_or_else(Value::none);
            let data = buffer_arg(_interp, &data_value)?;
            let max_length = match &slots[1] {
                Some(value) => ssize_arg(_interp, value)?,
                None => -1,
            };
            let out = with_decompressor(this, |d| d.decompress(&data, max_length))?;
            Ok(Value::bytes(out))
        }

        fn __reduce_ex__(args) -> Result<Value> {
            Err(cannot_pickle(args))
        }

        #[getter]
        fn eof(#[state] st: &DecompressorState) -> Result<Value> {
            Ok(Value::bool_(st.eof))
        }

        #[setter("eof")]
        fn set_eof(#[positional_only] _self_val: PyValueRef<'_>, _value: PyValue) -> Result<Value> {
            Err(readonly_attribute())
        }

        #[getter]
        fn unused_data(#[state] st: &DecompressorState) -> Result<Value> {
            Ok(Value::bytes(st.unused_data.clone()))
        }

        #[setter("unused_data")]
        fn set_unused_data(
            #[positional_only] _self_val: PyValueRef<'_>,
            _value: PyValue,
        ) -> Result<Value> {
            Err(readonly_attribute())
        }

        #[getter]
        fn needs_input(#[state] st: &DecompressorState) -> Result<Value> {
            Ok(Value::bool_(st.needs_input))
        }

        #[setter("needs_input")]
        fn set_needs_input(
            #[positional_only] _self_val: PyValueRef<'_>,
            _value: PyValue,
        ) -> Result<Value> {
            Err(readonly_attribute())
        }
    }
}
