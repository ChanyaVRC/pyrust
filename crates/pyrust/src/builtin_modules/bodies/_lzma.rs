// `_lzma` module — 100% native Rust port of CPython 3.12.3's
// `Modules/_lzmamodule.c` (issue #3537).
//
// `LZMACompressor` / `LZMADecompressor` drive the pure-Rust `lzma-rust2`
// encoders and sans-I/O decoders (no C dependency) with the C module's
// loops: the argument checks run in CPython's order, filter chains go through
// liblzma's validation (`_lzma/filters.rs`) so invalid options fail with the
// same `LZMAError` messages, and the decompressor keeps CPython's unconsumed
// input buffer and its `needs_input` / `eof` / `unused_data` / `check`
// bookkeeping (`_lzma/decompressor.rs`).  `lzma` re-exports everything, like
// `Lib/lzma.py`'s `from _lzma import *`.
//
// Known gaps against liblzma: the streaming decoders run at most one
// delta/BCJ filter before LZMA1/LZMA2, `.xz` streams with an unsupported
// (but valid) check ID fail instead of being decoded unchecked, and the
// compressed bytes differ from liblzma's (any conforming decoder reads them).
//
// Reference: CPython 3.12 `Modules/_lzmamodule.c`

#[path = "_lzma/compressor.rs"]
mod compressor;
#[path = "_lzma/decompressor.rs"]
mod decompressor;
#[path = "_lzma/docs.rs"]
mod docs;
#[path = "_lzma/filters.rs"]
pub(crate) mod filters;

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexSet;
use pyrust_derive::pyrust_module;

pub(crate) use self::compressor::CompressorState;
pub(crate) use self::decompressor::{DecoderConfig, DecompressError, DecompressorState};
use self::filters::{
    FILTER_ARM, FILTER_ARMTHUMB, FILTER_DELTA, FILTER_IA64, FILTER_LZMA1, FILTER_LZMA2,
    FILTER_POWERPC, FILTER_SPARC, FILTER_X86, MF_BT2, MF_BT3, MF_BT4, MF_HC3, MF_HC4, MODE_FAST,
    MODE_NORMAL, PRESET_DEFAULT, PRESET_EXTREME,
};
use crate::builtin_modules::_bz2::{buffer_arg, c_int_arg, ssize_arg};
use crate::builtin_modules::bz2::support::{ClassRc, index_of, int_i64, type_error, value_error};
use crate::builtin_modules::json::args::parse_c;
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{PyModule, Value, ValueKind};

pub(crate) const FORMAT_AUTO: i64 = 0;
pub(crate) const FORMAT_XZ: i64 = 1;
pub(crate) const FORMAT_ALONE: i64 = 2;
pub(crate) const FORMAT_RAW: i64 = 3;

pub(crate) const CHECK_NONE: i64 = 0;
pub(crate) const CHECK_CRC32: i64 = 1;
pub(crate) const CHECK_CRC64: i64 = 4;
pub(crate) const CHECK_SHA256: i64 = 10;
pub(crate) const CHECK_ID_MAX: i64 = 15;
pub(crate) const CHECK_UNKNOWN: i64 = 16;

const COMPRESSOR_TP_NAME: &str = "_lzma.LZMACompressor";
const DECOMPRESSOR_TP_NAME: &str = "_lzma.LZMADecompressor";

/// The docstring of a native `_lzma` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

// ── Errors ───────────────────────────────────────────────────────────────────

/// The `lzma_ret` failures `catch_lzma_error` turns into `LZMAError`s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LzmaRet {
    UnsupportedCheck,
    MemlimitError,
    FormatError,
    OptionsError,
    DataError,
    ProgError,
}

impl LzmaRet {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::UnsupportedCheck => "Unsupported integrity check",
            Self::MemlimitError => "Memory usage limit exceeded",
            Self::FormatError => "Input format not supported by decoder",
            Self::OptionsError => "Invalid or unsupported options",
            Self::DataError => "Corrupt input data",
            Self::ProgError => "Internal error",
        }
    }
}

// Per-interpreter state (`gil_local!`):
// (a) Why: the compressor and decompressor cores raise `LZMAError` without
//     reaching the module, so its class is kept here.
// (b) Each interpreter (GIL context) has its own slot.  The first module
//     generation's class wins: a re-import of `_lzma` is re-pointed at it, so
//     `except lzma.LZMAError` keeps matching what every generation raises.
pyrust_core::gil_local! {
    static ERROR_CLASS: RefCell<Option<ClassRc>> = const { RefCell::new(None) };
}

