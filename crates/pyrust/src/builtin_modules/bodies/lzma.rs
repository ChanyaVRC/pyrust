// `lzma` module — 100% native Rust port of CPython 3.12.3's `Lib/lzma.py`
// (issues #3224, #3537).
//
// `LZMACompressor`, `LZMADecompressor`, `LZMAError`, the constants and the
// filter-property helpers come from the native `_lzma` module
// (`bodies/_lzma.rs`, over the pure-Rust `lzma-rust2`, no C dependency).
// This body holds the rest of the source: `LZMAFile` (a
// `_compression.BaseStream` whose read side is the `bz2` port's generic
// `BufferedReader` + `DecompressReader` pair), `open`, `compress` and
// `decompress` (multi-stream).  Text-mode `open` wraps the file in the
// hidden `_io.TextIOWrapper` of `bz2/text.rs`, as this runtime's `io` has no
// `TextIOWrapper`.  No Python-source injection.
//
// Reference: CPython 3.12 `Lib/lzma.py`

#[path = "lzma/docs.rs"]
mod docs;
#[path = "lzma/file.rs"]
mod file;
#[path = "lzma/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use self::support::{
    ClassRc, call, call_kw, global, install_state, method, repr_of, str_text, text_wrapper_class,
    truthy, value_error,
};
use crate::builtin_modules::_bz2::buffer_arg;
use crate::builtin_modules::_lzma::{
    DecompressError, FORMAT_AUTO, FORMAT_XZ, lzma_error, new_compressor, new_decompressor,
};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

const SIG_OPEN: Sig = Sig {
    qualname: "open",
    params: &["filename", "mode"],
    defaults: 1,
    kwonly: &[
        "format", "check", "preset", "filters", "encoding", "errors", "newline",
    ],
    var_kw: false,
};
const SIG_COMPRESS: Sig = Sig {
    qualname: "compress",
    params: &["data", "format", "check", "preset", "filters"],
    defaults: 4,
    kwonly: &[],
    var_kw: false,
};
const SIG_DECOMPRESS: Sig = Sig {
    qualname: "decompress",
    params: &["data", "format", "memlimit", "filters"],
    defaults: 3,
    kwonly: &[],
    var_kw: false,
};

/// The docstring of a native `lzma` / `_lzma` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
        .or_else(|| crate::builtin_modules::_lzma::native_doc(registry_key))
}

/// `needle in mode` (`str.__contains__` for a `str` mode, the full protocol
/// otherwise).
fn mode_contains(interp: &mut Interpreter, mode: &Value, needle: &str) -> Result<bool> {
    if let Some(text) = str_text(mode) {
        return Ok(text.contains(needle));
    }
    let result = interp.eval_in(mode.clone(), Value::string(needle))?;
    truthy(interp, &result)
}

/// `io.text_encoding(encoding)`.
fn text_encoding(interp: &mut Interpreter, encoding: Value) -> Result<Value> {
    if !encoding.is_none() {
        return Ok(encoding);
    }
    let sys = interp.load_module("sys")?;
    let flags = interp.get_attr(&sys, "flags")?;
    let utf8 = interp.get_attr(&flags, "utf8_mode")?;
    Ok(Value::string(if truthy(interp, &utf8)? {
        "utf-8"
    } else {
        "locale"
    }))
}

/// `lzma.open(filename, mode="rb", *, format=None, check=-1, preset=None,
/// filters=None, encoding=None, errors=None, newline=None)`.
fn open_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_OPEN, args)?;
    let filename = b.take_or_none(0);
    let mode = b.take_or(1, || Value::string("rb"));
    let format = b.take_or_none(2);
    let check = b.take_or(3, || Value::int(-1));
    let preset = b.take_or_none(4);
    let filters = b.take_or_none(5);
    let encoding = b.take_or_none(6);
    let errors = b.take_or_none(7);
    let newline = b.take_or_none(8);

    let text_mode = mode_contains(interp, &mode, "t")?;
    if text_mode {
        if mode_contains(interp, &mode, "b")? {
            let shown = repr_of(interp, &mode)?;
            return Err(value_error(format!("Invalid mode: {shown}")));
        }
    } else {
        for (value, name) in [
            (&encoding, "encoding"),
            (&errors, "errors"),
            (&newline, "newline"),
        ] {
            if !value.is_none() {
                return Err(value_error(format!(
                    "Argument '{name}' not supported in binary mode"
                )));
            }
        }
    }

    let lz_mode = match str_text(&mode) {
        Some(text) => Value::string(text.replace('t', "")),
        None => method(
            interp,
            &mode,
            "replace",
            &[Value::string("t"), Value::string("")],
        )?,
    };
    let class = global("LZMAFile")?;
    let binary_file = call_kw(
        interp,
        class,
        &[filename, lz_mode],
        &[
            ("format", format),
            ("check", check),
            ("preset", preset),
            ("filters", filters),
        ],
    )?;

    if text_mode {
        let encoding = text_encoding(interp, encoding)?;
        let wrapper = Value::py_class(text_wrapper_class(interp)?);
        return call(interp, wrapper, &[binary_file, encoding, errors, newline]);
    }
    Ok(binary_file)
}

