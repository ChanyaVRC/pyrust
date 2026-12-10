// `tarfile` module — 100% native Rust port of CPython 3.12.3's `Lib/tarfile.py`
// (issues #3186, #3649).
//
// Full POSIX ustar / GNU (including longname, longlink, sparse) / PAX (extended
// & global headers) archive reader and writer supporting uncompressed, gzip,
// bzip2, and lzma/xz archives, streaming modes (`r|*`, `r|`, `r|gz`, `r|bz2`,
// `r|xz`, `w|`, `w|gz`, `w|bz2`, `w|xz`), append (`a`), exclusive create (`x`),
// PEP 706 extraction filters (`fully_trusted_filter`, `tar_filter`,
// `data_filter`), `ExFileObject`, `TarInfo`, and `TarFile`. No Python-source
// injection.
//
// Reference: CPython 3.12.3 `Lib/tarfile.py`

#[path = "tarfile/docs.rs"]
mod docs;
#[path = "tarfile/filters.rs"]
mod filters;
#[path = "tarfile/header.rs"]
mod header;
#[path = "tarfile/stream.rs"]
mod stream;
#[path = "tarfile/support.rs"]
mod support;
#[path = "tarfile/tarfile_cls.rs"]
mod tarfile_cls;
#[path = "tarfile/tarinfo.rs"]
mod tarinfo;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use self::support::{
    AREGTYPE, BLKTYPE, BLOCKSIZE, CHRTYPE, CONTTYPE, DEFAULT_FORMAT, DIRTYPE, FIFOTYPE, GNU_FORMAT,
    GNU_MAGIC, GNU_TYPES, GNUTYPE_LONGLINK, GNUTYPE_LONGNAME, GNUTYPE_SPARSE, LENGTH_LINK,
    LENGTH_NAME, LENGTH_PREFIX, LNKTYPE, NUL, PAX_FIELDS, PAX_FORMAT, PAX_NAME_FIELDS, POSIX_MAGIC,
    RECORDSIZE, REGTYPE, REGULAR_TYPES, SOLARIS_XHDTYPE, SUPPORTED_TYPES, SYMTYPE, State,
    USTAR_FORMAT, XGLTYPE, XHDTYPE, call, call_kw, class_of, global, global_class, hasattr,
    install_state, method, method_kw, repr_of, str_text, truthy, try_except_classes,
};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::link_class_bases;
use crate::error::Result;
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, Value};

const VERSION: &str = "0.9.0";
const AUTHOR: &str = "Lars Gust\u{00e4}bel (lars@gustaebel.de)";
const CREDITS: &str = "Gustavo Niemeyer, Niels Gust\u{00e4}bel, Richard Townsend.";

const ALL: &[&str] = &[
    "TarFile",
    "TarInfo",
    "is_tarfile",
    "TarError",
    "ReadError",
    "CompressionError",
    "StreamError",
    "ExtractError",
    "HeaderError",
    "ENCODING",
    "USTAR_FORMAT",
    "GNU_FORMAT",
    "PAX_FORMAT",
    "DEFAULT_FORMAT",
    "open",
    "fully_trusted_filter",
    "data_filter",
    "tar_filter",
    "FilterError",
    "AbsoluteLinkError",
    "OutsideDestinationError",
    "SpecialFileError",
    "AbsolutePathError",
    "LinkOutsideDestinationError",
];

