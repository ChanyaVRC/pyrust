// `gzip` module — 100% native Rust port of CPython 3.12.3's `Lib/gzip.py`
// (issues #3186, #3530).
//
// `GzipFile` is a `_compression.BaseStream` whose read side is the
// `BufferedReader(_GzipReader(_PaddedFile(fileobj)))` stack of
// `gzip/reader.rs` (member headers, CRC-32 / ISIZE trailers, multi-member
// files and zero padding, over the native `zlib` inflater) and whose write
// side buffers like `BufferedWriter` before `zlib.compressobj`.  The module
// functions (`open`, `compress`, `decompress`, `main`, and the helpers
// `write32u`, `_read_exact`, `_read_gzip_header`,
// `_create_simple_gzip_header`) live here.  Text-mode `open` wraps the file
// in the hidden `_io.TextIOWrapper` of `bz2/text.rs`, as this runtime's `io`
// has no `TextIOWrapper`.  No Python-source injection.
//
// Reference: CPython 3.12 `Lib/gzip.py`

#[path = "gzip/docs.rs"]
mod docs;
#[path = "gzip/file.rs"]
mod file;
#[path = "gzip/header.rs"]
mod header;
#[path = "gzip/reader.rs"]
mod reader;
#[path = "gzip/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use self::header::{PyFile, Slice, read_gzip_header};
use self::support::{
    ClassRc, bad_gzip_file, call, call_kw, compare, getattr_opt, global, global_attr,
    install_state, is_path_like, method, pack_u32, read_result, repr_of, ssize_of, str_text,
    text_wrapper_class, truncated_error, truthy, type_error, value_error, zlib_error,
};
use crate::ast::BinaryOp;
use crate::builtin_modules::_bz2::buffer_arg;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::link_class_bases;
use crate::builtin_modules::zlib::{ZlibDecompressor, crc32_bytes};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_OPEN: Sig = sig(
    "open",
    &[
        "filename",
        "mode",
        "compresslevel",
        "encoding",
        "errors",
        "newline",
    ],
    5,
);
const SIG_WRITE32U: Sig = sig("write32u", &["output", "value"], 0);
const SIG_READ_EXACT: Sig = sig("_read_exact", &["fp", "n"], 0);
const SIG_READ_GZIP_HEADER: Sig = sig("_read_gzip_header", &["fp"], 0);
const SIG_SIMPLE_HEADER: Sig = sig("_create_simple_gzip_header", &["compresslevel", "mtime"], 1);
const SIG_COMPRESS: Sig = Sig {
    qualname: "compress",
    params: &["data", "compresslevel"],
    defaults: 1,
    kwonly: &["mtime"],
    var_kw: false,
};
const SIG_DECOMPRESS: Sig = sig("decompress", &["data"], 0);
const SIG_MAIN: Sig = sig("main", &[], 0);

/// `_COMPRESS_LEVEL_FAST`, `_COMPRESS_LEVEL_TRADEOFF`, `_COMPRESS_LEVEL_BEST`.
const COMPRESS_LEVEL_FAST: i64 = 1;
const COMPRESS_LEVEL_TRADEOFF: i64 = 6;
const COMPRESS_LEVEL_BEST: i64 = 9;

/// The docstring of a native `gzip` callable, by registry name.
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

/// `gzip.open(filename, mode="rb", compresslevel=9, encoding=None,
/// errors=None, newline=None)`.
fn open_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_OPEN, args)?;
    let filename = b.take_or_none(0);
    let mode = b.take_or(1, || Value::string("rb"));
    let compresslevel = b.take_or(2, || Value::int(COMPRESS_LEVEL_BEST));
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

    let gz_mode = match str_text(&mode) {
        Some(text) => Value::string(text.replace('t', "")),
        None => method(
            interp,
            &mode,
            "replace",
            &[Value::string("t"), Value::string("")],
        )?,
    };
    let binary_file = if is_path_like(interp, &filename)? {
        let class = global("GzipFile")?;
        call(interp, class, &[filename, gz_mode, compresslevel])?
    } else if file::is_file_object(interp, &filename)? {
        let class = global("GzipFile")?;
        call(
            interp,
            class,
            &[Value::none(), gz_mode, compresslevel, filename],
        )?
    } else {
        return Err(type_error(
            "filename must be a str or bytes object, or a file",
        ));
    };

    if text_mode {
        let encoding = text_encoding(interp, encoding)?;
        let wrapper = Value::py_class(text_wrapper_class(interp)?);
        return call(interp, wrapper, &[binary_file, encoding, errors, newline]);
    }
    Ok(binary_file)
}

