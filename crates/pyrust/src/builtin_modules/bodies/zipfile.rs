// `zipfile` module — 100% native Rust port of CPython 3.12.3's `Lib/zipfile/`
// (issues #3186, #3650).
//
// Full ZIP archive reader and writer supporting ZIP_STORED, ZIP_DEFLATED,
// ZIP_BZIP2, ZIP_LZMA, ZIP64, traditional PKWARE decryption, streaming
// `ZipExtFile` / `_ZipWriteFile`, `ZipInfo`, `ZipFile`, `PyZipFile`,
// `CompleteDirs`, `FastLookup`, and `Path`. No Python-source injection.
//
// Reference: CPython 3.12.3 `Lib/zipfile/__init__.py` & `Lib/zipfile/_path/__init__.py`

#[path = "zipfile/compress.rs"]
mod compress;
#[path = "zipfile/crypto.rs"]
mod crypto;
#[path = "zipfile/docs.rs"]
mod docs;
#[path = "zipfile/format.rs"]
mod format;
#[path = "zipfile/path.rs"]
mod path;
#[path = "zipfile/streams.rs"]
mod streams;
#[path = "zipfile/support.rs"]
mod support;
#[path = "zipfile/zipfile_cls.rs"]
mod zipfile_cls;
#[path = "zipfile/zipinfo.rs"]
mod zipinfo;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use self::support::{
    BZIP2_VERSION, DD_SIGNATURE, DEFAULT_VERSION, LZMA_VERSION, MASK_COMPRESS_OPTION_1,
    MASK_COMPRESSED_PATCH, MASK_ENCRYPTED, MASK_STRONG_ENCRYPTION, MASK_USE_DATA_DESCRIPTOR,
    MASK_UTF_FILENAME, MAX_EXTRACT_VERSION, SIG_CENTRAL_DIR, SIG_END_CENTRAL_DIR,
    SIG_LOCAL_FILE_HEADER, SIG_ZIP64_END_CENTRAL_DIR, SIG_ZIP64_LOCATOR, SIZE_CENTRAL_DIR,
    SIZE_END_CENTRAL_DIR, SIZE_LOCAL_HEADER, SIZE_ZIP64_END_CENTRAL_DIR, SIZE_ZIP64_LOCATOR, State,
    ZIP_BZIP2, ZIP_DEFLATED, ZIP_FILECOUNT_LIMIT, ZIP_LZMA, ZIP_MAX_COMMENT, ZIP_STORED,
    ZIP64_LIMIT, ZIP64_VERSION, class_of, install_state,
};
use crate::builtin_modules::macros::link_class_bases;
use crate::error::Result;
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, Value};

const ALL: &[&str] = &[
    "BadZipFile",
    "BadZipfile",
    "error",
    "ZIP_STORED",
    "ZIP_DEFLATED",
    "ZIP_BZIP2",
    "ZIP_LZMA",
    "is_zipfile",
    "ZipInfo",
    "ZipFile",
    "PyZipFile",
    "LargeZipFile",
    "Path",
];