const SIG_IS_TARFILE: Sig = Sig {
    qualname: "is_tarfile",
    params: &["name"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_MAIN: Sig = Sig {
    qualname: "main",
    params: &[],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

/// The docstring of a native `tarfile` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn is_tarfile_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_IS_TARFILE, args)?;
    let name = b.take_or_none(0);

    let tar_err = global_class("TarError")?;
    let open_fn = global("open")?;

    let attempt = try_except_classes(interp, &[tar_err], |interp| {
        if hasattr(interp, &name, "read")? {
            let pos = method(interp, &name, "tell", &[])?;
            let t = call_kw(interp, open_fn, &[], &[("fileobj", name.clone())])?;
            method(interp, &name, "seek", &[pos])?;
            method(interp, &t, "close", &[])?;
        } else {
            let t = call(interp, open_fn, &[name])?;
            method(interp, &t, "close", &[])?;
        }
        Ok(true)
    })?;
    Ok(Value::bool_(attempt.unwrap_or(false)))
}

fn main_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&SIG_MAIN, args)?;
    let argparse = interp.load_module("argparse")?;
    let parser_cls = interp.get_attr(&argparse, "ArgumentParser")?;
    let parser = call_kw(
        interp,
        parser_cls,
        &[],
        &[(
            "description",
            Value::string("A simple command-line interface for tarfile module."),
        )],
    )?;
    let add_arg = interp.get_attr(&parser, "add_argument")?;
    call_kw(
        interp,
        add_arg.clone(),
        &[Value::string("-v"), Value::string("--verbose")],
        &[
            ("action", Value::string("store_true")),
            ("default", Value::bool_(false)),
            ("help", Value::string("Verbose output")),
        ],
    )?;
    let named_filters = global("_NAMED_FILTERS")?;
    call_kw(
        interp,
        add_arg,
        &[Value::string("--filter")],
        &[
            ("metavar", Value::string("<filtername>")),
            ("choices", named_filters),
            ("help", Value::string("Filter for extraction")),
        ],
    )?;

    let group = method_kw(
        interp,
        &parser,
        "add_mutually_exclusive_group",
        &[],
        &[("required", Value::bool_(true))],
    )?;
    let g_add = interp.get_attr(&group, "add_argument")?;
    call_kw(
        interp,
        g_add.clone(),
        &[Value::string("-l"), Value::string("--list")],
        &[
            ("metavar", Value::string("<tarfile>")),
            ("help", Value::string("Show listing of a tarfile")),
        ],
    )?;
    call_kw(
        interp,
        g_add.clone(),
        &[Value::string("-e"), Value::string("--extract")],
        &[
            ("nargs", Value::string("+")),
            (
                "metavar",
                Value::tuple(vec![
                    Value::string("<tarfile>"),
                    Value::string("<output_dir>"),
                ]),
            ),
            ("help", Value::string("Extract tarfile into target dir")),
        ],
    )?;
    call_kw(
        interp,
        g_add.clone(),
        &[Value::string("-c"), Value::string("--create")],
        &[
            ("nargs", Value::string("+")),
            (
                "metavar",
                Value::tuple(vec![Value::string("<name>"), Value::string("<file>")]),
            ),
            ("help", Value::string("Create tarfile from sources")),
        ],
    )?;
    call_kw(
        interp,
        g_add,
        &[Value::string("-t"), Value::string("--test")],
        &[
            ("metavar", Value::string("<tarfile>")),
            ("help", Value::string("Test if a tarfile is valid")),
        ],
    )?;

    let parsed = method(interp, &parser, "parse_args", &[])?;
    let filter_v = interp.get_attr(&parsed, "filter")?;
    let extract_v = interp.get_attr(&parsed, "extract")?;
    let test_v = interp.get_attr(&parsed, "test")?;
    let list_v = interp.get_attr(&parsed, "list")?;
    let create_v = interp.get_attr(&parsed, "create")?;
    let verbose_v = interp.get_attr(&parsed, "verbose")?;
    let verbose = truthy(interp, &verbose_v)?;

    if truthy(interp, &filter_v)? && extract_v.is_none() {
        method(
            interp,
            &parser,
            "exit",
            &[
                Value::int(1),
                Value::string("--filter is only valid for extraction\n"),
            ],
        )?;
        return Ok(Value::none());
    }

    let is_tf_fn = global("is_tarfile")?;
    let tf_cls = global("TarFile")?;
    let open_fn = global("open")?;

    if !test_v.is_none() {
        let ok_v = call(interp, is_tf_fn, std::slice::from_ref(&test_v))?;
        let ok = truthy(interp, &ok_v)?;
        if ok {
            let tar = call(interp, open_fn, &[test_v.clone(), Value::string("r")])?;
            let res: Result<()> = (|| {
                let members = method(interp, &tar, "getmembers", &[])?;
                let sys = interp.load_module("sys")?;
                let stderr = interp.get_attr(&sys, "stderr")?;
                call_kw(
                    interp,
                    Value::builtin_function("print"),
                    &[members],
                    &[("file", stderr)],
                )?;
                Ok(())
            })();
            let close_r = method(interp, &tar, "close", &[]);
            res?;
            close_r?;
            if verbose {
                let sr = repr_of(interp, &test_v)?;
                call(
                    interp,
                    Value::builtin_function("print"),
                    &[Value::string(format!("{sr} is a tar archive."))],
                )?;
            }
        } else {
            let sr = repr_of(interp, &test_v)?;
            method(
                interp,
                &parser,
                "exit",
                &[
                    Value::int(1),
                    Value::string(format!("{sr} is not a tar archive.\n")),
                ],
            )?;
        }
    } else if !list_v.is_none() {
        let ok_v = call(interp, is_tf_fn, std::slice::from_ref(&list_v))?;
        let ok = truthy(interp, &ok_v)?;
        if ok {
            let tf = method(interp, &tf_cls, "open", &[list_v, Value::string("r:*")])?;
            let res = method_kw(
                interp,
                &tf,
                "list",
                &[],
                &[("verbose", Value::bool_(verbose))],
            );
            let close_r = method(interp, &tf, "close", &[]);
            res?;
            close_r?;
        } else {
            let sr = repr_of(interp, &list_v)?;
            method(
                interp,
                &parser,
                "exit",
                &[
                    Value::int(1),
                    Value::string(format!("{sr} is not a tar archive.\n")),
                ],
            )?;
        }
    } else if !extract_v.is_none() {
        let items = interp.collect_iterable(&extract_v)?;
        let (src, curdir) = match items.len() {
            1 => {
                let os = interp.load_module("os")?;
                (items[0].clone(), interp.get_attr(&os, "curdir")?)
            }
            2 => (items[0].clone(), items[1].clone()),
            _ => {
                let help = method(interp, &parser, "format_help", &[])?;
                method(interp, &parser, "exit", &[Value::int(1), help])?;
                return Ok(Value::none());
            }
        };
        let ok_v = call(interp, is_tf_fn, std::slice::from_ref(&src))?;
        let ok = truthy(interp, &ok_v)?;
        if ok {
            let tf = method(
                interp,
                &tf_cls,
                "open",
                &[src.clone(), Value::string("r:*")],
            )?;
            let res = method_kw(
                interp,
                &tf,
                "extractall",
                &[],
                &[("path", curdir.clone()), ("filter", filter_v)],
            );
            let close_r = method(interp, &tf, "close", &[]);
            res?;
            close_r?;
            if verbose {
                let sr = repr_of(interp, &src)?;
                let cd_s = str_text(&curdir).unwrap_or_default();
                let msg = if cd_s == "." {
                    format!("{sr} file is extracted.")
                } else {
                    let cdr = repr_of(interp, &curdir)?;
                    format!("{sr} file is extracted into {cdr} directory.")
                };
                call(
                    interp,
                    Value::builtin_function("print"),
                    &[Value::string(msg)],
                )?;
            }
        } else {
            let sr = repr_of(interp, &src)?;
            method(
                interp,
                &parser,
                "exit",
                &[
                    Value::int(1),
                    Value::string(format!("{sr} is not a tar archive.\n")),
                ],
            )?;
        }
    } else if !create_v.is_none() {
        let mut items = interp.collect_iterable(&create_v)?;
        let tar_name = items.remove(0);
        let os = interp.load_module("os")?;
        let os_path = interp.get_attr(&os, "path")?;
        let split = method(
            interp,
            &os_path,
            "splitext",
            std::slice::from_ref(&tar_name),
        )?;
        let split_items = interp.collect_iterable(&split)?;
        let ext = split_items.get(1).and_then(str_text).unwrap_or_default();
        let tar_mode = match ext.as_str() {
            ".gz" | ".tgz" => "w:gz",
            ".xz" | ".txz" => "w:xz",
            ".bz2" | ".tbz" | ".tbz2" | ".tb2" => "w:bz2",
            _ => "w",
        };
        let tf = method(
            interp,
            &tf_cls,
            "open",
            &[tar_name.clone(), Value::string(tar_mode)],
        )?;
        let res: Result<()> = (|| {
            for f in items {
                method(interp, &tf, "add", &[f])?;
            }
            Ok(())
        })();
        let close_r = method(interp, &tf, "close", &[]);
        res?;
        close_r?;
        if verbose {
            let tr = repr_of(interp, &tar_name)?;
            call(
                interp,
                Value::builtin_function("print"),
                &[Value::string(format!("{tr} file created."))],
            )?;
        }
    }

    Ok(Value::none())
}