/// `write32u(output, value)`: `output.write(struct.pack("<L", value))`.
fn write32u_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_WRITE32U, args)?;
    let output = b.take_or_none(0);
    let value = b.take_or_none(1);
    let write = interp.get_attr(&output, "write")?;
    let packed = pack_u32(interp, &value)?;
    call(interp, write, &[Value::bytes(packed)])?;
    Ok(Value::none())
}

/// `_read_exact(fp, n)`.
fn read_exact_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READ_EXACT, args)?;
    let fp = b.take_or_none(0);
    let n = b.take_or_none(1);
    let n = ssize_of(interp, &n)?;
    let Ok(n) = usize::try_from(n) else {
        // `fp.read(n)` already has at least `n` bytes.
        let data = method(interp, &fp, "read", &[Value::int(n)])?;
        return Ok(Value::bytes(read_result(interp, &data)?));
    };
    let data = header::read_exact(interp, &mut PyFile(&fp), n)?;
    Ok(Value::bytes(data))
}

/// `_read_gzip_header(fp)`.
fn read_gzip_header_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_READ_GZIP_HEADER, args)?;
    let fp = b.take_or_none(0);
    Ok(read_gzip_header(interp, &mut PyFile(&fp))?
        .map_or_else(Value::none, |mtime| Value::int(i64::from(mtime))))
}

/// `_create_simple_gzip_header(compresslevel, mtime=None)`: a header with
/// no extra fields.
fn simple_gzip_header(
    interp: &mut Interpreter,
    compresslevel: &Value,
    mtime: Value,
) -> Result<Vec<u8>> {
    let mtime = if mtime.is_none() {
        let time = global_attr(interp, "time", "time")?;
        call(interp, time, &[])?
    } else {
        mtime
    };
    let xfl = if compare(
        interp,
        compresslevel,
        BinaryOp::Eq,
        &Value::int(COMPRESS_LEVEL_BEST),
    )? {
        2
    } else if compare(
        interp,
        compresslevel,
        BinaryOp::Eq,
        &Value::int(COMPRESS_LEVEL_FAST),
    )? {
        4
    } else {
        0
    };
    // ID1 and ID2 magic bytes, method (8=deflate), header flags (no extra
    // fields added to header), mtime, xfl and os (255 for unknown OS).
    let mtime = call(interp, Value::builtin_function("int"), &[mtime])?;
    let mut header = vec![0x1f, 0x8b, 8, 0];
    header.extend(pack_u32(interp, &mtime)?);
    header.extend([xfl, 255]);
    Ok(header)
}

fn create_simple_gzip_header_impl(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_SIMPLE_HEADER, args)?;
    let compresslevel = b.take_or_none(0);
    let mtime = b.take_or_none(1);
    Ok(Value::bytes(simple_gzip_header(
        interp,
        &compresslevel,
        mtime,
    )?))
}

/// `zlib.compress(data, level=compresslevel, wbits=wbits)`.
fn zlib_compress(
    interp: &mut Interpreter,
    data: Value,
    compresslevel: Value,
    wbits: i64,
) -> Result<Value> {
    let compress = global_attr(interp, "zlib", "compress")?;
    call_kw(
        interp,
        compress,
        &[data],
        &[("level", compresslevel), ("wbits", Value::int(wbits))],
    )
}

/// `gzip.compress(data, compresslevel=9, *, mtime=None)`.
fn compress_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_COMPRESS, args)?;
    let data = b.take_or_none(0);
    let compresslevel = b.take_or(1, || Value::int(COMPRESS_LEVEL_BEST));
    let mtime = b.take_or_none(2);
    if compare(interp, &mtime, BinaryOp::Eq, &Value::int(0))? {
        // Use zlib as it creates the header with 0 mtime by default.
        return zlib_compress(interp, data, compresslevel, 31);
    }
    let mut out = simple_gzip_header(interp, &compresslevel, mtime)?;
    let crc32 = global_attr(interp, "zlib", "crc32")?;
    let crc = call(interp, crc32, std::slice::from_ref(&data))?;
    let length = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(&data),
    )?;
    let length = interp.eval_binary(length, BinaryOp::BitAnd, Value::int(0xffff_ffff))?;
    let mut trailer = pack_u32(interp, &crc)?;
    trailer.extend(pack_u32(interp, &length)?);
    // wbits=-15 creates a raw deflate block.
    let body = zlib_compress(interp, data, compresslevel, -15)?;
    out.extend(read_result(interp, &body)?);
    out.extend(trailer);
    Ok(Value::bytes(out))
}

