// `io` module — `io.StringIO` and `io.BytesIO` in-memory stream classes.
//
// Both classes mirror the CPython `io` module's text / bytes in-memory
// buffer interfaces.  State lives in Python-level instance attributes:
//
// - `_buf`    (str / bytes) — the full buffer contents.
// - `_pos`    (int)         — current read/write cursor (byte offset for
//                            bytes; character offset for text).
// - `_closed` (bool)        — True once `close()` has been called.
// - `_nl`, `_seen` (StringIO only) — the `newline` mode and the line endings
//                            observed so far (feeds the `newlines` property).
//
// This file is the thin Python-registration facade. Concrete stream methods,
// shared stream-state helpers, buffer policies, and ABC injection live in
// child modules under `bodies/io/`.
//
// Reference: <https://docs.python.org/3/library/io.html>

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;
use pyrust_derive::pyrust_module;

#[path = "io/base_classes.rs"]
mod base_classes;
#[path = "io/buffered.rs"]
mod buffered;
#[path = "io/bytes_buffer.rs"]
mod bytes_buffer;
#[path = "io/bytes_io.rs"]
mod bytes_io;
#[path = "io/classes.rs"]
pub(crate) mod classes;
#[path = "io/derived_bases.rs"]
mod derived_bases;
#[path = "io/docs.rs"]
mod docs;
#[path = "io/file_io.rs"]
mod file_io;
#[path = "io/iobase.rs"]
mod iobase;
#[path = "io/newline_decoder.rs"]
mod newline_decoder;
#[path = "io/open.rs"]
pub(crate) mod open;
#[path = "io/open_helpers.rs"]
mod open_helpers;
#[path = "io/string_buffer.rs"]
mod string_buffer;
#[path = "io/string_io.rs"]
mod string_io;
#[path = "io/text_codec.rs"]
mod text_codec;
#[path = "io/text_io.rs"]
mod text_io;

/// Whether the `for`-loop native step published under `next_name` reproduces
/// `__next__` for instances of `class`.  `StringIO`'s step reads the buffer
/// directly, which CPython only does for the exact type; a subclass iterates
/// through `self.readline()` so an overriding `readline` must run.
pub(crate) fn loop_step_admits_class(next_name: &str, class: &crate::value::PyClass) -> bool {
    Some(next_name) != string_buffer::STRINGIO_STATE_OPS.loop_step_next_name
        || class.error_name == Some("_io.StringIO")
}

/// Post-build wiring for the `io` module (see `finalization.rs`).
pub(crate) fn prepare_module(interp: &mut crate::interpreter::Interpreter, module: &Value) {
    bytes_io::register_fast_init();
    string_io::register_fast_init();
    base_classes::prepare_module(interp, module);
}

/// Docstrings of the base classes' native methods (`io.IOBase.close`).
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

use self::open_helpers::{
    get_pos, set_pos, stream_bool_query, stream_close, stream_closed, stream_enter, stream_exit,
    stream_fileno, stream_iter, stream_repr, stream_tell,
};