/// `lzma.compress(data, format=FORMAT_XZ, check=-1, preset=None,
/// filters=None)`.
fn compress_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_COMPRESS, args)?;
    let data = b.take_or_none(0);
    let format = b.take_or(1, || Value::int(FORMAT_XZ));
    let check = b.take_or(2, || Value::int(-1));
    let preset = b.take_or_none(3);
    let filters = b.take_or_none(4);
    let mut comp = new_compressor(
        interp,
        Some(&format),
        Some(&check),
        Some(&preset),
        Some(&filters),
    )?;
    let data = buffer_arg(interp, &data)?;
    let mut out = comp.compress(&data)?;
    out.extend(comp.flush()?);
    Ok(Value::bytes(out))
}

/// `lzma.decompress(data, format=FORMAT_AUTO, memlimit=None, filters=None)`:
/// every concatenated stream, trailing data that is not a stream ignored.
fn decompress_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_DECOMPRESS, args)?;
    let data = b.take_or_none(0);
    let format = b.take_or(1, || Value::int(FORMAT_AUTO));
    let memlimit = b.take_or_none(2);
    let filters = b.take_or_none(3);
    let mut decomp = new_decompressor(interp, Some(&format), Some(&memlimit), Some(&filters))?;
    let mut input = buffer_arg(interp, &data)?.into_owned();
    let mut results: Vec<u8> = Vec::new();
    let mut streams = 0usize;
    loop {
        if streams > 0 {
            decomp = decomp.restart()?;
        }
        match decomp.decompress(&input, -1) {
            Ok(res) => results.extend(res),
            // Leftover data is not a valid LZMA/XZ stream; ignore it.
            Err(DecompressError::Lzma(_)) if streams > 0 => break,
            // Error on the first iteration; bail out.
            Err(err) => return Err(err.into()),
        }
        streams += 1;
        if !decomp.eof() {
            return Err(lzma_error(
                "Compressed data ended before the end-of-stream marker was reached",
            ));
        }
        input = decomp.unused_data().to_vec();
        if input.is_empty() {
            break;
        }
    }
    Ok(Value::bytes(results))
}

/// `vars(lzma)` in the source's definition order (after the import-system
/// dunders): `__all__`, the imports, `from _lzma import *` in `_lzma`'s
/// order, then the module's own definitions.
const NAMESPACE_ORDER: &[&str] = &[
    "__doc__",
    "__all__",
    "builtins",
    "io",
    "os",
    "is_check_supported",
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
    "_encode_filter_properties",
    "_decode_filter_properties",
    "_compression",
    "_MODE_CLOSED",
    "_MODE_READ",
    "_MODE_WRITE",
    "LZMAFile",
    "open",
    "compress",
    "decompress",
];

/// `__all__` of `Lib/lzma.py`.
const ALL: &[&str] = &[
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
    "FILTER_POWERPC",
    "FILTER_SPARC",
    "FORMAT_AUTO",
    "FORMAT_XZ",
    "FORMAT_ALONE",
    "FORMAT_RAW",
    "MF_HC3",
    "MF_HC4",
    "MF_BT2",
    "MF_BT3",
    "MF_BT4",
    "MODE_FAST",
    "MODE_NORMAL",
    "PRESET_DEFAULT",
    "PRESET_EXTREME",
    "LZMACompressor",
    "LZMADecompressor",
    "LZMAFile",
    "LZMAError",
    "open",
    "compress",
    "decompress",
    "is_check_supported",
];