/// `PyErr_SetString(state->error, msg)`.
pub(crate) fn lzma_error(msg: impl Into<String>) -> PyError {
    let msg = msg.into();
    match ERROR_CLASS.with(|slot| slot.borrow().clone()) {
        Some(class) => PyError::raised(crate::interpreter::instantiate_exception(
            class,
            vec![Value::string(msg)],
        )),
        None => PyError::runtime(msg),
    }
}

// ── Argument conversion ──────────────────────────────────────────────────────

/// `PyArg_Parse` `"i"`: `PyLong_AsLong` (through `__index__`), then the C
/// `int` range check.
fn c_int_i(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = index_of(interp, value)?;
    let too_large = || PyError::named("OverflowError", "Python int too large to convert to C long");
    let n = int_i64(&index).ok_or_else(too_large)?;
    if cfg!(windows) && i32::try_from(n).is_err() {
        // `long` is 32 bits wide on Windows.
        return Err(too_large());
    }
    if n > i64::from(i32::MAX) {
        return Err(PyError::named(
            "OverflowError",
            "signed integer is greater than maximum",
        ));
    }
    if n < i64::from(i32::MIN) {
        return Err(PyError::named(
            "OverflowError",
            "signed integer is less than minimum",
        ));
    }
    Ok(n)
}

/// The receiver and positional arguments of a `METH_O` / `METH_NOARGS`
/// method, rejecting keywords the way they do.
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

/// The positional arguments of a module-level `METH_O` / `METH_FASTCALL`
/// function without keywords.
fn c_function<'a>(args: &'a [ExpandedCallArg], qualname: &str) -> Result<Vec<&'a Value>> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "{qualname}() takes no keyword arguments"
        )));
    }
    Ok(args.iter().map(|a| &a.value).collect())
}

/// The one argument of a `METH_O` function.
fn single_arg<'a>(args: &'a [ExpandedCallArg], qualname: &str) -> Result<&'a Value> {
    let positional = c_function(args, qualname)?;
    match positional.as_slice() {
        [value] => Ok(value),
        _ => Err(type_error(format!(
            "{qualname}() takes exactly one argument ({} given)",
            positional.len()
        ))),
    }
}

/// `object.__reduce_ex__` on a C type without pickle support.
fn cannot_pickle(args: &[ExpandedCallArg]) -> PyError {
    let name = args
        .first()
        .map_or_else(String::new, |a| value_type_name_str(&a.value).to_string());
    let tp_name = match name.as_str() {
        "LZMACompressor" => COMPRESSOR_TP_NAME.to_string(),
        "LZMADecompressor" => DECOMPRESSOR_TP_NAME.to_string(),
        _ => name,
    };
    type_error(format!("cannot pickle '{tp_name}' object"))
}