pyrust_module! {
    constants {
        // CPython 3.12.3 `io.__all__` (`Lib/io.py`).
        "__all__" => Value::list(vec![
            Value::string("BlockingIOError"),
            Value::string("open"),
            Value::string("open_code"),
            Value::string("IOBase"),
            Value::string("RawIOBase"),
            Value::string("FileIO"),
            Value::string("BytesIO"),
            Value::string("StringIO"),
            Value::string("BufferedIOBase"),
            Value::string("BufferedReader"),
            Value::string("BufferedWriter"),
            Value::string("BufferedRWPair"),
            Value::string("BufferedRandom"),
            Value::string("TextIOBase"),
            Value::string("TextIOWrapper"),
            Value::string("UnsupportedOperation"),
            Value::string("SEEK_SET"),
            Value::string("SEEK_CUR"),
            Value::string("SEEK_END"),
            Value::string("DEFAULT_BUFFER_SIZE"),
            Value::string("text_encoding"),
            Value::string("IncrementalNewlineDecoder"),
        ]),
        // Seek-whence constants.
        "SEEK_SET" => Value::int(0),
        "SEEK_CUR" => Value::int(1),
        "SEEK_END" => Value::int(2),
        // Default buffer size used by the buffered I/O classes (CPython: 8192).
        "DEFAULT_BUFFER_SIZE" => Value::int(8192),
    }

    // The abstract base classes, carrying the methods of CPython's C-level
    // `_io._IOBase` family (`iobase.rs`, `derived_bases.rs`).
    // `base_classes::prepare_module` makes them `abc.ABCMeta` instances, tags
    // them with `__module__ == "io"` and publishes `io.open`.
    class IOBase {
        constants {
            "__doc__" => Value::string(base_classes::IOBASE_DOC),
        }

        fn seek(args) -> Result<Value> {
            iobase::seek(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            iobase::tell(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            iobase::truncate(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            iobase::flush(_interp, args)
        }

        fn close(args) -> Result<Value> {
            iobase::close(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            let _ = _interp;
            iobase::always_false(args, "seekable")
        }

        fn readable(args) -> Result<Value> {
            let _ = _interp;
            iobase::always_false(args, "readable")
        }

        fn writable(args) -> Result<Value> {
            let _ = _interp;
            iobase::always_false(args, "writable")
        }

        fn _checkClosed(args) -> Result<Value> {
            iobase::check_closed_method(_interp, args)
        }

        fn _checkSeekable(args) -> Result<Value> {
            iobase::check_capability(
                _interp,
                args,
                "_checkSeekable",
                "seekable",
                "File or stream is not seekable.",
            )
        }

        fn _checkReadable(args) -> Result<Value> {
            iobase::check_capability(
                _interp,
                args,
                "_checkReadable",
                "readable",
                "File or stream is not readable.",
            )
        }

        fn _checkWritable(args) -> Result<Value> {
            iobase::check_capability(
                _interp,
                args,
                "_checkWritable",
                "writable",
                "File or stream is not writable.",
            )
        }

        fn fileno(args) -> Result<Value> {
            iobase::fileno(_interp, args)
        }

        fn isatty(args) -> Result<Value> {
            iobase::isatty(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            iobase::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            iobase::exit(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            iobase::readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            iobase::readlines(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            iobase::writelines(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            iobase::iter(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            iobase::next(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            iobase::del(_interp, args)
        }

        #[getter("closed")]
        fn get_closed(args) -> Result<Value> {
            iobase::closed_get(_interp, args)
        }

        #[setter("closed")]
        fn set_closed(_args) -> Result<Value> {
            iobase::not_writable(iobase::Base::Io, "closed")
        }
    }

    class RawIOBase : "IOBase" {
        constants {
            "__doc__" => Value::string(base_classes::RAWIOBASE_DOC),
        }

        fn read(args) -> Result<Value> {
            derived_bases::raw_read(_interp, args)
        }

        fn readall(args) -> Result<Value> {
            derived_bases::raw_readall(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            let _ = _interp;
            derived_bases::raw_not_implemented(args, "readinto")
        }

        fn write(args) -> Result<Value> {
            let _ = _interp;
            derived_bases::raw_not_implemented(args, "write")
        }
    }

    class BufferedIOBase : "IOBase" {
        constants {
            "__doc__" => Value::string(base_classes::BUFFEREDIOBASE_DOC),
        }

        fn detach(args) -> Result<Value> {
            derived_bases::detach(_interp, args, iobase::Base::Buffered)
        }

        fn read(args) -> Result<Value> {
            derived_bases::sized_unsupported(_interp, args, iobase::Base::Buffered, "read")
        }

        fn read1(args) -> Result<Value> {
            derived_bases::sized_unsupported(_interp, args, iobase::Base::Buffered, "read1")
        }

        fn readinto(args) -> Result<Value> {
            derived_bases::buffered_readinto(_interp, args, false)
        }

        fn readinto1(args) -> Result<Value> {
            derived_bases::buffered_readinto(_interp, args, true)
        }

        fn write(args) -> Result<Value> {
            derived_bases::buffered_write(_interp, args)
        }
    }

    class TextIOBase : "IOBase" {
        constants {
            "__doc__" => Value::string(base_classes::TEXTIOBASE_DOC),
        }

        fn detach(args) -> Result<Value> {
            derived_bases::detach(_interp, args, iobase::Base::Text)
        }

        fn read(args) -> Result<Value> {
            derived_bases::sized_unsupported(_interp, args, iobase::Base::Text, "read")
        }

        fn readline(args) -> Result<Value> {
            derived_bases::sized_unsupported(_interp, args, iobase::Base::Text, "readline")
        }

        fn write(args) -> Result<Value> {
            derived_bases::text_write(_interp, args)
        }

        #[getter("encoding")]
        fn get_encoding(args) -> Result<Value> {
            let _ = _interp;
            derived_bases::text_none_attribute(args, "encoding")
        }

        #[setter("encoding")]
        fn set_encoding(_args) -> Result<Value> {
            iobase::not_writable(iobase::Base::Text, "encoding")
        }

        #[getter("errors")]
        fn get_errors(args) -> Result<Value> {
            let _ = _interp;
            derived_bases::text_none_attribute(args, "errors")
        }

        #[setter("errors")]
        fn set_errors(_args) -> Result<Value> {
            iobase::not_writable(iobase::Base::Text, "errors")
        }

        #[getter("newlines")]
        fn get_newlines(args) -> Result<Value> {
            let _ = _interp;
            derived_bases::text_none_attribute(args, "newlines")
        }

        #[setter("newlines")]
        fn set_newlines(_args) -> Result<Value> {
            iobase::not_writable(iobase::Base::Text, "newlines")
        }
    }

    class StringIO : "TextIOBase" {
        /// `StringIO(initial_value='', newline='\n')` — creates an in-memory text stream.
        /// <https://docs.python.org/3/library/io.html#io.StringIO>
        fn __init__(args) -> Result<Value> {
            let _ = _interp;
            string_io::init(args, FN_NAME)
        }

        fn read(args) -> Result<Value> {
            let _ = _interp;
            string_io::read(args, FN_NAME)
        }

        fn readline(args) -> Result<Value> {
            let _ = _interp;
            string_io::readline(args, FN_NAME)
        }

        fn readlines(args) -> Result<Value> {
            let _ = _interp;
            string_io::readlines(args, FN_NAME)
        }

        fn write(args) -> Result<Value> {
            let _ = _interp;
            string_io::write(args, FN_NAME)
        }

        fn getvalue(args) -> Result<Value> {
            let _ = _interp;
            string_io::getvalue(args, FN_NAME)
        }

        fn seek(args) -> Result<Value> {
            let _ = _interp;
            string_io::seek(args, FN_NAME)
        }

        fn tell(args) -> Result<Value> {
            let _ = _interp;
            stream_tell(args, FN_NAME, false)
        }

        fn truncate(args) -> Result<Value> {
            let _ = _interp;
            string_io::truncate(args, FN_NAME)
        }

        fn close(args) -> Result<Value> {
            let _ = _interp;
            stream_close(args, FN_NAME)
        }

        fn __enter__(args) -> Result<Value> {
            let _ = _interp;
            stream_enter(args, FN_NAME)
        }

        fn __exit__(args) -> Result<Value> {
            let _ = _interp;
            stream_exit(args, FN_NAME)
        }

        fn writelines(args) -> Result<Value> {
            string_io::writelines(_interp, args, FN_NAME)
        }

        fn seekable(args) -> Result<Value> {
            let _ = _interp;
            stream_bool_query(args, FN_NAME, false, true)
        }

        fn readable(args) -> Result<Value> {
            let _ = _interp;
            stream_bool_query(args, FN_NAME, false, true)
        }

        fn writable(args) -> Result<Value> {
            let _ = _interp;
            stream_bool_query(args, FN_NAME, false, true)
        }

        fn flush(args) -> Result<Value> {
            let _ = _interp;
            string_io::flush(args, FN_NAME)
        }

        fn isatty(args) -> Result<Value> {
            let _ = _interp;
            stream_bool_query(args, FN_NAME, true, false)
        }

        fn fileno(args) -> Result<Value> {
            let _ = _interp;
            stream_fileno(args, FN_NAME)
        }

        fn closed(args) -> Result<Value> {
            let _ = _interp;
            stream_closed(args, FN_NAME)
        }

        fn __iter__(args) -> Result<Value> {
            let _ = _interp;
            stream_iter(args, FN_NAME)
        }

        fn __next__(args) -> Result<Value> {
            string_io::next(_interp, args, FN_NAME)
        }

        fn __repr__(args) -> Result<Value> {
            let _ = _interp;
            stream_repr(args, FN_NAME, "_io.StringIO")
        }

        fn __getstate__(args) -> Result<Value> {
            string_io::getstate(_interp, args, FN_NAME)
        }

        fn __setstate__(args) -> Result<Value> {
            string_io::setstate(_interp, args, FN_NAME)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            string_io::reduce_ex(_interp, args, FN_NAME)
        }

        // `newlines` / `line_buffering` are `_io.StringIO` getsets;
        // `encoding` / `errors` come from `_io._TextIOBase`. All are read-only.

        #[getter("newlines")]
        fn get_newlines(args) -> Result<Value> {
            let _ = _interp;
            string_io::get_newlines(args, "newlines")
        }

        #[setter("newlines")]
        fn set_newlines(_args) -> Result<Value> {
            string_io::not_writable("newlines", "_io.StringIO")
        }

        #[getter("line_buffering")]
        fn get_line_buffering(args) -> Result<Value> {
            let _ = _interp;
            string_io::get_line_buffering(args, "line_buffering")
        }

        #[setter("line_buffering")]
        fn set_line_buffering(_args) -> Result<Value> {
            string_io::not_writable("line_buffering", "_io.StringIO")
        }

        #[getter("encoding")]
        fn get_encoding(args) -> Result<Value> {
            let _ = _interp;
            string_io::get_none_attribute(args, "encoding")
        }

        #[setter("encoding")]
        fn set_encoding(_args) -> Result<Value> {
            string_io::not_writable("encoding", "_io._TextIOBase")
        }

        #[getter("errors")]
        fn get_errors(args) -> Result<Value> {
            let _ = _interp;
            string_io::get_none_attribute(args, "errors")
        }

        #[setter("errors")]
        fn set_errors(_args) -> Result<Value> {
            string_io::not_writable("errors", "_io._TextIOBase")
        }
    }

    class BytesIO : "BufferedIOBase" {
        /// `BytesIO(initial_bytes=b'')` — creates an in-memory bytes stream.
        /// <https://docs.python.org/3/library/io.html#io.BytesIO>
        fn __init__(args) -> Result<Value> {
            bytes_io::init(_interp, args, FN_NAME)
        }

        fn read(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::read(args, FN_NAME)
        }

        fn readline(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::readline(args, FN_NAME)
        }

        fn readlines(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::readlines(args, FN_NAME)
        }

        fn write(args) -> Result<Value> {
            bytes_io::write(_interp, args, FN_NAME)
        }

        fn getvalue(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::getvalue(args, FN_NAME)
        }

        fn getbuffer(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::getbuffer(args, FN_NAME)
        }

        fn seek(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::seek(args, FN_NAME)
        }

        fn tell(args) -> Result<Value> {
            let _ = _interp;
            stream_tell(args, FN_NAME, true)
        }

        fn truncate(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::truncate(args, FN_NAME)
        }

        fn close(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::close(args, FN_NAME)
        }

        fn __enter__(args) -> Result<Value> {
            let _ = _interp;
            stream_enter(args, FN_NAME)
        }

        fn __exit__(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::exit(args, FN_NAME)
        }

        fn writelines(args) -> Result<Value> {
            bytes_io::writelines(_interp, args, FN_NAME)
        }

        fn readinto(args) -> Result<Value> {
            bytes_io::readinto(_interp, args, FN_NAME)
        }

        fn readinto1(args) -> Result<Value> {
            bytes_io::readinto1(_interp, args, FN_NAME)
        }

        fn read1(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::read(args, FN_NAME)
        }

        fn seekable(args) -> Result<Value> {
            let _ = _interp;
            stream_bool_query(args, FN_NAME, true, true)
        }

        fn readable(args) -> Result<Value> {
            let _ = _interp;
            stream_bool_query(args, FN_NAME, true, true)
        }

        fn writable(args) -> Result<Value> {
            let _ = _interp;
            stream_bool_query(args, FN_NAME, true, true)
        }

        fn flush(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::flush(args, FN_NAME)
        }

        fn isatty(args) -> Result<Value> {
            let _ = _interp;
            stream_bool_query(args, FN_NAME, true, false)
        }

        fn fileno(args) -> Result<Value> {
            let _ = _interp;
            stream_fileno(args, FN_NAME)
        }

        fn closed(args) -> Result<Value> {
            let _ = _interp;
            stream_closed(args, FN_NAME)
        }

        fn __iter__(args) -> Result<Value> {
            let _ = _interp;
            stream_iter(args, FN_NAME)
        }

        fn __next__(args) -> Result<Value> {
            let _ = _interp;
            bytes_io::next(args, FN_NAME)
        }

        fn __repr__(args) -> Result<Value> {
            let _ = _interp;
            stream_repr(args, FN_NAME, "_io.BytesIO")
        }

        fn __getstate__(args) -> Result<Value> {
            bytes_io::getstate(_interp, args, FN_NAME)
        }

        fn __setstate__(args) -> Result<Value> {
            bytes_io::setstate(_interp, args, FN_NAME)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            bytes_io::reduce_ex(_interp, args, FN_NAME)
        }
    }

    // ── The concrete classes of `_io` (CPython's `Modules/_io/*.c`) ──────────
    // `base_classes::prepare_module` registers them (`classes.rs`), gives them
    // their `_io.` type names and makes their getsets read-only properties.

    class FileIO : "RawIOBase" {
        constants {
            "_finalizing" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            file_io::init(_interp, args)
        }

        fn read(args) -> Result<Value> {
            file_io::read(_interp, args)
        }

        fn readall(args) -> Result<Value> {
            file_io::readall(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            file_io::readinto(_interp, args)
        }

        fn write(args) -> Result<Value> {
            file_io::write(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            file_io::seek(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            file_io::tell(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            file_io::truncate(_interp, args)
        }

        fn close(args) -> Result<Value> {
            file_io::close(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            file_io::seekable(_interp, args)
        }

        fn readable(args) -> Result<Value> {
            file_io::readable(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            file_io::writable(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            file_io::fileno(_interp, args)
        }

        fn isatty(args) -> Result<Value> {
            file_io::isatty(_interp, args)
        }

        fn _dealloc_warn(args) -> Result<Value> {
            file_io::dealloc_warn(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __repr__(args) -> Result<Value> {
            file_io::repr(_interp, args)
        }

        #[getter("closed")]
        fn get_closed(args) -> Result<Value> {
            let _ = _interp;
            file_io::closed_get(&args[0].value)
        }

        #[setter("closed")]
        fn set_closed(_args) -> Result<Value> {
            string_io::not_writable("closed", "_io.FileIO")
        }

        #[getter("closefd")]
        fn get_closefd(args) -> Result<Value> {
            let _ = _interp;
            file_io::closefd_get(&args[0].value)
        }

        #[setter("closefd")]
        fn set_closefd(_args) -> Result<Value> {
            string_io::not_writable("closefd", "_io.FileIO")
        }

        #[getter("mode")]
        fn get_mode(args) -> Result<Value> {
            let _ = _interp;
            file_io::mode_get(&args[0].value)
        }

        #[setter("mode")]
        fn set_mode(_args) -> Result<Value> {
            string_io::not_writable("mode", "_io.FileIO")
        }

        #[getter("_blksize")]
        fn get_blksize(args) -> Result<Value> {
            let _ = _interp;
            file_io::blksize_get(&args[0].value)
        }

        #[setter("_blksize")]
        fn set_blksize(args) -> Result<Value> {
            match args.get(1) {
                Some(value) => file_io::blksize_set(_interp, &args[0].value, &value.value),
                None => classes::cannot_delete_member(),
            }
        }
    }

    class BufferedReader : "BufferedIOBase" {
        constants {
            "_finalizing" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            buffered::reader_init(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            buffered::detach(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            buffered::simple_flush(_interp, args)
        }

        fn close(args) -> Result<Value> {
            buffered::close(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            buffered::forward(_interp, args, "seekable")
        }

        fn readable(args) -> Result<Value> {
            buffered::forward(_interp, args, "readable")
        }

        fn fileno(args) -> Result<Value> {
            buffered::forward(_interp, args, "fileno")
        }

        fn isatty(args) -> Result<Value> {
            buffered::forward(_interp, args, "isatty")
        }

        fn _dealloc_warn(args) -> Result<Value> {
            buffered::dealloc_warn(_interp, args)
        }

        fn read(args) -> Result<Value> {
            buffered::read(_interp, args)
        }

        fn peek(args) -> Result<Value> {
            buffered::peek(_interp, args)
        }

        fn read1(args) -> Result<Value> {
            buffered::read1(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            buffered::readinto(_interp, args)
        }

        fn readinto1(args) -> Result<Value> {
            buffered::readinto1(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            buffered::readline(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            buffered::seek(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            buffered::tell(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            buffered::truncate(_interp, args)
        }

        fn __sizeof__(args) -> Result<Value> {
            buffered::sizeof(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __next__(args) -> Result<Value> {
            buffered::next(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            buffered::repr(_interp, args)
        }

        #[getter("raw")]
        fn get_raw(args) -> Result<Value> {
            let _ = _interp;
            buffered::raw_get(&args[0].value)
        }

        #[setter("raw")]
        fn set_raw(_args) -> Result<Value> {
            classes::readonly_member()
        }

        #[getter("closed")]
        fn get_closed(args) -> Result<Value> {
            buffered::raw_attribute(_interp, &args[0].value, "closed")
        }

        #[setter("closed")]
        fn set_closed(_args) -> Result<Value> {
            string_io::not_writable("closed", "_io.BufferedReader")
        }

        #[getter("name")]
        fn get_name(args) -> Result<Value> {
            buffered::raw_attribute(_interp, &args[0].value, "name")
        }

        #[setter("name")]
        fn set_name(_args) -> Result<Value> {
            string_io::not_writable("name", "_io.BufferedReader")
        }

        #[getter("mode")]
        fn get_mode(args) -> Result<Value> {
            buffered::raw_attribute(_interp, &args[0].value, "mode")
        }

        #[setter("mode")]
        fn set_mode(_args) -> Result<Value> {
            string_io::not_writable("mode", "_io.BufferedReader")
        }
    }

    class BufferedWriter : "BufferedIOBase" {
        constants {
            "_finalizing" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            buffered::writer_init(_interp, args)
        }

        fn close(args) -> Result<Value> {
            buffered::close(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            buffered::detach(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            buffered::forward(_interp, args, "seekable")
        }

        fn writable(args) -> Result<Value> {
            buffered::forward(_interp, args, "writable")
        }

        fn fileno(args) -> Result<Value> {
            buffered::forward(_interp, args, "fileno")
        }

        fn isatty(args) -> Result<Value> {
            buffered::forward(_interp, args, "isatty")
        }

        fn _dealloc_warn(args) -> Result<Value> {
            buffered::dealloc_warn(_interp, args)
        }

        fn write(args) -> Result<Value> {
            buffered::write(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            buffered::truncate(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            buffered::flush(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            buffered::seek(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            buffered::tell(_interp, args)
        }

        fn __sizeof__(args) -> Result<Value> {
            buffered::sizeof(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __repr__(args) -> Result<Value> {
            buffered::repr(_interp, args)
        }

        #[getter("raw")]
        fn get_raw(args) -> Result<Value> {
            let _ = _interp;
            buffered::raw_get(&args[0].value)
        }

        #[setter("raw")]
        fn set_raw(_args) -> Result<Value> {
            classes::readonly_member()
        }

        #[getter("closed")]
        fn get_closed(args) -> Result<Value> {
            buffered::raw_attribute(_interp, &args[0].value, "closed")
        }

        #[setter("closed")]
        fn set_closed(_args) -> Result<Value> {
            string_io::not_writable("closed", "_io.BufferedWriter")
        }

        #[getter("name")]
        fn get_name(args) -> Result<Value> {
            buffered::raw_attribute(_interp, &args[0].value, "name")
        }

        #[setter("name")]
        fn set_name(_args) -> Result<Value> {
            string_io::not_writable("name", "_io.BufferedWriter")
        }

        #[getter("mode")]
        fn get_mode(args) -> Result<Value> {
            buffered::raw_attribute(_interp, &args[0].value, "mode")
        }

        #[setter("mode")]
        fn set_mode(_args) -> Result<Value> {
            string_io::not_writable("mode", "_io.BufferedWriter")
        }
    }

    class BufferedRWPair : "BufferedIOBase" {
        fn __init__(args) -> Result<Value> {
            buffered::pair_init(_interp, args)
        }

        fn read(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, "read", false, false)
        }

        fn peek(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, "peek", false, false)
        }

        fn read1(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, "read1", false, false)
        }

        fn readinto(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, "readinto", false, false)
        }

        fn readinto1(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, "readinto1", false, false)
        }

        fn write(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, "write", true, false)
        }

        fn flush(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, "flush", true, true)
        }

        fn readable(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, "readable", false, true)
        }

        fn writable(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, "writable", true, true)
        }

        fn close(args) -> Result<Value> {
            buffered::pair_close(_interp, args)
        }

        fn isatty(args) -> Result<Value> {
            buffered::pair_isatty(_interp, args)
        }

        #[getter("closed")]
        fn get_closed(args) -> Result<Value> {
            buffered::pair_closed(_interp, &args[0].value)
        }

        #[setter("closed")]
        fn set_closed(_args) -> Result<Value> {
            string_io::not_writable("closed", "_io.BufferedRWPair")
        }
    }

    class BufferedRandom : "BufferedIOBase" {
        constants {
            "_finalizing" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            buffered::random_init(_interp, args)
        }

        fn close(args) -> Result<Value> {
            buffered::close(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            buffered::detach(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            buffered::forward(_interp, args, "seekable")
        }

        fn readable(args) -> Result<Value> {
            buffered::forward(_interp, args, "readable")
        }

        fn writable(args) -> Result<Value> {
            buffered::forward(_interp, args, "writable")
        }

        fn fileno(args) -> Result<Value> {
            buffered::forward(_interp, args, "fileno")
        }

        fn isatty(args) -> Result<Value> {
            buffered::forward(_interp, args, "isatty")
        }

        fn _dealloc_warn(args) -> Result<Value> {
            buffered::dealloc_warn(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            buffered::flush(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            buffered::seek(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            buffered::tell(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            buffered::truncate(_interp, args)
        }

        fn read(args) -> Result<Value> {
            buffered::read(_interp, args)
        }

        fn read1(args) -> Result<Value> {
            buffered::read1(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            buffered::readinto(_interp, args)
        }

        fn readinto1(args) -> Result<Value> {
            buffered::readinto1(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            buffered::readline(_interp, args)
        }

        fn peek(args) -> Result<Value> {
            buffered::peek(_interp, args)
        }

        fn write(args) -> Result<Value> {
            buffered::write(_interp, args)
        }

        fn __sizeof__(args) -> Result<Value> {
            buffered::sizeof(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __next__(args) -> Result<Value> {
            buffered::next(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            buffered::repr(_interp, args)
        }

        #[getter("raw")]
        fn get_raw(args) -> Result<Value> {
            let _ = _interp;
            buffered::raw_get(&args[0].value)
        }

        #[setter("raw")]
        fn set_raw(_args) -> Result<Value> {
            classes::readonly_member()
        }

        #[getter("closed")]
        fn get_closed(args) -> Result<Value> {
            buffered::raw_attribute(_interp, &args[0].value, "closed")
        }

        #[setter("closed")]
        fn set_closed(_args) -> Result<Value> {
            string_io::not_writable("closed", "_io.BufferedRandom")
        }

        #[getter("name")]
        fn get_name(args) -> Result<Value> {
            buffered::raw_attribute(_interp, &args[0].value, "name")
        }

        #[setter("name")]
        fn set_name(_args) -> Result<Value> {
            string_io::not_writable("name", "_io.BufferedRandom")
        }

        #[getter("mode")]
        fn get_mode(args) -> Result<Value> {
            buffered::raw_attribute(_interp, &args[0].value, "mode")
        }

        #[setter("mode")]
        fn set_mode(_args) -> Result<Value> {
            string_io::not_writable("mode", "_io.BufferedRandom")
        }
    }

    class TextIOWrapper : "TextIOBase" {
        constants {
            "_finalizing" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            text_io::init(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            text_io::detach(_interp, args)
        }

        fn reconfigure(args) -> Result<Value> {
            text_io::reconfigure(_interp, args)
        }

        fn write(args) -> Result<Value> {
            text_io::write(_interp, args)
        }

        fn read(args) -> Result<Value> {
            text_io::read(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            text_io::readline(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            text_io::flush(_interp, args)
        }

        fn close(args) -> Result<Value> {
            text_io::close(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            text_io::forward(_interp, args, "fileno")
        }

        fn seekable(args) -> Result<Value> {
            text_io::forward(_interp, args, "seekable")
        }

        fn readable(args) -> Result<Value> {
            text_io::forward(_interp, args, "readable")
        }

        fn writable(args) -> Result<Value> {
            text_io::forward(_interp, args, "writable")
        }

        fn isatty(args) -> Result<Value> {
            text_io::forward(_interp, args, "isatty")
        }

        fn seek(args) -> Result<Value> {
            text_io::seek(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            text_io::tell(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            text_io::truncate(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __reduce_ex__(args) -> Result<Value> {
            let _ = _interp;
            file_io::cannot_pickle(args)
        }

        fn __next__(args) -> Result<Value> {
            text_io::next(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            text_io::repr(_interp, args)
        }

        #[getter("encoding")]
        fn get_encoding(args) -> Result<Value> {
            let _ = _interp;
            text_io::member_get(&args[0].value, "encoding")
        }

        #[setter("encoding")]
        fn set_encoding(_args) -> Result<Value> {
            classes::readonly_member()
        }

        #[getter("buffer")]
        fn get_buffer(args) -> Result<Value> {
            let _ = _interp;
            text_io::member_get(&args[0].value, "buffer")
        }

        #[setter("buffer")]
        fn set_buffer(_args) -> Result<Value> {
            classes::readonly_member()
        }

        #[getter("line_buffering")]
        fn get_line_buffering(args) -> Result<Value> {
            let _ = _interp;
            text_io::member_get(&args[0].value, "line_buffering")
        }

        #[setter("line_buffering")]
        fn set_line_buffering(_args) -> Result<Value> {
            classes::readonly_member()
        }

        #[getter("write_through")]
        fn get_write_through(args) -> Result<Value> {
            let _ = _interp;
            text_io::member_get(&args[0].value, "write_through")
        }

        #[setter("write_through")]
        fn set_write_through(_args) -> Result<Value> {
            classes::readonly_member()
        }

        #[getter("name")]
        fn get_name(args) -> Result<Value> {
            text_io::name_get(_interp, &args[0].value)
        }

        #[setter("name")]
        fn set_name(_args) -> Result<Value> {
            string_io::not_writable("name", "_io.TextIOWrapper")
        }

        #[getter("closed")]
        fn get_closed(args) -> Result<Value> {
            text_io::closed_get(_interp, &args[0].value)
        }

        #[setter("closed")]
        fn set_closed(_args) -> Result<Value> {
            string_io::not_writable("closed", "_io.TextIOWrapper")
        }

        #[getter("newlines")]
        fn get_newlines(args) -> Result<Value> {
            let _ = _interp;
            text_io::newlines_get(&args[0].value)
        }

        #[setter("newlines")]
        fn set_newlines(_args) -> Result<Value> {
            string_io::not_writable("newlines", "_io.TextIOWrapper")
        }

        #[getter("errors")]
        fn get_errors(args) -> Result<Value> {
            let _ = _interp;
            text_io::errors_get(&args[0].value)
        }

        #[setter("errors")]
        fn set_errors(_args) -> Result<Value> {
            string_io::not_writable("errors", "_io.TextIOWrapper")
        }

        #[getter("_CHUNK_SIZE")]
        fn get_chunk_size(args) -> Result<Value> {
            let _ = _interp;
            text_io::chunk_size_get(&args[0].value)
        }

        #[setter("_CHUNK_SIZE")]
        fn set_chunk_size(args) -> Result<Value> {
            text_io::chunk_size_set(_interp, &args[0].value, args.get(1).map(|arg| &arg.value))
        }
    }

    class IncrementalNewlineDecoder {
        fn __init__(args) -> Result<Value> {
            newline_decoder::init(_interp, args)
        }

        fn decode(args) -> Result<Value> {
            newline_decoder::decode(_interp, args)
        }

        fn getstate(args) -> Result<Value> {
            newline_decoder::getstate(_interp, args)
        }

        fn setstate(args) -> Result<Value> {
            newline_decoder::setstate(_interp, args)
        }

        fn reset(args) -> Result<Value> {
            newline_decoder::reset(_interp, args)
        }

        #[getter("newlines")]
        fn get_newlines(args) -> Result<Value> {
            let _ = _interp;
            newline_decoder::newlines(&args[0].value)
        }

        #[setter("newlines")]
        fn set_newlines(_args) -> Result<Value> {
            string_io::not_writable("newlines", "_io.IncrementalNewlineDecoder")
        }
    }

    /// `io.text_encoding(encoding, stacklevel=2, /)`.
    fn text_encoding(args) -> Result<Value> {
        open::text_encoding(_interp, args)
    }

    /// `io.open_code(path)`: opens the provided file with the intent to
    /// import the contents; interchangeable with `open(path, 'rb')`.
    fn open_code(args) -> Result<Value> {
        let mut bound = crate::builtin_modules::threading::args::bind(
            &crate::builtin_modules::threading::args::sig("open_code", &["path"], 0),
            args,
        )?;
        let path = bound.req(0);
        if crate::builtin_modules::bz2::support::str_text(&path).is_none() {
            return Err(crate::error::PyError::named(
                "TypeError",
                format!(
                    "open_code() argument 'path' must be str, not {}",
                    crate::interpreter::value_type_name_str(&path)
                ),
            ));
        }
        let builtins = _interp.load_module("builtins")?;
        let open = _interp.get_attr(&builtins, "open")?;
        _interp.call_function_expanded(
            open,
            &[
                crate::interpreter::ExpandedCallArg { name: None, value: path },
                crate::interpreter::ExpandedCallArg { name: None, value: Value::string("rb") },
            ],
        )
    }
}