/// `gzip.decompress(data)`: every member, zero padding between members
/// skipped.
fn decompress_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_DECOMPRESS, args)?;
    let data = b.take_or_none(0);
    // `io.BytesIO(None)` is an empty file.
    if data.is_none() {
        return Ok(Value::bytes(Vec::new()));
    }
    let mut data = buffer_arg(interp, &data)?.into_owned();
    let mut decompressed_members = Vec::new();
    loop {
        let mut fp = Slice::new(&data);
        if read_gzip_header(interp, &mut fp)?.is_none() {
            return Ok(Value::bytes(decompressed_members));
        }
        // Use a zlib raw deflate decompressor.
        let mut d = ZlibDecompressor::new(-15).map_err(|msg| PyError::runtime(msg.into()))?;
        // Read all the data except the header.
        let decompressed = d
            .decompress(&data[fp.tell()..], 0)
            .map_err(|msg| zlib_error(interp, msg))?;
        let unused = d.unused_data();
        if !d.eof() || unused.len() < 8 {
            return Err(truncated_error());
        }
        let crc = u32::from_le_bytes([unused[0], unused[1], unused[2], unused[3]]);
        let length = u32::from_le_bytes([unused[4], unused[5], unused[6], unused[7]]);
        if crc != crc32_bytes(&decompressed, 0) {
            return Err(bad_gzip_file(interp, "CRC check failed"));
        }
        if u64::from(length) != (decompressed.len() as u64) & 0xffff_ffff {
            return Err(bad_gzip_file(interp, "Incorrect length of data produced"));
        }
        decompressed_members.extend(decompressed);
        let rest = &unused[8..];
        let start = rest.iter().position(|&b| b != 0).unwrap_or(rest.len());
        data = rest[start..].to_vec();
    }
}

/// `gzip.main()`: a simple command line interface for the gzip module that
/// acts like gzip, but does not delete the input file.
fn main_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&SIG_MAIN, args)?;
    let argparse = interp.load_module("argparse")?;
    let parser_class = interp.get_attr(&argparse, "ArgumentParser")?;
    let parser = call_kw(
        interp,
        parser_class,
        &[],
        &[(
            "description",
            Value::string(
                "A simple command line interface for the gzip module: act like gzip, but do \
                 not delete the input file.",
            ),
        )],
    )?;
    let group = method(interp, &parser, "add_mutually_exclusive_group", &[])?;
    let add_argument = interp.get_attr(&group, "add_argument")?;
    for (flags, help) in [
        (&["--fast"][..], "compress faster"),
        (&["--best"][..], "compress better"),
        (
            &["-d", "--decompress"][..],
            "act like gunzip instead of gzip",
        ),
    ] {
        let flags: Vec<Value> = flags.iter().map(|f| Value::string(*f)).collect();
        call_kw(
            interp,
            add_argument.clone(),
            &flags,
            &[
                ("action", Value::string("store_true")),
                ("help", Value::string(help)),
            ],
        )?;
    }
    let add_argument = interp.get_attr(&parser, "add_argument")?;
    call_kw(
        interp,
        add_argument,
        &[Value::string("args")],
        &[
            ("nargs", Value::string("*")),
            ("default", Value::list(vec![Value::string("-")])),
            ("metavar", Value::string("file")),
        ],
    )?;
    let parsed = method(interp, &parser, "parse_args", &[])?;

    let mut compresslevel = COMPRESS_LEVEL_TRADEOFF;
    let fast = interp.get_attr(&parsed, "fast")?;
    if truthy(interp, &fast)? {
        compresslevel = COMPRESS_LEVEL_FAST;
    } else {
        let best = interp.get_attr(&parsed, "best")?;
        if truthy(interp, &best)? {
            compresslevel = COMPRESS_LEVEL_BEST;
        }
    }

    let sys = global("sys")?;
    let files = interp.get_attr(&parsed, "args")?;
    let mut files = crate::interpreter::ConsumerIterator::new(interp, &files)?;
    while let Some(arg) = files.next(interp)? {
        let decompress = interp.get_attr(&parsed, "decompress")?;
        let stdin_arg = compare(interp, &arg, BinaryOp::Eq, &Value::string("-"))?;
        let (f, g) = if truthy(interp, &decompress)? {
            if stdin_arg {
                let stdin = interp.get_attr(&sys, "stdin")?;
                let stdin = interp.get_attr(&stdin, "buffer")?;
                let class = global("GzipFile")?;
                let f = call_kw(
                    interp,
                    class,
                    &[],
                    &[
                        ("filename", Value::string("")),
                        ("mode", Value::string("rb")),
                        ("fileobj", stdin),
                    ],
                )?;
                let stdout = interp.get_attr(&sys, "stdout")?;
                (f, interp.get_attr(&stdout, "buffer")?)
            } else {
                let text = str_text(&arg).unwrap_or_default();
                let chars: Vec<char> = text.chars().collect();
                let suffix: String = chars[chars.len().saturating_sub(3)..].iter().collect();
                if suffix != ".gz" {
                    let shown = repr_of(interp, &arg)?;
                    let exit = interp.get_attr(&sys, "exit")?;
                    call(
                        interp,
                        exit,
                        &[Value::string(format!(
                            "filename doesn't end in .gz: {shown}"
                        ))],
                    )?;
                    continue;
                }
                let open = global("open")?;
                let f = call(interp, open, &[arg.clone(), Value::string("rb")])?;
                let builtin_open = global_attr(interp, "builtins", "open")?;
                let stem: String = chars[..chars.len() - 3].iter().collect();
                let g = call(
                    interp,
                    builtin_open,
                    &[Value::string(stem), Value::string("wb")],
                )?;
                (f, g)
            }
        } else if stdin_arg {
            let stdin = interp.get_attr(&sys, "stdin")?;
            let f = interp.get_attr(&stdin, "buffer")?;
            let stdout = interp.get_attr(&sys, "stdout")?;
            let stdout = interp.get_attr(&stdout, "buffer")?;
            let class = global("GzipFile")?;
            let g = call_kw(
                interp,
                class,
                &[],
                &[
                    ("filename", Value::string("")),
                    ("mode", Value::string("wb")),
                    ("fileobj", stdout),
                    ("compresslevel", Value::int(compresslevel)),
                ],
            )?;
            (f, g)
        } else {
            let builtin_open = global_attr(interp, "builtins", "open")?;
            let f = call(interp, builtin_open, &[arg.clone(), Value::string("rb")])?;
            let open = global("open")?;
            let target = interp.eval_binary(arg.clone(), BinaryOp::Add, Value::string(".gz"))?;
            let g = call(interp, open, &[target, Value::string("wb")])?;
            (f, g)
        };
        let read = interp.get_attr(&f, "read")?;
        let write = interp.get_attr(&g, "write")?;
        loop {
            let chunk = call(
                interp,
                read.clone(),
                &[Value::int(reader::READ_BUFFER_SIZE as i64)],
            )?;
            if !truthy(interp, &chunk)? {
                break;
            }
            call(interp, write.clone(), &[chunk])?;
        }
        if !is_std_buffer(interp, &sys, "stdout", &g)? {
            method(interp, &g, "close", &[])?;
        }
        if !is_std_buffer(interp, &sys, "stdin", &f)? {
            method(interp, &f, "close", &[])?;
        }
    }
    Ok(Value::none())
}