fn class_of(value: Option<Value>, what: &str) -> Result<ClassRc> {
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("lzma: missing {what}"))),
    }
}

/// Wire the module the way `Lib/lzma.py`'s imports do: bind `builtins` /
/// `io` / `os` / `_compression`, re-export `_lzma` (`from _lzma import *`
/// plus the two filter-property helpers), and base `LZMAFile` on
/// `_compression.BaseStream`.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let builtins = interp.load_module("builtins")?;
    let io = interp.load_module("io")?;
    let os = interp.load_module("os")?;
    let c_module = interp.load_module("_lzma")?;
    let compression = interp.load_module("_compression")?;
    let base_stream = class_of(
        Some(interp.get_attr(&compression, "BaseStream")?),
        "_compression.BaseStream",
    )?;
    let lzmafile = class_of(module.borrow().get_attr_value("LZMAFile"), "LZMAFile")?;
    link_class_bases(&lzmafile, vec![base_stream]);
    lzmafile.borrow_mut().bump_mutation_version();

    let ValueKind::PyModule(c_module) = c_module.kind() else {
        return Err(PyError::runtime("lzma: _lzma is not a module".into()));
    };
    let exported: Vec<(String, Value)> = c_module
        .borrow()
        .attrs
        .iter()
        .filter(|(name, _)| {
            !name.starts_with('_')
                || *name == "_encode_filter_properties"
                || *name == "_decode_filter_properties"
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();

    {
        let all = Value::list(ALL.iter().copied().map(Value::string).collect());
        let mut m = module.borrow_mut();
        m.insert_attr("__all__".to_string(), all);
        m.insert_attr("builtins".to_string(), builtins);
        m.insert_attr("io".to_string(), io);
        m.insert_attr("os".to_string(), os);
        for (name, value) in exported {
            m.insert_attr(name, value);
        }
        m.insert_attr("_compression".to_string(), compression);
        m.insert_attr("_MODE_CLOSED".to_string(), Value::int(file::MODE_CLOSED));
        m.insert_attr("_MODE_READ".to_string(), Value::int(file::MODE_READ));
        m.insert_attr("_MODE_WRITE".to_string(), Value::int(file::MODE_WRITE));
        for name in NAMESPACE_ORDER {
            if let Some(value) = m.attrs.shift_remove(*name) {
                m.attrs.insert((*name).to_string(), value);
            }
        }
    }

    install_state(Rc::clone(module));
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
    }

    fn open(args) -> Result<Value> {
        open_impl(_interp, args)
    }

    fn compress(args) -> Result<Value> {
        compress_impl(_interp, args)
    }

    fn decompress(args) -> Result<Value> {
        decompress_impl(_interp, args)
    }

    class LZMAFile {
        constants {
            "__doc__" => Value::string(docs::LZMAFILE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            file::init(_interp, args)
        }

        fn close(args) -> Result<Value> {
            file::close(_interp, args)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            file::closed(self_val.0)
        }

        fn fileno(args) -> Result<Value> {
            file::fileno(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            file::seekable(_interp, args)
        }

        fn readable(args) -> Result<Value> {
            file::readable(args)
        }

        fn writable(args) -> Result<Value> {
            file::writable(args)
        }

        fn peek(args) -> Result<Value> {
            file::peek(_interp, args)
        }

        fn read(args) -> Result<Value> {
            file::read(_interp, args)
        }

        fn read1(args) -> Result<Value> {
            file::read1(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            file::readline(_interp, args)
        }

        fn write(args) -> Result<Value> {
            file::write(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            file::seek(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            file::tell(args)
        }

        fn readlines(args) -> Result<Value> {
            file::readlines(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            file::writelines(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            file::readinto(_interp, args)
        }

        fn readinto1(args) -> Result<Value> {
            file::readinto1(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            file::enter(args)
        }

        fn __exit__(args) -> Result<Value> {
            file::exit(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            file::iter(args)
        }

        fn __next__(args) -> Result<Value> {
            file::next(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            file::flush(args)
        }

        fn isatty(args) -> Result<Value> {
            file::isatty(args)
        }

        fn truncate(args) -> Result<Value> {
            file::truncate(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            file::detach(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            file::del(_interp, args)
        }
    }
}