/// The docstring of a native `zipfile` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Wire exception metadata & aliases (`BadZipfile`, `error`), `io.BufferedIOBase`
/// bases for `ZipExtFile` / `_ZipWriteFile`, `compressor_names`, `__all__`, and
/// per-interpreter `gil_local!` state.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let io_mod = interp.load_module("io")?;
    let buffered_io_base = class_of(
        Some(interp.get_attr(&io_mod, "BufferedIOBase")?),
        "io.BufferedIOBase",
    )?;

    // Link ZipExtFile and _ZipWriteFile onto io.BufferedIOBase.
    for cls_name in ["ZipExtFile", "_ZipWriteFile"] {
        let cls = class_of(module.borrow().get_attr_value(cls_name), cls_name)?;
        link_class_bases(&cls, vec![Rc::clone(&buffered_io_base)]);
        cls.borrow_mut().bump_mutation_version();
    }

    // Hide `_ZipDecrypterObj` from module namespace and cache it in `gil_local!` State.
    let decrypter_cls = {
        let val = module.borrow_mut().attrs.shift_remove("_ZipDecrypterObj");
        class_of(val, "_ZipDecrypterObj")?
    };

    // Configure exception classes.
    let bad_zip_cls = class_of(module.borrow().get_attr_value("BadZipFile"), "BadZipFile")?;
    {
        let mut c = bad_zip_cls.borrow_mut();
        c.error_name = Some("zipfile.BadZipFile");
    }
    let large_zip_cls = class_of(
        module.borrow().get_attr_value("LargeZipFile"),
        "LargeZipFile",
    )?;
    {
        let mut c = large_zip_cls.borrow_mut();
        c.error_name = Some("zipfile.LargeZipFile");
        c.attrs
            .insert("__doc__".to_string(), Value::string(docs::LARGEZIPFILE_DOC));
    }

    // Build `compressor_names` dict and `__all__` list.
    let cnames = Value::dict(PyDict::default());
    cnames.dict_insert(PyKey::Int(ZIP_STORED), Value::string("store"))?;
    cnames.dict_insert(PyKey::Int(ZIP_DEFLATED), Value::string("deflate"))?;
    cnames.dict_insert(PyKey::Int(ZIP_BZIP2), Value::string("bzip2"))?;
    cnames.dict_insert(PyKey::Int(ZIP_LZMA), Value::string("lzma"))?;

    let all_val = Value::list(ALL.iter().map(|s| Value::string(*s)).collect());
    let bad_zip_val = Value::py_class(Rc::clone(&bad_zip_cls));

    // Also expose `crc32` from zlib matching CPython's `zipfile.crc32`.
    let zlib_mod = interp.load_module("zlib")?;
    let crc32_fn = interp.get_attr(&zlib_mod, "crc32")?;

    {
        let mut m = module.borrow_mut();
        m.attrs
            .insert("BadZipfile".to_string(), bad_zip_val.clone());
        m.attrs.insert("error".to_string(), bad_zip_val);
        m.attrs.insert("compressor_names".to_string(), cnames);
        m.attrs.insert("crc32".to_string(), crc32_fn);
        m.attrs.insert("__all__".to_string(), all_val);
    }

    install_state(State {
        module: Rc::clone(module),
        decrypter_class: decrypter_cls,
        text_wrapper_class: None,
    });

    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "ZIP_STORED" => Value::int(ZIP_STORED),
        "ZIP_DEFLATED" => Value::int(ZIP_DEFLATED),
        "ZIP_BZIP2" => Value::int(ZIP_BZIP2),
        "ZIP_LZMA" => Value::int(ZIP_LZMA),
        "ZIP64_LIMIT" => Value::int(ZIP64_LIMIT),
        "ZIP_FILECOUNT_LIMIT" => Value::int(ZIP_FILECOUNT_LIMIT),
        "ZIP_MAX_COMMENT" => Value::int(ZIP_MAX_COMMENT),
        "DEFAULT_VERSION" => Value::int(DEFAULT_VERSION),
        "ZIP64_VERSION" => Value::int(ZIP64_VERSION),
        "BZIP2_VERSION" => Value::int(BZIP2_VERSION),
        "LZMA_VERSION" => Value::int(LZMA_VERSION),
        "MAX_EXTRACT_VERSION" => Value::int(MAX_EXTRACT_VERSION),
        "structEndArchive" => Value::bytes(b"<4s4H2LH".to_vec()),
        "stringEndArchive" => Value::bytes(SIG_END_CENTRAL_DIR.to_vec()),
        "sizeEndCentDir" => Value::int(SIZE_END_CENTRAL_DIR as i64),
        "structCentralDir" => Value::string("<4s4B4HL2L5H2L"),
        "stringCentralDir" => Value::bytes(SIG_CENTRAL_DIR.to_vec()),
        "sizeCentralDir" => Value::int(SIZE_CENTRAL_DIR as i64),
        "structFileHeader" => Value::string("<4s2B4HL2L2H"),
        "stringFileHeader" => Value::bytes(SIG_LOCAL_FILE_HEADER.to_vec()),
        "sizeFileHeader" => Value::int(SIZE_LOCAL_HEADER as i64),
        "structEndArchive64Locator" => Value::string("<4sLQL"),
        "stringEndArchive64Locator" => Value::bytes(SIG_ZIP64_LOCATOR.to_vec()),
        "sizeEndCentDir64Locator" => Value::int(SIZE_ZIP64_LOCATOR as i64),
        "structEndArchive64" => Value::string("<4sQ2H2L4Q"),
        "stringEndArchive64" => Value::bytes(SIG_ZIP64_END_CENTRAL_DIR.to_vec()),
        "sizeEndCentDir64" => Value::int(SIZE_ZIP64_END_CENTRAL_DIR as i64),
        "_DD_SIGNATURE" => Value::int(i64::from(DD_SIGNATURE)),
        "_MASK_ENCRYPTED" => Value::int(i64::from(MASK_ENCRYPTED)),
        "_MASK_COMPRESS_OPTION_1" => Value::int(i64::from(MASK_COMPRESS_OPTION_1)),
        "_MASK_USE_DATA_DESCRIPTOR" => Value::int(i64::from(MASK_USE_DATA_DESCRIPTOR)),
        "_MASK_COMPRESSED_PATCH" => Value::int(i64::from(MASK_COMPRESSED_PATCH)),
        "_MASK_STRONG_ENCRYPTION" => Value::int(i64::from(MASK_STRONG_ENCRYPTION)),
        "_MASK_UTF_FILENAME" => Value::int(i64::from(MASK_UTF_FILENAME)),
    }

    exception BadZipFile;
    exception LargeZipFile;

    fn is_zipfile(args) -> Result<Value> {
        format::is_zipfile_py(_interp, args)
    }

    fn _EndRecData(args) -> Result<Value> {
        format::end_rec_data_py(_interp, args)
    }

    fn _check_compression(args) -> Result<Value> {
        compress::check_compression_py(_interp, args)
    }

    fn _get_compressor(args) -> Result<Value> {
        compress::get_compressor_py(_interp, args)
    }

    fn _get_decompressor(args) -> Result<Value> {
        compress::get_decompressor_py(_interp, args)
    }

    fn _ZipDecrypter(args) -> Result<Value> {
        crypto::make_zip_decrypter(_interp, args)
    }

    fn main(args) -> Result<Value> {
        zipfile_cls::main_impl(_interp, args)
    }

    // Hidden callable returned by `_ZipDecrypter(pwd)`, removed in `post_load_init`.
    class _ZipDecrypterObj {
        fn __call__(args) -> Result<Value> {
            crypto::decrypter_call(_interp, args)
        }
    }

    class LZMACompressor {
        fn __init__(args) -> Result<Value> {
            compress::lzma_comp_init(_interp, args)
        }

        fn compress(args) -> Result<Value> {
            compress::lzma_comp_compress(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            compress::lzma_comp_flush(_interp, args)
        }
    }

    class LZMADecompressor {
        fn __init__(args) -> Result<Value> {
            compress::lzma_decomp_init(_interp, args)
        }

        fn decompress(args) -> Result<Value> {
            compress::lzma_decomp_decompress(_interp, args)
        }
    }

    #[slots(
        "orig_filename",
        "filename",
        "date_time",
        "compress_type",
        "_compresslevel",
        "comment",
        "extra",
        "create_system",
        "create_version",
        "extract_version",
        "reserved",
        "flag_bits",
        "volume",
        "internal_attr",
        "external_attr",
        "header_offset",
        "CRC",
        "compress_size",
        "file_size",
        "_raw_time",
        "_end_offset"
    )]
    class ZipInfo {
        constants {
            "__doc__" => Value::string(docs::ZIPINFO_DOC),
        }

        fn __init__(args) -> Result<Value> {
            zipinfo::init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            zipinfo::repr(_interp, args)
        }

        fn is_dir(args) -> Result<Value> {
            zipinfo::is_dir(_interp, args)
        }

        fn FileHeader(args) -> Result<Value> {
            zipinfo::file_header(_interp, args)
        }

        fn _encodeFilenameFlags(args) -> Result<Value> {
            zipinfo::encode_filename_flags(_interp, args)
        }

        fn _decodeExtra(args) -> Result<Value> {
            zipinfo::decode_extra(_interp, args)
        }

        #[classmethod]
        fn from_file(args) -> Result<Value> {
            zipinfo::from_file(_interp, args)
        }
    }

    class ZipExtFile {
        constants {
            "__doc__" => Value::string(docs::ZIPEXTFILE_DOC),
            "MAX_N" => Value::int(1 << 30),
            "MIN_READ_SIZE" => Value::int(4096),
            "MAX_SEEK_READ" => Value::int(1 << 24),
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            streams::ext_name(self_val.0)
        }

        #[getter]
        fn mode(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            streams::ext_mode(self_val.0)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            streams::ext_closed(self_val.0)
        }

        fn readable(args) -> Result<Value> {
            streams::ext_readable(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            streams::ext_writable(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            streams::ext_seekable(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            streams::ext_flush(_interp, args)
        }

        fn read(args) -> Result<Value> {
            streams::ext_read(_interp, args)
        }

        fn read1(args) -> Result<Value> {
            streams::ext_read1(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            streams::ext_readinto(_interp, args)
        }

        fn peek(args) -> Result<Value> {
            streams::ext_peek(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            streams::ext_readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            streams::ext_readlines(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            streams::ext_tell(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            streams::ext_seek(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            streams::ext_iter(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            streams::ext_next(_interp, args)
        }

        fn close(args) -> Result<Value> {
            streams::ext_close(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            streams::ext_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            streams::ext_exit(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            streams::ext_repr(_interp, args)
        }
    }

    class _ZipWriteFile {
        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            streams::wf_name(self_val.0)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            streams::wf_closed(self_val.0)
        }

        fn readable(args) -> Result<Value> {
            streams::wf_readable(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            streams::wf_writable(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            streams::wf_seekable(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            streams::wf_flush(_interp, args)
        }

        fn write(args) -> Result<Value> {
            streams::wf_write(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            streams::wf_writelines(_interp, args)
        }

        fn close(args) -> Result<Value> {
            streams::wf_close(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            streams::wf_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            streams::wf_exit(_interp, args)
        }
    }

    class ZipFile {
        constants {
            "__doc__" => Value::string(docs::ZIPFILE_DOC),
            "fp" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            zipfile_cls::init(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            zipfile_cls::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            zipfile_cls::exit(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            zipfile_cls::repr(_interp, args)
        }

        fn _fpclose(args) -> Result<Value> {
            zipfile_cls::fpclose(_interp, args)
        }

        fn _RealGetContents(args) -> Result<Value> {
            zipfile_cls::real_get_contents(_interp, args)
        }

        #[getter]
        fn comment(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            zipfile_cls::comment_get(_interp, self_val.0)
        }

        #[setter("comment")]
        fn set_comment(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValueRef<'_>,
        ) -> Result<Value> {
            zipfile_cls::comment_set(_interp, self_val.0, value.0)
        }

        fn namelist(args) -> Result<Value> {
            zipfile_cls::namelist(_interp, args)
        }

        fn infolist(args) -> Result<Value> {
            zipfile_cls::infolist(_interp, args)
        }

        fn printdir(args) -> Result<Value> {
            zipfile_cls::printdir(_interp, args)
        }

        fn getinfo(args) -> Result<Value> {
            zipfile_cls::getinfo(_interp, args)
        }

        fn setpassword(args) -> Result<Value> {
            zipfile_cls::setpassword(_interp, args)
        }

        fn open(args) -> Result<Value> {
            zipfile_cls::open(_interp, args)
        }

        fn _open_to_write(args) -> Result<Value> {
            zipfile_cls::open_to_write(_interp, args)
        }

        fn read(args) -> Result<Value> {
            zipfile_cls::read(_interp, args)
        }

        fn testzip(args) -> Result<Value> {
            zipfile_cls::testzip(_interp, args)
        }

        fn _writecheck(args) -> Result<Value> {
            zipfile_cls::writecheck(_interp, args)
        }

        fn writestr(args) -> Result<Value> {
            zipfile_cls::writestr(_interp, args)
        }

        fn write(args) -> Result<Value> {
            zipfile_cls::write(_interp, args)
        }

        fn mkdir(args) -> Result<Value> {
            zipfile_cls::mkdir(_interp, args)
        }

        #[classmethod]
        fn _sanitize_windows_name(args) -> Result<Value> {
            zipfile_cls::sanitize_windows_name(_interp, args)
        }

        fn _extract_member(args) -> Result<Value> {
            zipfile_cls::extract_member(_interp, args)
        }

        fn extract(args) -> Result<Value> {
            zipfile_cls::extract(_interp, args)
        }

        fn extractall(args) -> Result<Value> {
            zipfile_cls::extractall(_interp, args)
        }

        fn _write_end_record(args) -> Result<Value> {
            zipfile_cls::write_end_record(_interp, args)
        }

        fn close(args) -> Result<Value> {
            zipfile_cls::close(_interp, args)
        }
    }

    class PyZipFile("ZipFile") {
        constants {
            "__doc__" => Value::string(docs::PYZIPFILE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            zipfile_cls::pyzf_init(_interp, args)
        }

        fn writepy(args) -> Result<Value> {
            zipfile_cls::pyzf_writepy(_interp, args)
        }

        fn _get_codename(args) -> Result<Value> {
            zipfile_cls::pyzf_get_codename(_interp, args)
        }
    }

    class CompleteDirs("ZipFile") {
        constants {
            "__doc__" => Value::string(docs::COMPLETEDIRS_DOC),
        }

        #[staticmethod]
        fn _implied_dirs(args) -> Result<Value> {
            path::cd_implied_dirs(_interp, args)
        }

        fn namelist(args) -> Result<Value> {
            path::cd_namelist(_interp, args)
        }

        fn _name_set(args) -> Result<Value> {
            path::cd_name_set(_interp, args)
        }

        fn resolve_dir(args) -> Result<Value> {
            path::cd_resolve_dir(_interp, args)
        }

        fn getinfo(args) -> Result<Value> {
            path::cd_getinfo(_interp, args)
        }

        #[classmethod]
        fn make(args) -> Result<Value> {
            path::cd_make(_interp, args)
        }
    }

    class FastLookup("CompleteDirs") {
        constants {
            "__doc__" => Value::string(docs::FASTLOOKUP_DOC),
        }

        fn namelist(args) -> Result<Value> {
            path::fl_namelist(_interp, args)
        }

        fn _name_set(args) -> Result<Value> {
            path::fl_name_set(_interp, args)
        }
    }

    class Path {
        constants {
            "__doc__" => Value::string(docs::PATH_DOC),
        }

        fn __init__(args) -> Result<Value> {
            path::path_init(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            path::path_eq(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            path::path_hash(_interp, args)
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            path::path_name(_interp, self_val.0)
        }

        #[getter]
        fn suffix(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            path::path_suffix(_interp, self_val.0)
        }

        #[getter]
        fn suffixes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            path::path_suffixes(_interp, self_val.0)
        }

        #[getter]
        fn stem(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            path::path_stem(_interp, self_val.0)
        }

        #[getter]
        fn filename(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            path::path_filename(_interp, self_val.0)
        }

        #[getter]
        fn parent(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            path::path_parent(_interp, self_val.0)
        }

        fn is_dir(args) -> Result<Value> {
            path::path_is_dir(_interp, args)
        }

        fn is_file(args) -> Result<Value> {
            path::path_is_file(_interp, args)
        }

        fn exists(args) -> Result<Value> {
            path::path_exists(_interp, args)
        }

        fn is_symlink(args) -> Result<Value> {
            path::path_is_symlink(_interp, args)
        }

        fn iterdir(args) -> Result<Value> {
            path::path_iterdir(_interp, args)
        }

        fn open(args) -> Result<Value> {
            path::path_open(_interp, args)
        }

        fn read_bytes(args) -> Result<Value> {
            path::path_read_bytes(_interp, args)
        }

        fn read_text(args) -> Result<Value> {
            path::path_read_text(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            path::path_str(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            path::path_repr(_interp, args)
        }

        fn joinpath(args) -> Result<Value> {
            path::path_joinpath(_interp, args)
        }

        fn __truediv__(args) -> Result<Value> {
            path::path_joinpath(_interp, args)
        }

        #[py_name = "match"]
        fn match_(args) -> Result<Value> {
            path::path_match(_interp, args)
        }

        fn glob(args) -> Result<Value> {
            path::path_glob(_interp, args)
        }

        fn rglob(args) -> Result<Value> {
            path::path_rglob(_interp, args)
        }

        fn relative_to(args) -> Result<Value> {
            path::path_relative_to(_interp, args)
        }
    }
}
