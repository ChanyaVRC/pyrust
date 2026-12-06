// `codecs` module — 100% native Rust implementation of CPython 3.12.3's
// `Lib/codecs.py` and `Modules/_codecsmodule.c` (issues #3203, #3695).
//
// Submodules:
// - `codecs/docs.rs`     — CPython 3.12.3 module, class, and callable docstrings
// - `codecs/support.rs`  — per-interpreter `gil_local!` state & Python interop
// - `codecs/errors.rs`   — error handler registry & built-in error handlers
// - `codecs/lowlevel.rs` — low-level `_codecs` encode/decode/charmap/transform fns
// - `codecs/classes.rs`  — `CodecInfo`, `Codec`, `Incremental*`, `Stream*` classes
// - `codecs/registry.rs` — `register`/`unregister`/`lookup`, `iterencode`/`iterdecode`,
//                          `open`, `EncodedFile`, and `post_load_init`
//
// Reference: <https://docs.python.org/3.12/library/codecs.html>

#[path = "codecs/cjk.rs"]
mod cjk;
#[path = "codecs/classes.rs"]
mod classes;
#[path = "codecs/docs.rs"]
mod docs;
#[path = "codecs/errors.rs"]
mod errors;
#[path = "codecs/lowlevel.rs"]
mod lowlevel;
#[path = "codecs/registry.rs"]
mod registry;
#[path = "codecs/single_byte.rs"]
mod single_byte;
#[path = "codecs/support.rs"]
mod support;
#[cfg(windows)]
#[path = "codecs/win_codepage.rs"]
mod win_codepage;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

pub(crate) use self::registry::post_load_init;
pub(crate) use pyrust_builtins::single_byte::decoding_table_string;

/// The docstring of a native `codecs` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

const CODECS_ALL: &[&str] = &[
    "register",
    "lookup",
    "open",
    "EncodedFile",
    "BOM",
    "BOM_BE",
    "BOM_LE",
    "BOM32_BE",
    "BOM32_LE",
    "BOM64_BE",
    "BOM64_LE",
    "BOM_UTF8",
    "BOM_UTF16",
    "BOM_UTF16_LE",
    "BOM_UTF16_BE",
    "BOM_UTF32",
    "BOM_UTF32_LE",
    "BOM_UTF32_BE",
    "CodecInfo",
    "Codec",
    "IncrementalEncoder",
    "IncrementalDecoder",
    "StreamReader",
    "StreamWriter",
    "StreamReaderWriter",
    "StreamRecoder",
    "getencoder",
    "getdecoder",
    "getincrementalencoder",
    "getincrementaldecoder",
    "getreader",
    "getwriter",
    "encode",
    "decode",
    "iterencode",
    "iterdecode",
    "strict_errors",
    "ignore_errors",
    "replace_errors",
    "xmlcharrefreplace_errors",
    "backslashreplace_errors",
    "namereplace_errors",
    "register_error",
    "lookup_error",
];

fn all_list() -> Value {
    Value::list(CODECS_ALL.iter().map(|s| Value::string(*s)).collect())
}

fn native_bom_utf16() -> Value {
    if cfg!(target_endian = "big") {
        Value::bytes(lowlevel::BOM_UTF16_BE_BYTES.to_vec())
    } else {
        Value::bytes(lowlevel::BOM_UTF16_LE_BYTES.to_vec())
    }
}

fn native_bom_utf32() -> Value {
    if cfg!(target_endian = "big") {
        Value::bytes(lowlevel::BOM_UTF32_BE_BYTES.to_vec())
    } else {
        Value::bytes(lowlevel::BOM_UTF32_LE_BYTES.to_vec())
    }
}

fn fn_sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    var_kw: bool,
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw,
    }
}

fn parse_byteorder(val: Option<Value>, default: i64) -> Result<i64> {
    match val {
        None => Ok(default),
        Some(v) => support::extract_int(&v)
            .ok_or_else(|| support::type_error("byteorder must be an integer")),
    }
}

