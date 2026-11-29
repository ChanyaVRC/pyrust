// `bz2` module — 100% native Rust port of CPython 3.12.3's `Lib/bz2.py`
// (issues #3224, #3499).
//
// `BZ2Compressor` / `BZ2Decompressor` come from the native `_bz2` module
// (`bodies/_bz2.rs`, over the pure-Rust `bzip2` / `libbz2-rs-sys` port, no C
// dependency).  This body holds the rest of the source: `BZ2File` (a
// `_compression.BaseStream` whose read side is the `BufferedReader` +
// `DecompressReader` pair in `bz2/reader.rs`), `open`, `compress` and
// `decompress` (multi-stream).  Text-mode `open` wraps the file in the
// hidden `_io.TextIOWrapper` of `bz2/text.rs`, as this runtime's `io` has no
// `TextIOWrapper`.  No Python-source injection.
//
// Reference: CPython 3.12 `Lib/bz2.py`

#[path = "bz2/docs.rs"]
mod docs;
#[path = "bz2/file.rs"]
mod file;
#[path = "bz2/reader.rs"]
pub(crate) mod reader;
#[path = "bz2/support.rs"]
pub(crate) mod support;
#[path = "bz2/text.rs"]
mod text;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use self::support::{
    ClassRc, State, call, call_kw, global, install_state, method, repr_of, str_text,
    text_wrapper_class, truthy, value_error,
};
use crate::builtin_modules::_bz2::{
    CompressorState, DecompressError, DecompressorState, buffer_arg, c_int_arg,
};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

const SIG_OPEN: Sig = Sig {
    qualname: "open",
    params: &[
        "filename",
        "mode",
        "compresslevel",
        "encoding",
        "errors",
        "newline",
    ],
    defaults: 5,
    kwonly: &[],
    var_kw: false,
};
const SIG_COMPRESS: Sig = Sig {
    qualname: "compress",
    params: &["data", "compresslevel"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};
const SIG_DECOMPRESS: Sig = Sig {
    qualname: "decompress",
    params: &["data"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

/// The docstring of a native `bz2` / `_bz2` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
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

/// `bz2.open(filename, mode="rb", compresslevel=9, encoding=None,
/// errors=None, newline=None)`.
fn open_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_OPEN, args)?;
    let filename = b.take_or_none(0);
    let mode = b.take_or(1, || Value::string("rb"));
    let compresslevel = b.take_or(2, || Value::int(9));
    let encoding = b.take_or_none(3);
    let errors = b.take_or_none(4);
    let newline = b.take_or_none(5);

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

    let bz_mode = match str_text(&mode) {
        Some(text) => Value::string(text.replace('t', "")),
        None => method(
            interp,
            &mode,
            "replace",
            &[Value::string("t"), Value::string("")],
        )?,
    };
    let class = global("BZ2File")?;
    let binary_file = call_kw(
        interp,
        class,
        &[filename, bz_mode],
        &[("compresslevel", compresslevel)],
    )?;

    if text_mode {
        let encoding = text_encoding(interp, encoding)?;
        let wrapper = Value::py_class(text_wrapper_class()?);
        return call(interp, wrapper, &[binary_file, encoding, errors, newline]);
    }
    Ok(binary_file)
}

/// `bz2.compress(data, compresslevel=9)`.
fn compress_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_COMPRESS, args)?;
    let data = b.take_or_none(0);
    let compresslevel = b.take_or(1, || Value::int(9));
    let level = c_int_arg(interp, &compresslevel)?;
    let mut comp = CompressorState::new(level)?;
    let data = buffer_arg(interp, &data)?;
    let mut out = comp.compress(&data)?;
    out.extend(comp.flush()?);
    Ok(Value::bytes(out))
}