fn readonly_attribute() -> PyError {
    PyError::named("AttributeError", "readonly attribute")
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

/// `Compressor_new(format=FORMAT_XZ, check=-1, preset=None, filters=None)`.
pub(crate) fn new_compressor(
    interp: &mut Interpreter,
    format: Option<&Value>,
    check: Option<&Value>,
    preset: Option<&Value>,
    filters: Option<&Value>,
) -> Result<CompressorState> {
    let format = format.map_or(Ok(FORMAT_XZ), |v| c_int_i(interp, v))?;
    let check = check.map_or(Ok(-1), |v| c_int_i(interp, v))?;
    let preset = preset.filter(|v| !v.is_none());
    let filters = filters.filter(|v| !v.is_none());
    if format != FORMAT_XZ && check != -1 && check != CHECK_NONE {
        return Err(value_error(
            "Integrity checks are only supported by FORMAT_XZ",
        ));
    }
    if preset.is_some() && filters.is_some() {
        return Err(value_error("Cannot specify both preset and filter chain"));
    }
    let preset = preset.map(filters::uint32).transpose()?;
    // The filter chain is parsed by the format's initialiser.
    let chain = match filters {
        Some(specs) if matches!(format, FORMAT_XZ | FORMAT_ALONE | FORMAT_RAW) => {
            Some(filters::parse_chain(interp, specs)?)
        }
        _ => None,
    };
    CompressorState::new(format, check, preset, chain)
}

/// `_lzma_LZMADecompressor_impl(format=FORMAT_AUTO, memlimit=None,
/// filters=None)`.
pub(crate) fn new_decompressor(
    interp: &mut Interpreter,
    format: Option<&Value>,
    memlimit: Option<&Value>,
    filters: Option<&Value>,
) -> Result<DecompressorState> {
    let format = format.map_or(Ok(FORMAT_AUTO), |v| c_int_arg(interp, v))?;
    let memlimit = memlimit.filter(|v| !v.is_none());
    let filters = filters.filter(|v| !v.is_none());
    if memlimit.is_some() && format == FORMAT_RAW {
        return Err(value_error("Cannot specify memory limit with FORMAT_RAW"));
    }
    if format == FORMAT_RAW && filters.is_none() {
        return Err(value_error("Must specify filters for FORMAT_RAW"));
    } else if format != FORMAT_RAW && filters.is_some() {
        return Err(value_error("Cannot specify filters except with FORMAT_RAW"));
    }
    let memlimit = memlimit.map(filters::ulonglong).transpose()?;
    let filters = match filters {
        Some(specs) => Some(filters::parse_chain(interp, specs)?),
        None => None,
    };
    DecompressorState::new(DecoderConfig {
        format,
        memlimit,
        filters,
    })
}

/// Give the classes CPython's `tp_name`, no instance `__dict__`, no
/// subclasses, and the C type's `vars()` order; share `LZMAError` across
/// module generations.
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    for (name, tp_name, order) in [
        (
            "LZMACompressor",
            COMPRESSOR_TP_NAME,
            &["compress", "flush", "__doc__", "__module__"][..],
        ),
        (
            "LZMADecompressor",
            DECOMPRESSOR_TP_NAME,
            &[
                "decompress",
                "check",
                "eof",
                "needs_input",
                "unused_data",
                "__doc__",
                "__module__",
            ][..],
        ),
    ] {
        let class = module.borrow().get_attr_value(name);
        let Some(ValueKind::PyClass(class)) = class.as_ref().map(Value::kind) else {
            return Err(PyError::runtime(format!("_lzma: missing {name}")));
        };
        let mut class = class.borrow_mut();
        class.error_name = Some(tp_name);
        // The C types lack `Py_TPFLAGS_BASETYPE`.
        class.non_subclassable_name = Some(tp_name);
        class.slots = Some(IndexSet::new());
        for key in order {
            if let Some(value) = class.attrs.shift_remove(*key) {
                class.attrs.insert((*key).to_string(), value);
            }
        }
        class.bump_mutation_version();
    }

    let error = module.borrow().get_attr_value("LZMAError");
    let Some(ValueKind::PyClass(error)) = error.as_ref().map(Value::kind) else {
        return Err(PyError::runtime("_lzma: missing LZMAError".into()));
    };
    let shared = ERROR_CLASS.with(|slot| {
        let mut slot = slot.borrow_mut();
        Rc::clone(slot.get_or_insert_with(|| Rc::clone(error)))
    });
    {
        let mut class = shared.borrow_mut();
        class.error_name = Some("_lzma.LZMAError");
        class
            .attrs
            .insert("__doc__".to_string(), Value::string(docs::ERROR_DOC));
    }

    let mut m = module.borrow_mut();
    m.insert_attr("LZMAError".to_string(), Value::py_class(shared));
    // `vars(_lzma)` after the import-system dunders: the functions, the
    // constants, then the exception and the classes.
    for name in [
        "__doc__",
        "is_check_supported",
        "_encode_filter_properties",
        "_decode_filter_properties",
        "FORMAT_AUTO",
        "FORMAT_XZ",
        "FORMAT_ALONE",
        "FORMAT_RAW",
        "CHECK_NONE",
        "CHECK_CRC32",
        "CHECK_CRC64",
        "CHECK_SHA256",
        "CHECK_ID_MAX",
        "CHECK_UNKNOWN",
        "FILTER_LZMA1",
        "FILTER_LZMA2",
        "FILTER_DELTA",
        "FILTER_X86",
        "FILTER_IA64",
        "FILTER_ARM",
        "FILTER_ARMTHUMB",
        "FILTER_SPARC",
        "FILTER_POWERPC",
        "MF_HC3",
        "MF_HC4",
        "MF_BT2",
        "MF_BT3",
        "MF_BT4",
        "MODE_FAST",
        "MODE_NORMAL",
        "PRESET_DEFAULT",
        "PRESET_EXTREME",
        "LZMAError",
        "LZMACompressor",
        "LZMADecompressor",
    ] {
        if let Some(value) = m.attrs.shift_remove(name) {
            m.attrs.insert(name.to_string(), value);
        }
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::none(),
        "FORMAT_AUTO" => Value::int(FORMAT_AUTO),
        "FORMAT_XZ" => Value::int(FORMAT_XZ),
        "FORMAT_ALONE" => Value::int(FORMAT_ALONE),
        "FORMAT_RAW" => Value::int(FORMAT_RAW),
        "CHECK_NONE" => Value::int(CHECK_NONE),
        "CHECK_CRC32" => Value::int(CHECK_CRC32),
        "CHECK_CRC64" => Value::int(CHECK_CRC64),
        "CHECK_SHA256" => Value::int(CHECK_SHA256),
        "CHECK_ID_MAX" => Value::int(CHECK_ID_MAX),
        "CHECK_UNKNOWN" => Value::int(CHECK_UNKNOWN),
        "FILTER_LZMA1" => Value::int(FILTER_LZMA1 as i64),
        "FILTER_LZMA2" => Value::int(FILTER_LZMA2 as i64),
        "FILTER_DELTA" => Value::int(FILTER_DELTA as i64),
        "FILTER_X86" => Value::int(FILTER_X86 as i64),
        "FILTER_IA64" => Value::int(FILTER_IA64 as i64),
        "FILTER_ARM" => Value::int(FILTER_ARM as i64),
        "FILTER_ARMTHUMB" => Value::int(FILTER_ARMTHUMB as i64),
        "FILTER_SPARC" => Value::int(FILTER_SPARC as i64),
        "FILTER_POWERPC" => Value::int(FILTER_POWERPC as i64),
        "MF_HC3" => Value::int(i64::from(MF_HC3)),
        "MF_HC4" => Value::int(i64::from(MF_HC4)),
        "MF_BT2" => Value::int(i64::from(MF_BT2)),
        "MF_BT3" => Value::int(i64::from(MF_BT3)),
        "MF_BT4" => Value::int(i64::from(MF_BT4)),
        "MODE_FAST" => Value::int(i64::from(MODE_FAST)),
        "MODE_NORMAL" => Value::int(i64::from(MODE_NORMAL)),
        "PRESET_DEFAULT" => Value::int(i64::from(PRESET_DEFAULT)),
        "PRESET_EXTREME" => Value::int(i64::from(PRESET_EXTREME)),
    }

    exception LZMAError;

    fn is_check_supported(args) -> Result<Value> {
        let check_id = single_arg(args, "_lzma.is_check_supported")?;
        let check_id = c_int_arg(_interp, check_id)?;
        Ok(Value::bool_(matches!(
            check_id,
            CHECK_NONE | CHECK_CRC32 | CHECK_CRC64 | CHECK_SHA256
        )))
    }

    fn _encode_filter_properties(args) -> Result<Value> {
        let spec = single_arg(args, "_lzma._encode_filter_properties")?;
        let filter = filters::parse_filter(_interp, spec)?;
        let props = filters::encode_properties(&filter).map_err(|code| lzma_error(code.message()))?;
        Ok(Value::bytes(props))
    }

    fn _decode_filter_properties(args) -> Result<Value> {
        let positional = c_function(args, "_lzma._decode_filter_properties")?;
        let [filter_id, encoded_props] = positional.as_slice() else {
            return Err(type_error(format!(
                "_decode_filter_properties expected 2 arguments, got {}",
                positional.len()
            )));
        };
        let filter_id = filters::ulonglong(filter_id)?;
        let props = buffer_arg(_interp, encoded_props)?;
        filters::decode_properties(filter_id, &props).map_err(|code| lzma_error(code.message()))
    }

    class LZMACompressor {
        constants {
            "__doc__" => Value::string(docs::COMPRESSOR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let Some(this) = args.first().filter(|a| a.name.is_none()).map(|a| &a.value) else {
                return Err(type_error(
                    "descriptor '__init__' of '_lzma.LZMACompressor' object needs an argument",
                ));
            };
            let slots = parse_c(
                "LZMACompressor",
                &["format", "check", "preset", "filters"],
                0,
                &args[1..],
            )?;
            let state = new_compressor(
                _interp,
                slots[0].as_ref(),
                slots[1].as_ref(),
                slots[2].as_ref(),
                slots[3].as_ref(),
            )?;
            set_native_state(this, state)?;
            Ok(Value::none())
        }

        fn compress(args) -> Result<Value> {
            let (this, rest) = c_method(args, "LZMACompressor.compress")?;
            if rest.len() != 1 {
                return Err(type_error(format!(
                    "LZMACompressor.compress() takes exactly one argument ({} given)",
                    rest.len()
                )));
            }
            let data = buffer_arg(_interp, rest[0])?;
            let out = with_compressor(this, |c| c.compress(&data))?;
            Ok(Value::bytes(out))
        }

        fn flush(args) -> Result<Value> {
            let (this, rest) = c_method(args, "LZMACompressor.flush")?;
            if !rest.is_empty() {
                return Err(type_error(format!(
                    "LZMACompressor.flush() takes no arguments ({} given)",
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
    class LZMADecompressor {
        constants {
            "__doc__" => Value::string(docs::DECOMPRESSOR_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let Some(this) = args.first().filter(|a| a.name.is_none()).map(|a| &a.value) else {
                return Err(type_error(
                    "descriptor '__init__' of '_lzma.LZMADecompressor' object needs an argument",
                ));
            };
            let slots = parse_c(
                "LZMADecompressor",
                &["format", "memlimit", "filters"],
                0,
                &args[1..],
            )?;
            let state = new_decompressor(
                _interp,
                slots[0].as_ref(),
                slots[1].as_ref(),
                slots[2].as_ref(),
            )?;
            set_native_state(this, state)?;
            Ok(Value::none())
        }

        fn decompress(args) -> Result<Value> {
            let Some(this) = args.first().filter(|a| a.name.is_none()).map(|a| &a.value) else {
                return Err(type_error(
                    "unbound method LZMADecompressor.decompress() needs an argument",
                ));
            };
            let slots = parse_c("decompress", &["data", "max_length"], 1, &args[1..])?;
            let data_value = slots[0].clone().unwrap_or_else(Value::none);
            let data = buffer_arg(_interp, &data_value)?;
            let max_length = match &slots[1] {
                Some(value) => ssize_arg(_interp, value)?,
                None => -1,
            };
            let out = with_decompressor(this, |d| {
                d.decompress(&data, max_length).map_err(PyError::from)
            })?;
            Ok(Value::bytes(out))
        }

        fn __reduce_ex__(args) -> Result<Value> {
            Err(cannot_pickle(args))
        }

        #[getter]
        fn check(#[state] st: &DecompressorState) -> Result<Value> {
            Ok(Value::int(st.check()))
        }

        #[setter("check")]
        fn set_check(#[positional_only] _self_val: PyValueRef<'_>, _value: PyValue) -> Result<Value> {
            Err(readonly_attribute())
        }

        #[getter]
        fn eof(#[state] st: &DecompressorState) -> Result<Value> {
            Ok(Value::bool_(st.eof()))
        }

        #[setter("eof")]
        fn set_eof(#[positional_only] _self_val: PyValueRef<'_>, _value: PyValue) -> Result<Value> {
            Err(readonly_attribute())
        }

        #[getter]
        fn needs_input(#[state] st: &DecompressorState) -> Result<Value> {
            Ok(Value::bool_(st.needs_input()))
        }

        #[setter("needs_input")]
        fn set_needs_input(
            #[positional_only] _self_val: PyValueRef<'_>,
            _value: PyValue,
        ) -> Result<Value> {
            Err(readonly_attribute())
        }

        #[getter]
        fn unused_data(#[state] st: &DecompressorState) -> Result<Value> {
            Ok(Value::bytes(st.unused_data().to_vec()))
        }

        #[setter("unused_data")]
        fn set_unused_data(
            #[positional_only] _self_val: PyValueRef<'_>,
            _value: PyValue,
        ) -> Result<Value> {
            Err(readonly_attribute())
        }
    }
}