fn parse_final(interp: &mut Interpreter, val: Option<Value>, default: bool) -> Result<bool> {
    match val {
        None => Ok(default),
        Some(v) => interp.truthy_value(&v),
    }
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
        "BOM_UTF8" => Value::bytes(lowlevel::BOM_UTF8_BYTES.to_vec()),
        "BOM_LE" => Value::bytes(lowlevel::BOM_UTF16_LE_BYTES.to_vec()),
        "BOM_UTF16_LE" => Value::bytes(lowlevel::BOM_UTF16_LE_BYTES.to_vec()),
        "BOM_BE" => Value::bytes(lowlevel::BOM_UTF16_BE_BYTES.to_vec()),
        "BOM_UTF16_BE" => Value::bytes(lowlevel::BOM_UTF16_BE_BYTES.to_vec()),
        "BOM_UTF32_LE" => Value::bytes(lowlevel::BOM_UTF32_LE_BYTES.to_vec()),
        "BOM_UTF32_BE" => Value::bytes(lowlevel::BOM_UTF32_BE_BYTES.to_vec()),
        "BOM" => native_bom_utf16(),
        "BOM_UTF16" => native_bom_utf16(),
        "BOM_UTF32" => native_bom_utf32(),
        "BOM32_LE" => Value::bytes(lowlevel::BOM_UTF16_LE_BYTES.to_vec()),
        "BOM32_BE" => Value::bytes(lowlevel::BOM_UTF16_BE_BYTES.to_vec()),
        "BOM64_LE" => Value::bytes(lowlevel::BOM_UTF32_LE_BYTES.to_vec()),
        "BOM64_BE" => Value::bytes(lowlevel::BOM_UTF32_BE_BYTES.to_vec()),
    }

    // ── Public Classes ───────────────────────────────────────────────────────

    class CodecInfo("tuple") {
        constants {
            "__doc__" => Value::string(docs::CODEC_INFO_DOC),
            "_is_text_encoding" => Value::bool_(true),
        }

        fn __new__(args) -> Result<Value> {
            classes::codec_info_new(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            classes::codec_info_repr(_interp, args)
        }
    }

    class Codec {
        constants {
            "__doc__" => Value::string(docs::CODEC_DOC),
        }

        fn encode(args) -> Result<Value> {
            classes::codec_encode(_interp, args)
        }

        fn decode(args) -> Result<Value> {
            classes::codec_decode(_interp, args)
        }
    }

    class IncrementalEncoder {
        constants {
            "__doc__" => Value::string(docs::INCREMENTAL_ENCODER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            classes::inc_encoder_init(_interp, args)
        }

        fn encode(args) -> Result<Value> {
            classes::inc_encoder_encode(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            classes::inc_encoder_reset(_interp, args)
        }

        fn getstate(args) -> Result<Value> {
            classes::inc_encoder_getstate(_interp, args)
        }

        fn setstate(args) -> Result<Value> {
            classes::inc_encoder_setstate(_interp, args)
        }
    }

    class BufferedIncrementalEncoder("IncrementalEncoder") {
        constants {
            "__doc__" => Value::string(docs::BUFFERED_INCREMENTAL_ENCODER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            classes::buf_inc_encoder_init(_interp, args)
        }

        fn _buffer_encode(args) -> Result<Value> {
            classes::buf_inc_encoder_buffer_encode(_interp, args)
        }

        fn encode(args) -> Result<Value> {
            classes::buf_inc_encoder_encode(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            classes::buf_inc_encoder_reset(_interp, args)
        }

        fn getstate(args) -> Result<Value> {
            classes::buf_inc_encoder_getstate(_interp, args)
        }

        fn setstate(args) -> Result<Value> {
            classes::buf_inc_encoder_setstate(_interp, args)
        }
    }

    class IncrementalDecoder {
        constants {
            "__doc__" => Value::string(docs::INCREMENTAL_DECODER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            classes::inc_decoder_init(_interp, args)
        }

        fn decode(args) -> Result<Value> {
            classes::inc_decoder_decode(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            classes::inc_decoder_reset(_interp, args)
        }

        fn getstate(args) -> Result<Value> {
            classes::inc_decoder_getstate(_interp, args)
        }

        fn setstate(args) -> Result<Value> {
            classes::inc_decoder_setstate(_interp, args)
        }
    }

    class BufferedIncrementalDecoder("IncrementalDecoder") {
        constants {
            "__doc__" => Value::string(docs::BUFFERED_INCREMENTAL_DECODER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            classes::buf_inc_decoder_init(_interp, args)
        }

        fn _buffer_decode(args) -> Result<Value> {
            classes::buf_inc_decoder_buffer_decode(_interp, args)
        }

        fn decode(args) -> Result<Value> {
            classes::buf_inc_decoder_decode(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            classes::buf_inc_decoder_reset(_interp, args)
        }

        fn getstate(args) -> Result<Value> {
            classes::buf_inc_decoder_getstate(_interp, args)
        }

        fn setstate(args) -> Result<Value> {
            classes::buf_inc_decoder_setstate(_interp, args)
        }
    }

    class StreamWriter("Codec") {
        fn __init__(args) -> Result<Value> {
            classes::stream_writer_init(_interp, args)
        }

        fn write(args) -> Result<Value> {
            classes::stream_writer_write(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            classes::stream_writer_writelines(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            classes::stream_writer_reset(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            classes::stream_writer_seek(_interp, args)
        }

        fn __getattr__(args) -> Result<Value> {
            classes::stream_writer_getattr(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            classes::stream_writer_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            classes::stream_writer_exit(_interp, args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            classes::stream_writer_reduce_ex(_interp, args)
        }
    }

    class StreamReader("Codec") {
        constants {
            "_linebuffertype" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            classes::stream_reader_init(_interp, args)
        }

        fn decode(args) -> Result<Value> {
            classes::stream_reader_decode(_interp, args)
        }

        fn read(args) -> Result<Value> {
            classes::stream_reader_read(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            classes::stream_reader_readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            classes::stream_reader_readlines(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            classes::stream_reader_reset(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            classes::stream_reader_seek(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            classes::stream_reader_next(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            classes::stream_reader_iter(_interp, args)
        }

        fn __getattr__(args) -> Result<Value> {
            classes::stream_reader_getattr(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            classes::stream_reader_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            classes::stream_reader_exit(_interp, args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            classes::stream_reader_reduce_ex(_interp, args)
        }
    }

    class StreamReaderWriter {
        constants {
            "__doc__" => Value::string(docs::STREAM_READER_WRITER_DOC),
            "encoding" => Value::string("unknown"),
        }

        fn __init__(args) -> Result<Value> {
            classes::srw_init(_interp, args)
        }

        fn read(args) -> Result<Value> {
            classes::srw_read(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            classes::srw_readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            classes::srw_readlines(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            classes::srw_next(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            classes::srw_iter(_interp, args)
        }

        fn write(args) -> Result<Value> {
            classes::srw_write(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            classes::srw_writelines(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            classes::srw_reset(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            classes::srw_seek(_interp, args)
        }

        fn __getattr__(args) -> Result<Value> {
            classes::srw_getattr(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            classes::srw_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            classes::srw_exit(_interp, args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            classes::srw_reduce_ex(_interp, args)
        }
    }

    class StreamRecoder {
        constants {
            "__doc__" => Value::string(docs::STREAM_RECODER_DOC),
            "data_encoding" => Value::string("unknown"),
            "file_encoding" => Value::string("unknown"),
        }

        fn __init__(args) -> Result<Value> {
            classes::recoder_init(_interp, args)
        }

        fn read(args) -> Result<Value> {
            classes::recoder_read(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            classes::recoder_readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            classes::recoder_readlines(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            classes::recoder_next(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            classes::recoder_iter(_interp, args)
        }

        fn write(args) -> Result<Value> {
            classes::recoder_write(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            classes::recoder_writelines(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            classes::recoder_reset(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            classes::recoder_seek(_interp, args)
        }

        fn __getattr__(args) -> Result<Value> {
            classes::recoder_getattr(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            classes::recoder_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            classes::recoder_exit(_interp, args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            classes::recoder_reduce_ex(_interp, args)
        }
    }

    // ── Hidden Stateful Built-in Codec Classes (removed in post_load_init) ───

    class _Utf8SigIncEncoder("IncrementalEncoder") {
        fn __init__(args) -> Result<Value> { classes::utf8_sig_inc_enc_init(_interp, args) }
        fn encode(args) -> Result<Value> { classes::utf8_sig_inc_enc_encode(_interp, args) }
        fn reset(args) -> Result<Value> { classes::utf8_sig_inc_enc_reset(_interp, args) }
        fn getstate(args) -> Result<Value> { classes::utf8_sig_inc_enc_getstate(_interp, args) }
        fn setstate(args) -> Result<Value> { classes::utf8_sig_inc_enc_setstate(_interp, args) }
    }

    class _Utf8SigIncDecoder("BufferedIncrementalDecoder") {
        fn __init__(args) -> Result<Value> { classes::utf8_sig_inc_dec_init(_interp, args) }
        fn _buffer_decode(args) -> Result<Value> { classes::utf8_sig_inc_dec_buffer_decode(_interp, args) }
        fn reset(args) -> Result<Value> { classes::utf8_sig_inc_dec_reset(_interp, args) }
        fn getstate(args) -> Result<Value> { classes::utf8_sig_inc_dec_getstate(_interp, args) }
        fn setstate(args) -> Result<Value> { classes::utf8_sig_inc_dec_setstate(_interp, args) }
    }

    class _Utf8SigStreamWriter("StreamWriter") {
        fn reset(args) -> Result<Value> { classes::utf8_sig_sw_reset(_interp, args) }
        fn encode(args) -> Result<Value> { classes::utf8_sig_sw_encode(_interp, args) }
    }

    class _Utf8SigStreamReader("StreamReader") {
        fn reset(args) -> Result<Value> { classes::utf8_sig_sr_reset(_interp, args) }
        fn decode(args) -> Result<Value> { classes::utf8_sig_sr_decode(_interp, args) }
    }

    class _Utf16IncEncoder("IncrementalEncoder") {
        fn __init__(args) -> Result<Value> { classes::utf_n_inc_enc_init(_interp, args) }
        fn encode(args) -> Result<Value> { classes::utf_n_inc_enc_encode(_interp, args, false) }
        fn reset(args) -> Result<Value> { classes::utf_n_inc_enc_reset(_interp, args) }
        fn getstate(args) -> Result<Value> { classes::utf_n_inc_enc_getstate(_interp, args) }
        fn setstate(args) -> Result<Value> { classes::utf_n_inc_enc_setstate(_interp, args, false) }
    }

    class _Utf16IncDecoder("BufferedIncrementalDecoder") {
        fn __init__(args) -> Result<Value> { classes::utf_n_inc_dec_init(_interp, args) }
        fn _buffer_decode(args) -> Result<Value> { classes::utf_n_inc_dec_buffer_decode(_interp, args, false) }
        fn reset(args) -> Result<Value> { classes::utf_n_inc_dec_reset(_interp, args) }
        fn getstate(args) -> Result<Value> { classes::utf_n_inc_dec_getstate(_interp, args, false) }
        fn setstate(args) -> Result<Value> { classes::utf_n_inc_dec_setstate(_interp, args, false) }
    }

    class _Utf16StreamWriter("StreamWriter") {
        fn __init__(args) -> Result<Value> { classes::utf_n_sw_init(_interp, args) }
        fn reset(args) -> Result<Value> { classes::utf_n_sw_reset(_interp, args) }
        fn encode(args) -> Result<Value> { classes::utf_n_sw_encode(_interp, args, false) }
    }

    class _Utf16StreamReader("StreamReader") {
        fn reset(args) -> Result<Value> { classes::utf_n_sr_reset(_interp, args) }
        fn decode(args) -> Result<Value> { classes::utf_n_sr_decode(_interp, args, false) }
    }

    class _Utf32IncEncoder("IncrementalEncoder") {
        fn __init__(args) -> Result<Value> { classes::utf_n_inc_enc_init(_interp, args) }
        fn encode(args) -> Result<Value> { classes::utf_n_inc_enc_encode(_interp, args, true) }
        fn reset(args) -> Result<Value> { classes::utf_n_inc_enc_reset(_interp, args) }
        fn getstate(args) -> Result<Value> { classes::utf_n_inc_enc_getstate(_interp, args) }
        fn setstate(args) -> Result<Value> { classes::utf_n_inc_enc_setstate(_interp, args, true) }
    }

    class _Utf32IncDecoder("BufferedIncrementalDecoder") {
        fn __init__(args) -> Result<Value> { classes::utf_n_inc_dec_init(_interp, args) }
        fn _buffer_decode(args) -> Result<Value> { classes::utf_n_inc_dec_buffer_decode(_interp, args, true) }
        fn reset(args) -> Result<Value> { classes::utf_n_inc_dec_reset(_interp, args) }
        fn getstate(args) -> Result<Value> { classes::utf_n_inc_dec_getstate(_interp, args, true) }
        fn setstate(args) -> Result<Value> { classes::utf_n_inc_dec_setstate(_interp, args, true) }
    }

    class _Utf32StreamWriter("StreamWriter") {
        fn __init__(args) -> Result<Value> { classes::utf_n_sw_init(_interp, args) }
        fn reset(args) -> Result<Value> { classes::utf_n_sw_reset(_interp, args) }
        fn encode(args) -> Result<Value> { classes::utf_n_sw_encode(_interp, args, true) }
    }

    class _Utf32StreamReader("StreamReader") {
        fn reset(args) -> Result<Value> { classes::utf_n_sr_reset(_interp, args) }
        fn decode(args) -> Result<Value> { classes::utf_n_sr_decode(_interp, args, true) }
    }

    class _ZlibIncEncoder("IncrementalEncoder") {
        fn __init__(args) -> Result<Value> { classes::zlib_inc_enc_init(_interp, args) }
        fn encode(args) -> Result<Value> { classes::zlib_inc_enc_encode(_interp, args) }
        fn reset(args) -> Result<Value> { classes::zlib_inc_enc_reset(_interp, args) }
    }

    class _ZlibIncDecoder("IncrementalDecoder") {
        fn __init__(args) -> Result<Value> { classes::zlib_inc_dec_init(_interp, args) }
        fn decode(args) -> Result<Value> { classes::zlib_inc_dec_decode(_interp, args) }
        fn reset(args) -> Result<Value> { classes::zlib_inc_dec_reset(_interp, args) }
    }

    class _Bz2IncEncoder("IncrementalEncoder") {
        fn __init__(args) -> Result<Value> { classes::bz2_inc_enc_init(_interp, args) }
        fn encode(args) -> Result<Value> { classes::bz2_inc_enc_encode(_interp, args) }
        fn reset(args) -> Result<Value> { classes::bz2_inc_enc_reset(_interp, args) }
    }

    class _Bz2IncDecoder("IncrementalDecoder") {
        fn __init__(args) -> Result<Value> { classes::bz2_inc_dec_init(_interp, args) }
        fn decode(args) -> Result<Value> { classes::bz2_inc_dec_decode(_interp, args) }
        fn reset(args) -> Result<Value> { classes::bz2_inc_dec_reset(_interp, args) }
    }

    class _StatelessIncEncoder("IncrementalEncoder") {
        fn encode(args) -> Result<Value> { classes::stateless_inc_encode(_interp, args) }
    }

    class _StatelessIncDecoder("IncrementalDecoder") {
        fn decode(args) -> Result<Value> { classes::stateless_inc_decode(_interp, args) }
    }

    class _SingleByteCodec("Codec") {
        fn encode(args) -> Result<Value> { single_byte::codec_encode(_interp, args) }
        fn decode(args) -> Result<Value> { single_byte::codec_decode(_interp, args) }
    }

    class _CjkCodec("Codec") {
        fn encode(args) -> Result<Value> { cjk::codec_encode(_interp, args) }
        fn decode(args) -> Result<Value> { cjk::codec_decode(_interp, args) }
    }

    class _CjkIncDecoder("BufferedIncrementalDecoder") {
        fn _buffer_decode(args) -> Result<Value> { cjk::inc_buffer_decode(_interp, args) }
    }

    class _CjkStreamReader("StreamReader") {
        fn read(args) -> Result<Value> { cjk::stream_reader_read(_interp, args) }
        fn readline(args) -> Result<Value> { cjk::stream_reader_readline(_interp, args) }
        fn readlines(args) -> Result<Value> { cjk::stream_reader_readlines(_interp, args) }
    }

    // ── Registry & High-Level API Functions ──────────────────────────────────

    fn register(args) -> Result<Value> {
        let s = fn_sig("register", &["search_function"], 0, false);
        let mut b = bind(&s, args)?;
        registry::register_impl(_interp, b.take(0).unwrap())
    }

    fn unregister(args) -> Result<Value> {
        let s = fn_sig("unregister", &["search_function"], 0, false);
        let mut b = bind(&s, args)?;
        registry::unregister_impl(_interp, b.take(0).unwrap())
    }

    fn lookup(args) -> Result<Value> {
        let s = fn_sig("lookup", &["encoding"], 0, false);
        let mut b = bind(&s, args)?;
        registry::lookup_impl(_interp, &b.take(0).unwrap())
    }

    fn encode(args) -> Result<Value> {
        let s = fn_sig("encode", &["obj", "encoding", "errors"], 2, false);
        let mut b = bind(&s, args)?;
        let obj = b.take(0).unwrap();
        let encoding = b.take_or(1, || Value::string("utf-8"));
        let errors = b.take_or(2, || Value::string("strict"));
        registry::encode_impl(_interp, obj, encoding, errors)
    }

    fn decode(args) -> Result<Value> {
        let s = fn_sig("decode", &["obj", "encoding", "errors"], 2, false);
        let mut b = bind(&s, args)?;
        let obj = b.take(0).unwrap();
        let encoding = b.take_or(1, || Value::string("utf-8"));
        let errors = b.take_or(2, || Value::string("strict"));
        registry::decode_impl(_interp, obj, encoding, errors)
    }

    fn getencoder(args) -> Result<Value> {
        let s = fn_sig("getencoder", &["encoding"], 0, false);
        let mut b = bind(&s, args)?;
        registry::getencoder_impl(_interp, &b.take(0).unwrap())
    }

    fn getdecoder(args) -> Result<Value> {
        let s = fn_sig("getdecoder", &["encoding"], 0, false);
        let mut b = bind(&s, args)?;
        registry::getdecoder_impl(_interp, &b.take(0).unwrap())
    }

    fn getincrementalencoder(args) -> Result<Value> {
        let s = fn_sig("getincrementalencoder", &["encoding"], 0, false);
        let mut b = bind(&s, args)?;
        registry::getincrementalencoder_impl(_interp, &b.take(0).unwrap())
    }

    fn getincrementaldecoder(args) -> Result<Value> {
        let s = fn_sig("getincrementaldecoder", &["encoding"], 0, false);
        let mut b = bind(&s, args)?;
        registry::getincrementaldecoder_impl(_interp, &b.take(0).unwrap())
    }

    fn getreader(args) -> Result<Value> {
        let s = fn_sig("getreader", &["encoding"], 0, false);
        let mut b = bind(&s, args)?;
        registry::getreader_impl(_interp, &b.take(0).unwrap())
    }

    fn getwriter(args) -> Result<Value> {
        let s = fn_sig("getwriter", &["encoding"], 0, false);
        let mut b = bind(&s, args)?;
        registry::getwriter_impl(_interp, &b.take(0).unwrap())
    }

    fn iterencode(args) -> Result<Value> {
        let _ = _interp;
        let s = fn_sig("iterencode", &["iterator", "encoding", "errors"], 1, true);
        let mut b = bind(&s, args)?;
        let iterable = b.take(0).unwrap();
        let encoding = b.take(1).unwrap();
        let errors = b.take_or(2, || Value::string("strict"));
        Ok(registry::make_iter_codec(true, iterable, encoding, errors, b.var_kw))
    }

    fn iterdecode(args) -> Result<Value> {
        let _ = _interp;
        let s = fn_sig("iterdecode", &["iterator", "encoding", "errors"], 1, true);
        let mut b = bind(&s, args)?;
        let iterable = b.take(0).unwrap();
        let encoding = b.take(1).unwrap();
        let errors = b.take_or(2, || Value::string("strict"));
        Ok(registry::make_iter_codec(false, iterable, encoding, errors, b.var_kw))
    }

    fn open(args) -> Result<Value> {
        let s = fn_sig(
            "open",
            &["filename", "mode", "encoding", "errors", "buffering"],
            4,
            false,
        );
        let mut b = bind(&s, args)?;
        let filename = b.take(0).unwrap();
        let mode = b.take_or(1, || Value::string("r"));
        let encoding = b.take_or_none(2);
        let errors = b.take_or(3, || Value::string("strict"));
        let buffering = b.take_or(4, || Value::int(-1));
        registry::open_impl(_interp, filename, mode, encoding, errors, buffering)
    }

    #[py_name = "EncodedFile"]
    fn encoded_file(args) -> Result<Value> {
        let s = fn_sig(
            "EncodedFile",
            &["file", "data_encoding", "file_encoding", "errors"],
            2,
            false,
        );
        let mut b = bind(&s, args)?;
        let file = b.take(0).unwrap();
        let data_encoding = b.take(1).unwrap();
        let file_encoding = b.take_or_none(2);
        let errors = b.take_or(3, || Value::string("strict"));
        registry::encoded_file_impl(_interp, file, data_encoding, file_encoding, errors)
    }

    // ── Error Handler Registry & Built-in Error Handlers ─────────────────────

    fn register_error(args) -> Result<Value> {
        let s = fn_sig("register_error", &["errors", "handler"], 0, false);
        let mut b = bind(&s, args)?;
        errors::register_error_impl(_interp, b.take(0).unwrap(), b.take(1).unwrap())
    }

    fn lookup_error(args) -> Result<Value> {
        let _ = _interp;
        let s = fn_sig("lookup_error", &["errors"], 0, false);
        let mut b = bind(&s, args)?;
        errors::lookup_error_impl(b.take(0).unwrap())
    }

    fn strict_errors(args) -> Result<Value> {
        let s = fn_sig("strict_errors", &["exception"], 0, false);
        let mut b = bind(&s, args)?;
        errors::strict_errors_impl(_interp, b.take(0).unwrap())
    }

    fn ignore_errors(args) -> Result<Value> {
        let s = fn_sig("ignore_errors", &["exception"], 0, false);
        let mut b = bind(&s, args)?;
        errors::ignore_errors_impl(_interp, b.take(0).unwrap())
    }

    fn replace_errors(args) -> Result<Value> {
        let s = fn_sig("replace_errors", &["exception"], 0, false);
        let mut b = bind(&s, args)?;
        errors::replace_errors_impl(_interp, b.take(0).unwrap())
    }

    fn xmlcharrefreplace_errors(args) -> Result<Value> {
        let s = fn_sig("xmlcharrefreplace_errors", &["exception"], 0, false);
        let mut b = bind(&s, args)?;
        errors::xmlcharrefreplace_errors_impl(_interp, b.take(0).unwrap())
    }

    fn backslashreplace_errors(args) -> Result<Value> {
        let s = fn_sig("backslashreplace_errors", &["exception"], 0, false);
        let mut b = bind(&s, args)?;
        errors::backslashreplace_errors_impl(_interp, b.take(0).unwrap())
    }

    fn namereplace_errors(args) -> Result<Value> {
        let s = fn_sig("namereplace_errors", &["exception"], 0, false);
        let mut b = bind(&s, args)?;
        errors::namereplace_errors_impl(_interp, b.take(0).unwrap())
    }

    // ── Charmap & Escape Helpers ─────────────────────────────────────────────

    fn make_identity_dict(args) -> Result<Value> {
        let s = fn_sig("make_identity_dict", &["rng"], 0, false);
        let mut b = bind(&s, args)?;
        lowlevel::make_identity_dict_impl(_interp, &b.take(0).unwrap())
    }

    fn make_encoding_map(args) -> Result<Value> {
        let s = fn_sig("make_encoding_map", &["decoding_map"], 0, false);
        let mut b = bind(&s, args)?;
        lowlevel::make_encoding_map_impl(_interp, &b.take(0).unwrap())
    }

    fn charmap_build(args) -> Result<Value> {
        let _ = _interp;
        let s = fn_sig("charmap_build", &["decoding_table"], 0, false);
        let mut b = bind(&s, args)?;
        lowlevel::charmap_build_impl(&b.take(0).unwrap())
    }

    fn charmap_encode(args) -> Result<Value> {
        let s = fn_sig("charmap_encode", &["input", "errors", "mapping"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let mapping = b.take(2);
        lowlevel::charmap_encode_impl(_interp, &input, &errors, mapping.as_ref())
    }

    fn charmap_decode(args) -> Result<Value> {
        let s = fn_sig("charmap_decode", &["input", "errors", "mapping"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let mapping = b.take(2);
        lowlevel::charmap_decode_impl(_interp, &input, &errors, mapping.as_ref())
    }

    fn escape_encode(args) -> Result<Value> {
        let s = fn_sig("escape_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let _ = support::check_errors_arg(b.take(1))?;
        lowlevel::escape_encode_impl(_interp, &input)
    }

    fn escape_decode(args) -> Result<Value> {
        let s = fn_sig("escape_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let _ = support::check_errors_arg(b.take(1))?;
        lowlevel::escape_decode_impl(_interp, &input)
    }

    fn readbuffer_encode(args) -> Result<Value> {
        let s = fn_sig("readbuffer_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let _ = support::check_errors_arg(b.take(1))?;
        lowlevel::readbuffer_encode_impl(_interp, &input)
    }

    // ── Low-Level Codec Functions ────────────────────────────────────────────

    fn ascii_encode(args) -> Result<Value> {
        let s = fn_sig("ascii_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::ascii_encode_impl(_interp, &input, &errors)
    }

    fn ascii_decode(args) -> Result<Value> {
        let s = fn_sig("ascii_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::ascii_decode_impl(_interp, &input, &errors)
    }

    fn latin_1_encode(args) -> Result<Value> {
        let s = fn_sig("latin_1_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::latin_1_encode_impl(_interp, &input, &errors)
    }

    fn latin_1_decode(args) -> Result<Value> {
        let s = fn_sig("latin_1_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let _ = support::check_errors_arg(b.take(1))?;
        lowlevel::latin_1_decode_impl(_interp, &input)
    }

    fn utf_8_encode(args) -> Result<Value> {
        let s = fn_sig("utf_8_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_8_encode_impl(_interp, &input, &errors)
    }

    fn utf_8_decode(args) -> Result<Value> {
        let s = fn_sig("utf_8_decode", &["input", "errors", "final"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let final_flag = parse_final(_interp, b.take(2), false)?;
        lowlevel::utf_8_decode_impl(_interp, &input, &errors, final_flag)
    }

    fn utf_16_encode(args) -> Result<Value> {
        let s = fn_sig("utf_16_encode", &["input", "errors", "byteorder"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let bo = parse_byteorder(b.take(2), 0)?;
        lowlevel::utf_16_encode_impl(_interp, &input, &errors, bo, "utf-16", "utf_16_encode")
    }

    fn utf_16_le_encode(args) -> Result<Value> {
        let s = fn_sig("utf_16_le_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_16_encode_impl(_interp, &input, &errors, -1, "utf-16-le", "utf_16_le_encode")
    }

    fn utf_16_be_encode(args) -> Result<Value> {
        let s = fn_sig("utf_16_be_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_16_encode_impl(_interp, &input, &errors, 1, "utf-16-be", "utf_16_be_encode")
    }

    fn utf_16_ex_decode(args) -> Result<Value> {
        let s = fn_sig(
            "utf_16_ex_decode",
            &["input", "errors", "byteorder", "final"],
            3,
            false,
        );
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let bo = parse_byteorder(b.take(2), 0)?;
        let final_flag = parse_final(_interp, b.take(3), false)?;
        lowlevel::utf_16_ex_decode_impl(_interp, &input, &errors, bo, final_flag)
    }

    fn utf_16_decode(args) -> Result<Value> {
        let s = fn_sig("utf_16_decode", &["input", "errors", "final"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let final_flag = parse_final(_interp, b.take(2), false)?;
        lowlevel::utf_16_decode_impl(_interp, &input, &errors, 0, final_flag)
    }

    fn utf_16_le_decode(args) -> Result<Value> {
        let s = fn_sig("utf_16_le_decode", &["input", "errors", "final"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let final_flag = parse_final(_interp, b.take(2), false)?;
        lowlevel::utf_16_decode_impl(_interp, &input, &errors, -1, final_flag)
    }

    fn utf_16_be_decode(args) -> Result<Value> {
        let s = fn_sig("utf_16_be_decode", &["input", "errors", "final"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let final_flag = parse_final(_interp, b.take(2), false)?;
        lowlevel::utf_16_decode_impl(_interp, &input, &errors, 1, final_flag)
    }

    fn utf_32_encode(args) -> Result<Value> {
        let s = fn_sig("utf_32_encode", &["input", "errors", "byteorder"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let bo = parse_byteorder(b.take(2), 0)?;
        lowlevel::utf_32_encode_impl(_interp, &input, &errors, bo, "utf-32", "utf_32_encode")
    }

    fn utf_32_le_encode(args) -> Result<Value> {
        let s = fn_sig("utf_32_le_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_32_encode_impl(_interp, &input, &errors, -1, "utf-32-le", "utf_32_le_encode")
    }

    fn utf_32_be_encode(args) -> Result<Value> {
        let s = fn_sig("utf_32_be_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_32_encode_impl(_interp, &input, &errors, 1, "utf-32-be", "utf_32_be_encode")
    }

    fn utf_32_ex_decode(args) -> Result<Value> {
        let s = fn_sig(
            "utf_32_ex_decode",
            &["input", "errors", "byteorder", "final"],
            3,
            false,
        );
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let bo = parse_byteorder(b.take(2), 0)?;
        let final_flag = parse_final(_interp, b.take(3), false)?;
        lowlevel::utf_32_ex_decode_impl(_interp, &input, &errors, bo, final_flag)
    }

    fn utf_32_decode(args) -> Result<Value> {
        let s = fn_sig("utf_32_decode", &["input", "errors", "final"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let final_flag = parse_final(_interp, b.take(2), false)?;
        lowlevel::utf_32_decode_impl(_interp, &input, &errors, 0, final_flag)
    }

    fn utf_32_le_decode(args) -> Result<Value> {
        let s = fn_sig("utf_32_le_decode", &["input", "errors", "final"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let final_flag = parse_final(_interp, b.take(2), false)?;
        lowlevel::utf_32_decode_impl(_interp, &input, &errors, -1, final_flag)
    }

    fn utf_32_be_decode(args) -> Result<Value> {
        let s = fn_sig("utf_32_be_decode", &["input", "errors", "final"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let final_flag = parse_final(_interp, b.take(2), false)?;
        lowlevel::utf_32_decode_impl(_interp, &input, &errors, 1, final_flag)
    }

    fn raw_unicode_escape_encode(args) -> Result<Value> {
        let _ = _interp;
        let s = fn_sig("raw_unicode_escape_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let _ = support::check_errors_arg(b.take(1))?;
        lowlevel::raw_unicode_escape_encode_impl(&input)
    }

    fn raw_unicode_escape_decode(args) -> Result<Value> {
        let s = fn_sig("raw_unicode_escape_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::raw_unicode_escape_decode_impl(_interp, &input, &errors)
    }

    fn unicode_escape_encode(args) -> Result<Value> {
        let _ = _interp;
        let s = fn_sig("unicode_escape_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let _ = support::check_errors_arg(b.take(1))?;
        lowlevel::unicode_escape_encode_impl(&input)
    }

    fn unicode_escape_decode(args) -> Result<Value> {
        let s = fn_sig("unicode_escape_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::unicode_escape_decode_impl(_interp, &input, &errors)
    }

    fn utf_7_encode(args) -> Result<Value> {
        let _ = _interp;
        let s = fn_sig("utf_7_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let _ = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_7_encode_impl(&input)
    }

    fn utf_7_decode(args) -> Result<Value> {
        let s = fn_sig("utf_7_decode", &["input", "errors", "final"], 2, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let final_flag = parse_final(_interp, b.take(2), false)?;
        lowlevel::utf_7_decode_impl(_interp, &input, &errors, final_flag)
    }

    #[cfg(windows)]
    fn code_page_encode(args) -> Result<Value> {
        let pos = win_codepage::check_pos_only("code_page_encode", args, 2, 3)?;
        let cp = win_codepage::parse_code_page(_interp, &pos[0].value, "code_page_encode")?;
        let errors = win_codepage::check_errors_pos(
            pos.get(2).map(|a| &a.value),
            "code_page_encode",
            3,
        )?;
        win_codepage::code_page_encode_impl(
            _interp,
            cp,
            &pos[1].value,
            &errors,
            "code_page_encode",
            2,
        )
    }

    #[cfg(windows)]
    fn code_page_decode(args) -> Result<Value> {
        let pos = win_codepage::check_pos_only("code_page_decode", args, 2, 4)?;
        let cp = win_codepage::parse_code_page(_interp, &pos[0].value, "code_page_decode")?;
        let errors = win_codepage::check_errors_pos(
            pos.get(2).map(|a| &a.value),
            "code_page_decode",
            3,
        )?;
        let final_flag = parse_final(_interp, pos.get(3).map(|a| a.value.clone()), false)?;
        win_codepage::code_page_decode_impl(_interp, cp, &pos[1].value, &errors, final_flag)
    }

    #[cfg(windows)]
    fn mbcs_encode(args) -> Result<Value> {
        let pos = win_codepage::check_pos_only("mbcs_encode", args, 1, 2)?;
        let errors = win_codepage::check_errors_pos(
            pos.get(1).map(|a| &a.value),
            "mbcs_encode",
            2,
        )?;
        win_codepage::mbcs_encode_impl(_interp, &pos[0].value, &errors)
    }

    #[cfg(windows)]
    fn mbcs_decode(args) -> Result<Value> {
        let pos = win_codepage::check_pos_only("mbcs_decode", args, 1, 3)?;
        let errors = win_codepage::check_errors_pos(
            pos.get(1).map(|a| &a.value),
            "mbcs_decode",
            2,
        )?;
        let final_flag = parse_final(_interp, pos.get(2).map(|a| a.value.clone()), false)?;
        win_codepage::mbcs_decode_impl(_interp, &pos[0].value, &errors, final_flag)
    }

    #[cfg(windows)]
    fn oem_encode(args) -> Result<Value> {
        let pos = win_codepage::check_pos_only("oem_encode", args, 1, 2)?;
        let errors = win_codepage::check_errors_pos(
            pos.get(1).map(|a| &a.value),
            "oem_encode",
            2,
        )?;
        win_codepage::oem_encode_impl(_interp, &pos[0].value, &errors)
    }

    #[cfg(windows)]
    fn oem_decode(args) -> Result<Value> {
        let pos = win_codepage::check_pos_only("oem_decode", args, 1, 3)?;
        let errors = win_codepage::check_errors_pos(
            pos.get(1).map(|a| &a.value),
            "oem_decode",
            2,
        )?;
        let final_flag = parse_final(_interp, pos.get(2).map(|a| a.value.clone()), false)?;
        win_codepage::oem_decode_impl(_interp, &pos[0].value, &errors, final_flag)
    }

    // ── Hidden Internal Helpers (removed from `codecs.__dict__` on load) ─────

    fn _surrogateescape_errors(args) -> Result<Value> {
        let s = fn_sig("surrogateescape", &["exception"], 0, false);
        let mut b = bind(&s, args)?;
        errors::surrogateescape_errors_impl(_interp, b.take(0).unwrap())
    }

    fn _surrogatepass_errors(args) -> Result<Value> {
        let s = fn_sig("surrogatepass", &["exception"], 0, false);
        let mut b = bind(&s, args)?;
        errors::surrogatepass_errors_impl(_interp, b.take(0).unwrap())
    }

    fn _builtin_search_function(args) -> Result<Value> {
        let s = fn_sig("_builtin_search_function", &["encoding"], 0, false);
        let mut b = bind(&s, args)?;
        registry::builtin_search_function_impl(_interp, &b.take(0).unwrap())
    }

    fn _utf_8_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_8_decode_impl(_interp, &input, &errors, true)
    }

    fn _utf_8_sig_encode(args) -> Result<Value> {
        let s = fn_sig("encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_8_sig_encode_impl(_interp, &input, &errors)
    }

    fn _utf_8_sig_decode(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_8_sig_decode_impl(_interp, &input, &errors)
    }

    fn _utf_16_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_16_decode_impl(_interp, &input, &errors, 0, true)
    }

    fn _utf_16_le_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_16_decode_impl(_interp, &input, &errors, -1, true)
    }

    fn _utf_16_be_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_16_decode_impl(_interp, &input, &errors, 1, true)
    }

    fn _utf_32_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_32_decode_impl(_interp, &input, &errors, 0, true)
    }

    fn _utf_32_le_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_32_decode_impl(_interp, &input, &errors, -1, true)
    }

    fn _utf_32_be_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_32_decode_impl(_interp, &input, &errors, 1, true)
    }

    fn _utf_7_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::utf_7_decode_impl(_interp, &input, &errors, true)
    }

    #[cfg(windows)]
    fn _mbcs_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        win_codepage::mbcs_decode_impl(_interp, &input, &errors, true)
    }

    #[cfg(windows)]
    fn _oem_decode_final(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        win_codepage::oem_decode_impl(_interp, &input, &errors, true)
    }

    fn _cp1252_encode(args) -> Result<Value> {
        let s = fn_sig("encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::cp1252_encode_impl(_interp, &input, &errors)
    }

    fn _cp1252_decode(args) -> Result<Value> {
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::cp1252_decode_impl(_interp, &input, &errors)
    }

    fn _rot13_encode(args) -> Result<Value> {
        let _ = _interp;
        let s = fn_sig("encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::rot13_encode_impl(&input, &errors)
    }

    fn _rot13_decode(args) -> Result<Value> {
        let _ = _interp;
        let s = fn_sig("decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::rot13_encode_impl(&input, &errors)
    }

    fn _hex_encode(args) -> Result<Value> {
        let s = fn_sig("hex_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::hex_encode_impl(_interp, &input, &errors)
    }

    fn _hex_decode(args) -> Result<Value> {
        let s = fn_sig("hex_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::hex_decode_impl(_interp, &input, &errors)
    }

    fn _base64_encode(args) -> Result<Value> {
        let s = fn_sig("base64_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::base64_encode_impl(_interp, &input, &errors)
    }

    fn _base64_decode(args) -> Result<Value> {
        let s = fn_sig("base64_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::base64_decode_impl(_interp, &input, &errors)
    }

    fn _zlib_encode(args) -> Result<Value> {
        let s = fn_sig("zlib_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::zlib_encode_impl(_interp, &input, &errors)
    }

    fn _zlib_decode(args) -> Result<Value> {
        let s = fn_sig("zlib_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::zlib_decode_impl(_interp, &input, &errors)
    }

    fn _bz2_encode(args) -> Result<Value> {
        let s = fn_sig("bz2_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::bz2_encode_impl(_interp, &input, &errors)
    }

    fn _bz2_decode(args) -> Result<Value> {
        let s = fn_sig("bz2_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::bz2_decode_impl(_interp, &input, &errors)
    }

    fn _quopri_encode(args) -> Result<Value> {
        let s = fn_sig("quopri_encode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::quopri_encode_impl(_interp, &input, &errors)
    }

    fn _quopri_decode(args) -> Result<Value> {
        let s = fn_sig("quopri_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::quopri_decode_impl(_interp, &input, &errors)
    }

    fn _uu_encode(args) -> Result<Value> {
        let s = fn_sig(
            "uu_encode",
            &["input", "errors", "filename", "mode"],
            3,
            false,
        );
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        let filename_val = b.take_or(2, || Value::string("<data>"));
        let filename = support::extract_str(&filename_val).unwrap_or_else(|| "<data>".to_string());
        let mode_val = b.take_or(3, || Value::int(0o666));
        let mode = support::extract_int(&mode_val).unwrap_or(0o666);
        lowlevel::uu_encode_impl(_interp, &input, &errors, &filename, mode)
    }

    fn _uu_decode(args) -> Result<Value> {
        let s = fn_sig("uu_decode", &["input", "errors"], 1, false);
        let mut b = bind(&s, args)?;
        let input = b.take(0).unwrap();
        let errors = support::check_errors_arg(b.take(1))?;
        lowlevel::uu_decode_impl(_interp, &input, &errors)
    }
}