/// `value is sys.<stream>.buffer`; a stream without a `buffer` (this
/// runtime's text streams have none) is never `value`.
fn is_std_buffer(
    interp: &mut Interpreter,
    sys: &Value,
    stream: &str,
    value: &Value,
) -> Result<bool> {
    let stream = interp.get_attr(sys, stream)?;
    match getattr_opt(interp, &stream, "buffer")? {
        Some(buffer) => compare(interp, value, BinaryOp::Is, &buffer),
        None => Ok(false),
    }
}

/// `vars(gzip)` in the source's definition order (after the import-system
/// dunders).
const NAMESPACE_ORDER: &[&str] = &[
    "__doc__",
    "struct",
    "sys",
    "time",
    "os",
    "zlib",
    "builtins",
    "io",
    "_compression",
    "__all__",
    "FTEXT",
    "FHCRC",
    "FEXTRA",
    "FNAME",
    "FCOMMENT",
    "READ",
    "WRITE",
    "_COMPRESS_LEVEL_FAST",
    "_COMPRESS_LEVEL_TRADEOFF",
    "_COMPRESS_LEVEL_BEST",
    "READ_BUFFER_SIZE",
    "_WRITE_BUFFER_SIZE",
    "open",
    "write32u",
    "BadGzipFile",
    "GzipFile",
    "_read_exact",
    "_read_gzip_header",
    "_create_simple_gzip_header",
    "compress",
    "decompress",
    "main",
];

fn class_of(value: Option<Value>, what: &str) -> Result<ClassRc> {
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("gzip: missing {what}"))),
    }
}