/// `bz2.decompress(data)`: every concatenated stream, trailing garbage after
/// a complete stream ignored.
fn decompress_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_DECOMPRESS, args)?;
    let data = b.take_or_none(0);
    if !truthy(interp, &data)? {
        return Ok(Value::bytes(Vec::new()));
    }
    let mut input = buffer_arg(interp, &data)?.into_owned();
    let mut results: Vec<u8> = Vec::new();
    let mut streams = 0usize;
    while !input.is_empty() {
        let mut decomp = DecompressorState::new();
        match decomp.try_decompress(&input, -1) {
            Ok(res) => results.extend(res),
            // Leftover data is not a valid bzip2 stream; ignore it.
            Err(DecompressError::Invalid) if streams > 0 => break,
            // Error on the first iteration; bail out.
            Err(err) => return Err(err.into()),
        }
        streams += 1;
        if !decomp.eof() {
            return Err(value_error(
                "Compressed data ended before the end-of-stream marker was reached",
            ));
        }
        input = decomp.unused_data().to_vec();
    }
    Ok(Value::bytes(results))
}

/// `vars(bz2)` in the source's definition order (after the import-system
/// dunders).
const NAMESPACE_ORDER: &[&str] = &[
    "__doc__",
    "__all__",
    "__author__",
    "_builtin_open",
    "io",
    "os",
    "_compression",
    "BZ2Compressor",
    "BZ2Decompressor",
    "_MODE_CLOSED",
    "_MODE_READ",
    "_MODE_WRITE",
    "BZ2File",
    "open",
    "compress",
    "decompress",
];

fn class_of(value: Option<Value>, what: &str) -> Result<ClassRc> {
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("bz2: missing {what}"))),
    }
}

/// Remove the hidden text wrapper class from `module`'s namespace and make it
/// the `_io.TextIOWrapper` it stands in for: an `io.TextIOBase` subclass that
/// reports `_io` as its module.
fn take_text_wrapper(interp: &mut Interpreter, module: &Rc<RefCell<PyModule>>) -> Result<ClassRc> {
    let io = interp.load_module("io")?;
    let text_io_base = class_of(Some(interp.get_attr(&io, "TextIOBase")?), "io.TextIOBase")?;
    let text_wrapper = {
        let mut m = module.borrow_mut();
        let value = m.attrs.shift_remove("TextIOWrapper");
        class_of(value, "TextIOWrapper")?
    };
    link_class_bases(&text_wrapper, vec![text_io_base]);
    {
        let mut class = text_wrapper.borrow_mut();
        class
            .attrs
            .insert("__module__".to_string(), Value::string("_io"));
        class.error_name = Some("_io.TextIOWrapper");
        class.bump_mutation_version();
    }
    Ok(text_wrapper)
}

/// The `_io.TextIOWrapper` port of `bz2/text.rs` for other native modules:
/// `tempfile.SpooledTemporaryFile` keeps its text in
/// `TextIOWrapper(BytesIO())` exactly as CPython does, and this runtime's `io`
/// has no `TextIOWrapper` of its own.  The class comes from a detached `bz2`
/// namespace (`module()` builds one without importing it), so `bz2` is
/// neither imported nor rewired; each call builds a fresh class, which the
/// caller caches.
pub(crate) fn detached_text_io_wrapper_class(
    interp: &mut Interpreter,
) -> Result<Rc<RefCell<crate::value::PyClass>>> {
    let namespace = module();
    let ValueKind::PyModule(namespace) = namespace.kind() else {
        return Err(PyError::runtime("bz2: module() is not a module".into()));
    };
    take_text_wrapper(interp, namespace)
}