/// Wire module attributes, exception metadata, `ExFileObject` base class,
/// `TarFile` class defaults (`tarinfo`, `fileobject`, `OPEN_METH`), `open =
/// TarFile.open`, `_NAMED_FILTERS`, `PAX_NUMBER_FIELDS`, `ENCODING`, and
/// per-interpreter `gil_local!` state.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let io = interp.load_module("io")?;
    let sys = interp.load_module("sys")?;
    let os = interp.load_module("os")?;

    // Compute ENCODING matching CPython 3.12.3:
    // "utf-8" on nt, else sys.getfilesystemencoding().
    let encoding_val = if cfg!(windows) {
        Value::string("utf-8")
    } else {
        method(interp, &sys, "getfilesystemencoding", &[])
            .unwrap_or_else(|_| Value::string("utf-8"))
    };

    // Base ExFileObject on io.BufferedIOBase
    let buffered_io_base = class_of(
        Some(interp.get_attr(&io, "BufferedIOBase")?),
        "io.BufferedIOBase",
    )?;
    let exfile_cls = class_of(
        module.borrow().get_attr_value("ExFileObject"),
        "ExFileObject",
    )?;
    link_class_bases(&exfile_cls, vec![buffered_io_base]);
    exfile_cls.borrow_mut().bump_mutation_version();

    // Hide `_TarFileIter` from the module namespace and cache it in gil_local! State.
    let tarfile_iter_cls = {
        let val = module.borrow_mut().attrs.shift_remove("_TarFileIter");
        class_of(val, "_TarFileIter")?
    };

    // Set error_name and __doc__ on all tarfile exception classes.
    let exc_specs: &[(&str, &'static str, Option<&'static str>)] = &[
        ("TarError", "tarfile.TarError", Some(docs::TARERROR_DOC)),
        (
            "ExtractError",
            "tarfile.ExtractError",
            Some(docs::EXTRACTERROR_DOC),
        ),
        ("ReadError", "tarfile.ReadError", Some(docs::READERROR_DOC)),
        (
            "CompressionError",
            "tarfile.CompressionError",
            Some(docs::COMPRESSIONERROR_DOC),
        ),
        (
            "StreamError",
            "tarfile.StreamError",
            Some(docs::STREAMERROR_DOC),
        ),
        (
            "HeaderError",
            "tarfile.HeaderError",
            Some(docs::HEADERERROR_DOC),
        ),
        (
            "EmptyHeaderError",
            "tarfile.EmptyHeaderError",
            Some(docs::EMPTYHEADERERROR_DOC),
        ),
        (
            "TruncatedHeaderError",
            "tarfile.TruncatedHeaderError",
            Some(docs::TRUNCATEDHEADERERROR_DOC),
        ),
        (
            "EOFHeaderError",
            "tarfile.EOFHeaderError",
            Some(docs::EOFHEADERERROR_DOC),
        ),
        (
            "InvalidHeaderError",
            "tarfile.InvalidHeaderError",
            Some(docs::INVALIDHEADERERROR_DOC),
        ),
        (
            "SubsequentHeaderError",
            "tarfile.SubsequentHeaderError",
            Some(docs::SUBSEQUENTHEADERERROR_DOC),
        ),
        ("FilterError", "tarfile.FilterError", None),
        ("AbsolutePathError", "tarfile.AbsolutePathError", None),
        (
            "OutsideDestinationError",
            "tarfile.OutsideDestinationError",
            None,
        ),
        ("SpecialFileError", "tarfile.SpecialFileError", None),
        ("AbsoluteLinkError", "tarfile.AbsoluteLinkError", None),
        (
            "LinkOutsideDestinationError",
            "tarfile.LinkOutsideDestinationError",
            None,
        ),
    ];
    for &(name, err_name, doc) in exc_specs {
        let cls = class_of(module.borrow().get_attr_value(name), name)?;
        let mut c = cls.borrow_mut();
        c.error_name = Some(err_name);
        if let Some(d) = doc {
            c.attrs.insert("__doc__".to_string(), Value::string(d));
        }
    }

    // Wire TarFile class attributes: tarinfo, fileobject, encoding, OPEN_METH.
    let tarinfo_val = module
        .borrow()
        .get_attr_value("TarInfo")
        .expect("tarfile.TarInfo");
    let exfile_val = Value::py_class(Rc::clone(&exfile_cls));
    let tarfile_cls = class_of(module.borrow().get_attr_value("TarFile"), "TarFile")?;
    {
        let open_meth = Value::dict(PyDict::default());
        open_meth.dict_insert(PyKey::str_from("tar"), Value::string("taropen"))?;
        open_meth.dict_insert(PyKey::str_from("gz"), Value::string("gzopen"))?;
        open_meth.dict_insert(PyKey::str_from("bz2"), Value::string("bz2open"))?;
        open_meth.dict_insert(PyKey::str_from("xz"), Value::string("xzopen"))?;

        let mut tf = tarfile_cls.borrow_mut();
        tf.attrs.insert("tarinfo".to_string(), tarinfo_val);
        tf.attrs.insert("fileobject".to_string(), exfile_val);
        tf.attrs
            .insert("encoding".to_string(), encoding_val.clone());
        tf.attrs.insert("OPEN_METH".to_string(), open_meth);
        tf.bump_mutation_version();
    }

    // Build `open = TarFile.open` (bound classmethod of TarFile).
    let tarfile_val = Value::py_class(Rc::clone(&tarfile_cls));
    let open_bound = interp.get_attr(&tarfile_val, "open")?;

    // Build `_NAMED_FILTERS` dict.
    let ft_fn = module
        .borrow()
        .get_attr_value("fully_trusted_filter")
        .expect("fully_trusted_filter");
    let tf_fn = module
        .borrow()
        .get_attr_value("tar_filter")
        .expect("tar_filter");
    let df_fn = module
        .borrow()
        .get_attr_value("data_filter")
        .expect("data_filter");
    let named_filters = Value::dict(PyDict::default());
    named_filters.dict_insert(PyKey::str_from("fully_trusted"), ft_fn)?;
    named_filters.dict_insert(PyKey::str_from("tar"), tf_fn)?;
    named_filters.dict_insert(PyKey::str_from("data"), df_fn)?;

    // Build `PAX_NUMBER_FIELDS` dict using the real `builtins.float` / `builtins.int` types.
    let builtins = interp.load_module("builtins")?;
    let pax_num_fields = Value::dict(PyDict::default());
    let float_cls = interp.get_attr(&builtins, "float")?;
    let int_cls = interp.get_attr(&builtins, "int")?;
    for k in ["atime", "ctime", "mtime"] {
        pax_num_fields.dict_insert(PyKey::str_from(k), float_cls.clone())?;
    }
    for k in ["uid", "gid", "size"] {
        pax_num_fields.dict_insert(PyKey::str_from(k), int_cls.clone())?;
    }

    // Build `_KEEP = object()`.
    let object_cls = interp.get_attr(&builtins, "object")?;
    let keep_sentinel = call(interp, object_cls, &[])?;

    // Build `symlink_exception = (AttributeError, NotImplementedError, OSError)`.
    let symlink_exc = Value::tuple(vec![
        Value::py_class(support::builtin_exc_class("AttributeError")?),
        Value::py_class(support::builtin_exc_class("NotImplementedError")?),
        Value::py_class(support::builtin_exc_class("OSError")?),
    ]);

    let all_list = Value::list(ALL.iter().map(|s| Value::string(*s)).collect());

    let supported_types = Value::tuple(
        SUPPORTED_TYPES
            .iter()
            .map(|b| Value::bytes(b.to_vec()))
            .collect(),
    );
    let regular_types = Value::tuple(
        REGULAR_TYPES
            .iter()
            .map(|b| Value::bytes(b.to_vec()))
            .collect(),
    );
    let gnu_types = Value::tuple(GNU_TYPES.iter().map(|b| Value::bytes(b.to_vec())).collect());
    let pax_fields = Value::tuple(PAX_FIELDS.iter().map(|s| Value::string(*s)).collect());
    let pax_name_fields = Value::set(
        PAX_NAME_FIELDS
            .iter()
            .map(|s| PyKey::str_from(*s))
            .collect(),
    );

    {
        let mut m = module.borrow_mut();
        m.insert_attr("ENCODING".to_string(), encoding_val);
        m.insert_attr("open".to_string(), open_bound);
        m.insert_attr("__all__".to_string(), all_list);
        m.insert_attr("_NAMED_FILTERS".to_string(), named_filters);
        m.insert_attr("_KEEP".to_string(), keep_sentinel.clone());
        m.insert_attr("PAX_NUMBER_FIELDS".to_string(), pax_num_fields);
        m.insert_attr("SUPPORTED_TYPES".to_string(), supported_types);
        m.insert_attr("REGULAR_TYPES".to_string(), regular_types);
        m.insert_attr("GNU_TYPES".to_string(), gnu_types);
        m.insert_attr("PAX_FIELDS".to_string(), pax_fields);
        m.insert_attr("PAX_NAME_FIELDS".to_string(), pax_name_fields);
        m.insert_attr("symlink_exception".to_string(), symlink_exc);
        m.insert_attr("sys".to_string(), sys);
        m.insert_attr("os".to_string(), os);
        m.insert_attr("io".to_string(), io);
    }

    install_state(State {
        module: Rc::clone(module),
        keep_sentinel,
        tarfile_iter_class: tarfile_iter_cls,
    });
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "version" => Value::string(VERSION),
        "__author__" => Value::string(AUTHOR),
        "__credits__" => Value::string(CREDITS),

        "NUL" => Value::bytes(NUL.to_vec()),
        "BLOCKSIZE" => Value::int(BLOCKSIZE as i64),
        "RECORDSIZE" => Value::int(RECORDSIZE as i64),
        "GNU_MAGIC" => Value::bytes(GNU_MAGIC.to_vec()),
        "POSIX_MAGIC" => Value::bytes(POSIX_MAGIC.to_vec()),

        "LENGTH_NAME" => Value::int(LENGTH_NAME as i64),
        "LENGTH_LINK" => Value::int(LENGTH_LINK as i64),
        "LENGTH_PREFIX" => Value::int(LENGTH_PREFIX as i64),

        "REGTYPE" => Value::bytes(REGTYPE.to_vec()),
        "AREGTYPE" => Value::bytes(AREGTYPE.to_vec()),
        "LNKTYPE" => Value::bytes(LNKTYPE.to_vec()),
        "SYMTYPE" => Value::bytes(SYMTYPE.to_vec()),
        "CHRTYPE" => Value::bytes(CHRTYPE.to_vec()),
        "BLKTYPE" => Value::bytes(BLKTYPE.to_vec()),
        "DIRTYPE" => Value::bytes(DIRTYPE.to_vec()),
        "FIFOTYPE" => Value::bytes(FIFOTYPE.to_vec()),
        "CONTTYPE" => Value::bytes(CONTTYPE.to_vec()),

        "GNUTYPE_LONGNAME" => Value::bytes(GNUTYPE_LONGNAME.to_vec()),
        "GNUTYPE_LONGLINK" => Value::bytes(GNUTYPE_LONGLINK.to_vec()),
        "GNUTYPE_SPARSE" => Value::bytes(GNUTYPE_SPARSE.to_vec()),

        "XHDTYPE" => Value::bytes(XHDTYPE.to_vec()),
        "XGLTYPE" => Value::bytes(XGLTYPE.to_vec()),
        "SOLARIS_XHDTYPE" => Value::bytes(SOLARIS_XHDTYPE.to_vec()),

        "USTAR_FORMAT" => Value::int(USTAR_FORMAT),
        "GNU_FORMAT" => Value::int(GNU_FORMAT),
        "PAX_FORMAT" => Value::int(PAX_FORMAT),
        "DEFAULT_FORMAT" => Value::int(DEFAULT_FORMAT),
    }

    // -----------------------------------------------------------------------
    // Exception hierarchy
    // -----------------------------------------------------------------------

    exception TarError(Exception);
    exception ExtractError(TarError);
    exception ReadError(TarError);
    exception CompressionError(TarError);
    exception StreamError(TarError);
    exception HeaderError(TarError);
    exception EmptyHeaderError(HeaderError);
    exception TruncatedHeaderError(HeaderError);
    exception EOFHeaderError(HeaderError);
    exception InvalidHeaderError(HeaderError);
    exception SubsequentHeaderError(HeaderError);
    exception FilterError(TarError);

    class AbsolutePathError("FilterError") {
        fn __init__(args) -> Result<Value> {
            filters::absolute_path_error_init(_interp, args)
        }
    }

    class OutsideDestinationError("FilterError") {
        fn __init__(args) -> Result<Value> {
            filters::outside_destination_error_init(_interp, args)
        }
    }

    class SpecialFileError("FilterError") {
        fn __init__(args) -> Result<Value> {
            filters::special_file_error_init(_interp, args)
        }
    }

    class AbsoluteLinkError("FilterError") {
        fn __init__(args) -> Result<Value> {
            filters::absolute_link_error_init(_interp, args)
        }
    }

    class LinkOutsideDestinationError("FilterError") {
        fn __init__(args) -> Result<Value> {
            filters::link_outside_destination_error_init(_interp, args)
        }
    }

    // -----------------------------------------------------------------------
    // Low-level helper functions
    // -----------------------------------------------------------------------

    fn stn(args) -> Result<Value> {
        header::stn_entry(_interp, args)
    }

    fn nts(args) -> Result<Value> {
        header::nts_entry(_interp, args)
    }

    fn nti(args) -> Result<Value> {
        header::nti_entry(_interp, args)
    }

    fn itn(args) -> Result<Value> {
        header::itn_entry(_interp, args)
    }

    fn calc_chksums(args) -> Result<Value> {
        header::calc_chksums_entry(_interp, args)
    }

    fn copyfileobj(args) -> Result<Value> {
        header::copyfileobj_entry(_interp, args)
    }

    fn _safe_print(args) -> Result<Value> {
        header::safe_print_entry(_interp, args)
    }

    // -----------------------------------------------------------------------
    // PEP 706 extraction filters
    // -----------------------------------------------------------------------

    fn _get_filtered_attrs(args) -> Result<Value> {
        filters::get_filtered_attrs_entry(_interp, args)
    }

    fn fully_trusted_filter(args) -> Result<Value> {
        filters::fully_trusted_filter_entry(_interp, args)
    }

    fn tar_filter(args) -> Result<Value> {
        filters::tar_filter_entry(_interp, args)
    }

    fn data_filter(args) -> Result<Value> {
        filters::data_filter_entry(_interp, args)
    }

    // -----------------------------------------------------------------------
    // Module functions
    // -----------------------------------------------------------------------

    fn is_tarfile(args) -> Result<Value> {
        is_tarfile_impl(_interp, args)
    }

    fn main(args) -> Result<Value> {
        main_impl(_interp, args)
    }

    // -----------------------------------------------------------------------
    // Stream & extraction file classes
    // -----------------------------------------------------------------------

    class _LowLevelFile {
        constants {
            "__doc__" => Value::string(docs::LOWLEVELFILE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            stream::llf_init(_interp, args)
        }

        fn close(args) -> Result<Value> {
            stream::llf_close(_interp, args)
        }

        fn read(args) -> Result<Value> {
            stream::llf_read(_interp, args)
        }

        fn write(args) -> Result<Value> {
            stream::llf_write(_interp, args)
        }
    }

    class _StreamProxy {
        constants {
            "__doc__" => Value::string(docs::STREAMPROXY_DOC),
        }

        fn __init__(args) -> Result<Value> {
            stream::sp_init(_interp, args)
        }

        fn read(args) -> Result<Value> {
            stream::sp_read(_interp, args)
        }

        fn getcomptype(args) -> Result<Value> {
            stream::sp_getcomptype(_interp, args)
        }

        fn close(args) -> Result<Value> {
            stream::sp_close(_interp, args)
        }
    }

    class _Stream {
        constants {
            "__doc__" => Value::string(docs::STREAM_DOC),
        }

        fn __init__(args) -> Result<Value> {
            stream::stream_init(_interp, args)
        }

        fn write(args) -> Result<Value> {
            stream::stream_write(_interp, args)
        }

        fn close(args) -> Result<Value> {
            stream::stream_close(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            stream::stream_tell(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            stream::stream_seek(_interp, args)
        }

        fn read(args) -> Result<Value> {
            stream::stream_read(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            stream::stream_seekable(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            stream::stream_del(_interp, args)
        }
    }

    class _FileInFile {
        constants {
            "__doc__" => Value::string(docs::FILEINFILE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            stream::fif_init(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            stream::fif_flush(_interp, args)
        }

        fn readable(args) -> Result<Value> {
            stream::fif_readable(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            stream::fif_writable(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            stream::fif_seekable(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            stream::fif_tell(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            stream::fif_seek(_interp, args)
        }

        fn read(args) -> Result<Value> {
            stream::fif_read(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            stream::fif_readinto(_interp, args)
        }

        fn close(args) -> Result<Value> {
            stream::fif_close(_interp, args)
        }
    }

    class ExFileObject {
        fn __init__(args) -> Result<Value> {
            stream::exfile_init(_interp, args)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            stream::exfile_closed(self_val.0)
        }

        #[getter]
        fn raw(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            stream::exfile_raw(self_val.0)
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            stream::exfile_name(_interp, self_val.0)
        }

        #[getter]
        fn mode(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            stream::exfile_mode(_interp, self_val.0)
        }

        fn close(args) -> Result<Value> {
            stream::exfile_close(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            stream::exfile_flush(_interp, args)
        }

        fn readable(args) -> Result<Value> {
            stream::exfile_readable(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            stream::exfile_writable(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            stream::exfile_seekable(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            stream::exfile_tell(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            stream::exfile_seek(_interp, args)
        }

        fn read(args) -> Result<Value> {
            stream::exfile_read(_interp, args)
        }

        fn read1(args) -> Result<Value> {
            stream::exfile_read1(_interp, args)
        }

        fn peek(args) -> Result<Value> {
            stream::exfile_peek(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            stream::exfile_readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            stream::exfile_readlines(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            stream::exfile_readinto(_interp, args)
        }

        fn readinto1(args) -> Result<Value> {
            stream::exfile_readinto1(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            stream::exfile_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            stream::exfile_exit(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            stream::exfile_iter(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            stream::exfile_next(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            stream::exfile_repr(_interp, args)
        }
    }

    // -----------------------------------------------------------------------
    // TarInfo
    // -----------------------------------------------------------------------

    #[slots(
        "name",
        "mode",
        "uid",
        "gid",
        "size",
        "mtime",
        "chksum",
        "type",
        "linkname",
        "uname",
        "gname",
        "devmajor",
        "devminor",
        "offset",
        "offset_data",
        "pax_headers",
        "sparse",
        "tarfile",
        "_sparse_structs",
        "_link_target"
    )]
    class TarInfo {
        constants {
            "__doc__" => Value::string(docs::TARINFO_DOC),
            "__slots__" => {
                let mut d = crate::value::PyDict::default();
                for (k, v) in [
                    ("name", Some("Name of the archive member.")),
                    ("mode", Some("Permission bits.")),
                    ("uid", Some("User ID of the user who originally stored this member.")),
                    ("gid", Some("Group ID of the user who originally stored this member.")),
                    ("size", Some("Size in bytes.")),
                    ("mtime", Some("Time of last modification.")),
                    ("chksum", Some("Header checksum.")),
                    (
                        "type",
                        Some(
                            "File type. type is usually one of these constants: REGTYPE, AREGTYPE, LNKTYPE, SYMTYPE, DIRTYPE, FIFOTYPE, CONTTYPE, CHRTYPE, BLKTYPE, GNUTYPE_SPARSE.",
                        ),
                    ),
                    (
                        "linkname",
                        Some(
                            "Name of the target file name, which is only present in TarInfo objects of type LNKTYPE and SYMTYPE.",
                        ),
                    ),
                    ("uname", Some("User name.")),
                    ("gname", Some("Group name.")),
                    ("devmajor", Some("Device major number.")),
                    ("devminor", Some("Device minor number.")),
                    ("offset", Some("The tar header starts here.")),
                    ("offset_data", Some("The file's data starts here.")),
                    (
                        "pax_headers",
                        Some(
                            "A dictionary containing key-value pairs of an associated pax extended header.",
                        ),
                    ),
                    ("sparse", Some("Sparse member information.")),
                    ("tarfile", None),
                    ("_sparse_structs", None),
                    ("_link_target", None),
                ] {
                    d.insert(
                        crate::value::PyKey::str_from(k),
                        v.map_or_else(Value::none, Value::string),
                    );
                }
                Value::dict(d)
            },
        }

        fn __init__(args) -> Result<Value> {
            tarinfo::init(_interp, args)
        }

        #[getter]
        fn path(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tarinfo::get_path(_interp, self_val.0)
        }

        #[setter("path")]
        fn set_path(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValueRef<'_>,
        ) -> Result<Value> {
            tarinfo::set_path(_interp, self_val.0, value.0)
        }

        #[getter]
        fn linkpath(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tarinfo::get_linkpath(_interp, self_val.0)
        }

        #[setter("linkpath")]
        fn set_linkpath(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValueRef<'_>,
        ) -> Result<Value> {
            tarinfo::set_linkpath(_interp, self_val.0, value.0)
        }

        fn __repr__(args) -> Result<Value> {
            tarinfo::repr(_interp, args)
        }

        fn replace(args) -> Result<Value> {
            tarinfo::replace(_interp, args)
        }

        fn get_info(args) -> Result<Value> {
            tarinfo::get_info(_interp, args)
        }

        fn tobuf(args) -> Result<Value> {
            tarinfo::tobuf(_interp, args)
        }

        fn create_ustar_header(args) -> Result<Value> {
            tarinfo::create_ustar_header(_interp, args)
        }

        fn create_gnu_header(args) -> Result<Value> {
            tarinfo::create_gnu_header(_interp, args)
        }

        fn create_pax_header(args) -> Result<Value> {
            tarinfo::create_pax_header(_interp, args)
        }

        #[classmethod]
        fn create_pax_global_header(args) -> Result<Value> {
            tarinfo::create_pax_global_header(_interp, args)
        }

        fn _posix_split_name(args) -> Result<Value> {
            tarinfo::posix_split_name(_interp, args)
        }

        #[staticmethod]
        fn _create_header(args) -> Result<Value> {
            tarinfo::create_header(_interp, args)
        }

        #[staticmethod]
        fn _create_payload(args) -> Result<Value> {
            tarinfo::create_payload(_interp, args)
        }

        #[classmethod]
        fn _create_gnu_long_header(args) -> Result<Value> {
            tarinfo::create_gnu_long_header(_interp, args)
        }

        #[classmethod]
        fn _create_pax_generic_header(args) -> Result<Value> {
            tarinfo::create_pax_generic_header(_interp, args)
        }

        #[classmethod]
        fn frombuf(args) -> Result<Value> {
            tarinfo::frombuf(_interp, args)
        }

        #[classmethod]
        fn fromtarfile(args) -> Result<Value> {
            tarinfo::fromtarfile(_interp, args)
        }

        fn _proc_member(args) -> Result<Value> {
            tarinfo::proc_member(_interp, args)
        }

        fn _proc_builtin(args) -> Result<Value> {
            tarinfo::proc_builtin(_interp, args)
        }

        fn _proc_gnulong(args) -> Result<Value> {
            tarinfo::proc_gnulong(_interp, args)
        }

        fn _proc_sparse(args) -> Result<Value> {
            tarinfo::proc_sparse(_interp, args)
        }

        fn _proc_pax(args) -> Result<Value> {
            tarinfo::proc_pax(_interp, args)
        }

        fn _apply_pax_info(args) -> Result<Value> {
            tarinfo::apply_pax_info(_interp, args)
        }

        fn _decode_pax_field(args) -> Result<Value> {
            tarinfo::decode_pax_field(_interp, args)
        }

        fn _block(args) -> Result<Value> {
            tarinfo::block_method(_interp, args)
        }

        fn isreg(args) -> Result<Value> {
            tarinfo::isreg(_interp, args)
        }

        fn isfile(args) -> Result<Value> {
            tarinfo::isfile(_interp, args)
        }

        fn isdir(args) -> Result<Value> {
            tarinfo::isdir(_interp, args)
        }

        fn issym(args) -> Result<Value> {
            tarinfo::issym(_interp, args)
        }

        fn islnk(args) -> Result<Value> {
            tarinfo::islnk(_interp, args)
        }

        fn ischr(args) -> Result<Value> {
            tarinfo::ischr(_interp, args)
        }

        fn isblk(args) -> Result<Value> {
            tarinfo::isblk(_interp, args)
        }

        fn isfifo(args) -> Result<Value> {
            tarinfo::isfifo(_interp, args)
        }

        fn issparse(args) -> Result<Value> {
            tarinfo::issparse(_interp, args)
        }

        fn isdev(args) -> Result<Value> {
            tarinfo::isdev(_interp, args)
        }
    }

    // -----------------------------------------------------------------------
    // TarFile
    // -----------------------------------------------------------------------

    class TarFile {
        constants {
            "__doc__" => Value::string(docs::TARFILE_DOC),
            "debug" => Value::int(0),
            "dereference" => Value::bool_(false),
            "ignore_zeros" => Value::bool_(false),
            "errorlevel" => Value::int(1),
            "format" => Value::int(DEFAULT_FORMAT),
            "errors" => Value::none(),
            "extraction_filter" => Value::none(),
        }

        fn __init__(args) -> Result<Value> {
            tarfile_cls::init(_interp, args)
        }

        #[classmethod]
        fn open(args) -> Result<Value> {
            tarfile_cls::open_classmethod(_interp, args)
        }

        #[classmethod]
        fn taropen(args) -> Result<Value> {
            tarfile_cls::taropen(_interp, args)
        }

        #[classmethod]
        fn gzopen(args) -> Result<Value> {
            tarfile_cls::gzopen(_interp, args)
        }

        #[classmethod]
        fn bz2open(args) -> Result<Value> {
            tarfile_cls::bz2open(_interp, args)
        }

        #[classmethod]
        fn xzopen(args) -> Result<Value> {
            tarfile_cls::xzopen(_interp, args)
        }

        fn close(args) -> Result<Value> {
            tarfile_cls::close(_interp, args)
        }

        fn getmember(args) -> Result<Value> {
            tarfile_cls::getmember(_interp, args)
        }

        fn getmembers(args) -> Result<Value> {
            tarfile_cls::getmembers(_interp, args)
        }

        fn getnames(args) -> Result<Value> {
            tarfile_cls::getnames(_interp, args)
        }

        fn gettarinfo(args) -> Result<Value> {
            tarfile_cls::gettarinfo(_interp, args)
        }

        fn list(args) -> Result<Value> {
            tarfile_cls::list_method(_interp, args)
        }

        fn add(args) -> Result<Value> {
            tarfile_cls::add(_interp, args)
        }

        fn addfile(args) -> Result<Value> {
            tarfile_cls::addfile(_interp, args)
        }

        fn _get_filter_function(args) -> Result<Value> {
            tarfile_cls::get_filter_function(_interp, args)
        }

        fn extractall(args) -> Result<Value> {
            tarfile_cls::extractall(_interp, args)
        }

        fn extract(args) -> Result<Value> {
            tarfile_cls::extract(_interp, args)
        }

        fn extractfile(args) -> Result<Value> {
            tarfile_cls::extractfile(_interp, args)
        }

        fn _extract_member(args) -> Result<Value> {
            tarfile_cls::extract_member(_interp, args)
        }

        fn makedir(args) -> Result<Value> {
            tarfile_cls::makedir(_interp, args)
        }

        fn makefile(args) -> Result<Value> {
            tarfile_cls::makefile(_interp, args)
        }

        fn makeunknown(args) -> Result<Value> {
            tarfile_cls::makeunknown(_interp, args)
        }

        fn makefifo(args) -> Result<Value> {
            tarfile_cls::makefifo(_interp, args)
        }

        fn makedev(args) -> Result<Value> {
            tarfile_cls::makedev(_interp, args)
        }

        fn makelink(args) -> Result<Value> {
            tarfile_cls::makelink(_interp, args)
        }

        fn chown(args) -> Result<Value> {
            tarfile_cls::chown(_interp, args)
        }

        fn chmod(args) -> Result<Value> {
            tarfile_cls::chmod(_interp, args)
        }

        fn utime(args) -> Result<Value> {
            tarfile_cls::utime(_interp, args)
        }

        fn next(args) -> Result<Value> {
            tarfile_cls::next_method(_interp, args)
        }

        fn _getmember(args) -> Result<Value> {
            tarfile_cls::getmember_internal(_interp, args)
        }

        fn _load(args) -> Result<Value> {
            tarfile_cls::load_all(_interp, args)
        }

        fn _check(args) -> Result<Value> {
            tarfile_cls::check_method(_interp, args)
        }

        fn _find_link_target(args) -> Result<Value> {
            tarfile_cls::find_link_target(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            tarfile_cls::iter_method(_interp, args)
        }

        fn _dbg(args) -> Result<Value> {
            tarfile_cls::dbg_method(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            tarfile_cls::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            tarfile_cls::exit(_interp, args)
        }
    }

    // Hidden iterator class removed from module namespace in `post_load_init`.
    class _TarFileIter {
        fn __init__(args) -> Result<Value> {
            tarfile_cls::tf_iter_init(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            tarfile_cls::tf_iter_self(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            tarfile_cls::tf_iter_next(_interp, args)
        }
    }
}