/// Wire the module the way `Lib/gzip.py`'s imports do: bind `struct` /
/// `sys` / `time` / `os` / `zlib` / `builtins` / `io` / `_compression`, base
/// `GzipFile` on `_compression.BaseStream`, and name `BadGzipFile`.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let mut imports = Vec::new();
    for name in [
        "struct",
        "sys",
        "time",
        "os",
        "zlib",
        "builtins",
        "io",
        "_compression",
    ] {
        imports.push((name, interp.load_module(name)?));
    }
    let compression = &imports[imports.len() - 1].1;
    let base_stream = class_of(
        Some(interp.get_attr(compression, "BaseStream")?),
        "_compression.BaseStream",
    )?;
    let gzipfile = class_of(module.borrow().get_attr_value("GzipFile"), "GzipFile")?;
    link_class_bases(&gzipfile, vec![base_stream]);
    gzipfile.borrow_mut().bump_mutation_version();

    let bad_gzip_file = class_of(module.borrow().get_attr_value("BadGzipFile"), "BadGzipFile")?;
    {
        let mut class = bad_gzip_file.borrow_mut();
        class.error_name = Some("gzip.BadGzipFile");
        class
            .attrs
            .insert("__doc__".to_string(), Value::string(docs::BADGZIPFILE_DOC));
    }

    {
        let all = Value::list(
            ["BadGzipFile", "GzipFile", "open", "compress", "decompress"]
                .into_iter()
                .map(Value::string)
                .collect(),
        );
        let mut m = module.borrow_mut();
        for (name, value) in imports {
            m.insert_attr(name.to_string(), value);
        }
        m.insert_attr("__all__".to_string(), all);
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
        "FTEXT" => Value::int(1),
        "FHCRC" => Value::int(i64::from(header::FHCRC)),
        "FEXTRA" => Value::int(i64::from(header::FEXTRA)),
        "FNAME" => Value::int(i64::from(header::FNAME)),
        "FCOMMENT" => Value::int(i64::from(header::FCOMMENT)),
        "READ" => Value::int(file::READ),
        "WRITE" => Value::int(file::WRITE),
        "_COMPRESS_LEVEL_FAST" => Value::int(COMPRESS_LEVEL_FAST),
        "_COMPRESS_LEVEL_TRADEOFF" => Value::int(COMPRESS_LEVEL_TRADEOFF),
        "_COMPRESS_LEVEL_BEST" => Value::int(COMPRESS_LEVEL_BEST),
        "READ_BUFFER_SIZE" => Value::int(reader::READ_BUFFER_SIZE as i64),
        "_WRITE_BUFFER_SIZE" => Value::int(file::WRITE_BUFFER_SIZE as i64),
    }

    exception BadGzipFile(OSError);

    fn open(args) -> Result<Value> {
        open_impl(_interp, args)
    }

    fn write32u(args) -> Result<Value> {
        write32u_impl(_interp, args)
    }

    fn _read_exact(args) -> Result<Value> {
        read_exact_impl(_interp, args)
    }

    fn _read_gzip_header(args) -> Result<Value> {
        read_gzip_header_impl(_interp, args)
    }

    fn _create_simple_gzip_header(args) -> Result<Value> {
        create_simple_gzip_header_impl(_interp, args)
    }

    fn compress(args) -> Result<Value> {
        compress_impl(_interp, args)
    }

    fn decompress(args) -> Result<Value> {
        decompress_impl(_interp, args)
    }

    fn main(args) -> Result<Value> {
        main_impl(_interp, args)
    }

    class GzipFile {
        constants {
            "__doc__" => Value::string(docs::GZIPFILE_DOC),
            "myfileobj" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            file::init(_interp, args)
        }

        #[getter]
        fn mtime(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            file::mtime(self_val.0)
        }

        fn __repr__(args) -> Result<Value> {
            file::repr(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            file::tell(_interp, args)
        }

        fn write(args) -> Result<Value> {
            file::write(_interp, args)
        }

        fn read(args) -> Result<Value> {
            file::read(_interp, args)
        }

        fn read1(args) -> Result<Value> {
            file::read1(_interp, args)
        }

        fn peek(args) -> Result<Value> {
            file::peek(_interp, args)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            file::closed(_interp, self_val.0)
        }

        fn close(args) -> Result<Value> {
            file::close(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            file::flush(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            file::fileno(_interp, args)
        }

        fn rewind(args) -> Result<Value> {
            file::rewind(_interp, args)
        }

        fn readable(args) -> Result<Value> {
            file::readable(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            file::writable(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            file::seekable(args)
        }

        fn seek(args) -> Result<Value> {
            file::seek(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            file::readline(_interp, args)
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
            file::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            file::exit(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            file::iter(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            file::next(_interp, args)
        }

        fn isatty(args) -> Result<Value> {
            file::isatty(_interp, args)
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