/// Wire the module the way `Lib/bz2.py`'s imports do: re-export the `_bz2`
/// classes, bind `_builtin_open` / `io` / `os` / `_compression`, base
/// `BZ2File` on `_compression.BaseStream`, and hide the text wrapper class.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let builtins = interp.load_module("builtins")?;
    let builtin_open = interp.get_attr(&builtins, "open")?;
    let io = interp.load_module("io")?;
    let os = interp.load_module("os")?;
    let compression = interp.load_module("_compression")?;
    let c_module = interp.load_module("_bz2")?;
    let compressor = interp.get_attr(&c_module, "BZ2Compressor")?;
    let decompressor = interp.get_attr(&c_module, "BZ2Decompressor")?;
    let base_stream = class_of(
        Some(interp.get_attr(&compression, "BaseStream")?),
        "_compression.BaseStream",
    )?;
    let bz2file = class_of(module.borrow().get_attr_value("BZ2File"), "BZ2File")?;
    link_class_bases(&bz2file, vec![base_stream]);
    bz2file.borrow_mut().bump_mutation_version();

    let text_wrapper = take_text_wrapper(interp, module)?;

    {
        let all = Value::list(
            [
                "BZ2File",
                "BZ2Compressor",
                "BZ2Decompressor",
                "open",
                "compress",
                "decompress",
            ]
            .into_iter()
            .map(Value::string)
            .collect(),
        );
        let mut m = module.borrow_mut();
        m.insert_attr("__all__".to_string(), all);
        m.insert_attr(
            "__author__".to_string(),
            Value::string("Nadeem Vawda <nadeem.vawda@gmail.com>"),
        );
        m.insert_attr("_builtin_open".to_string(), builtin_open);
        m.insert_attr("io".to_string(), io);
        m.insert_attr("os".to_string(), os);
        m.insert_attr("_compression".to_string(), compression);
        m.insert_attr("BZ2Compressor".to_string(), compressor);
        m.insert_attr("BZ2Decompressor".to_string(), decompressor);
        m.insert_attr("_MODE_CLOSED".to_string(), Value::int(file::MODE_CLOSED));
        m.insert_attr("_MODE_READ".to_string(), Value::int(file::MODE_READ));
        m.insert_attr("_MODE_WRITE".to_string(), Value::int(file::MODE_WRITE));
        for name in NAMESPACE_ORDER {
            if let Some(value) = m.attrs.shift_remove(*name) {
                m.attrs.insert((*name).to_string(), value);
            }
        }
    }

    install_state(State {
        module: Rc::clone(module),
        text_wrapper,
    });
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

    class BZ2File {
        constants {
            "__doc__" => Value::string(docs::BZ2FILE_DOC),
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

        fn readinto(args) -> Result<Value> {
            file::readinto(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            file::readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            file::readlines(_interp, args)
        }

        fn write(args) -> Result<Value> {
            file::write(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            file::writelines(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            file::seek(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            file::tell(args)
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

        fn readinto1(args) -> Result<Value> {
            file::readinto1(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            file::del(_interp, args)
        }
    }

    class TextIOWrapper {
        fn __init__(args) -> Result<Value> {
            text::init(_interp, args)
        }

        fn read(args) -> Result<Value> {
            text::read(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            text::readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            text::readlines(_interp, args)
        }

        fn write(args) -> Result<Value> {
            text::write(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            text::writelines(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            text::flush(_interp, args)
        }

        fn close(args) -> Result<Value> {
            text::close(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            text::tell(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            text::seek(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            text::truncate(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            text::detach(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            text::forward(_interp, args, "fileno")
        }

        fn isatty(args) -> Result<Value> {
            text::forward(_interp, args, "isatty")
        }

        fn readable(args) -> Result<Value> {
            text::forward(_interp, args, "readable")
        }

        fn writable(args) -> Result<Value> {
            text::forward(_interp, args, "writable")
        }

        fn seekable(args) -> Result<Value> {
            text::forward(_interp, args, "seekable")
        }

        fn __iter__(args) -> Result<Value> {
            text::iter_self(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            text::next(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            text::iter_self(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            text::exit(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            text::del(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            text::repr(_interp, args)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            text::closed(_interp, self_val.0)
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            text::name(_interp, self_val.0)
        }

        #[getter]
        fn encoding(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            text::encoding(self_val.0)
        }

        #[getter]
        fn errors(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            text::errors(self_val.0)
        }

        #[getter]
        fn newlines(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            text::newlines(self_val.0)
        }

        #[getter]
        fn buffer(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            text::buffer(self_val.0)
        }

        #[getter]
        fn line_buffering(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            text::line_buffering(self_val.0)
        }

        #[getter]
        fn write_through(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            text::write_through(self_val.0)
        }
    }
}
