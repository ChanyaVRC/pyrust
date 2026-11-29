// `tempfile` module — 100% native Rust implementation of CPython 3.12.3's
// `Lib/tempfile.py` (issues #3148, #3529).
//
// The module mirrors the CPython source: `_infer_return_type`,
// `_sanitize_params`, `_RandomNameSequence`, the temporary-directory search
// (`_candidate_tempdir_list`, `_get_default_tempdir`, the `tempdir` cache),
// `_get_candidate_names` / `_name_sequence`, `_mkstemp_inner`, `mkstemp`,
// `mkdtemp`, `mktemp`, `_TemporaryFileCloser`, `_TemporaryFileWrapper`,
// `NamedTemporaryFile`, `TemporaryFile`, `SpooledTemporaryFile` and
// `TemporaryDirectory`.
//
// Like the Python source, the functions read the module globals (`tempdir`,
// `template`, `TMP_MAX`, `_name_sequence`, `_os`, `_shutil`, the classes) at
// call time, so they can be patched as in CPython, and methods go back
// through `self`.  Files are created natively the way `_os.open(file, flags,
// 0o600)` creates them (exclusively, `O_NOFOLLOW` on POSIX, `O_TEMPORARY` /
// delete-on-close on Windows), registered in the `os` descriptor table, and
// opened with the runtime's `open()` file objects (`io.open(fd, ...)` with
// `raw.name = name`).  `SpooledTemporaryFile` keeps text in
// `TextIOWrapper(BytesIO())` as CPython does, through the `_io.TextIOWrapper`
// port of `bz2/text.rs` (this runtime's `io` has no `TextIOWrapper`).
//
// Not reproduced: `_thread` / `_allocate_lock` / `_once_lock` (native code
// runs under the interpreter lock, so `_get_candidate_names` and
// `_gettempdir` need no extra lock) and the `_weakref` global (`weakref` is
// imported by `TemporaryDirectory()` itself, as importing it is costly here).
//
// Reference: <https://docs.python.org/3.12/library/tempfile.html>

#[path = "tempfile/create.rs"]
mod create;
#[path = "tempfile/directory.rs"]
mod directory;
#[path = "tempfile/docs.rs"]
mod docs;
#[path = "tempfile/names.rs"]
mod names;
#[path = "tempfile/spooled.rs"]
mod spooled;
#[path = "tempfile/support.rs"]
mod support;
#[path = "tempfile/wrapper.rs"]
mod wrapper;

use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use self::support::{ClassRc, State};

/// The docstring of a native `tempfile` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn all_list() -> Value {
    Value::list(
        [
            "NamedTemporaryFile",
            "TemporaryFile",
            "SpooledTemporaryFile",
            "TemporaryDirectory",
            "mkstemp",
            "mkdtemp",
            "mktemp",
            "TMP_MAX",
            "gettempprefix",
            "tempdir",
            "gettempdir",
            "gettempprefixb",
            "gettempdirb",
        ]
        .into_iter()
        .map(Value::string)
        .collect(),
    )
}

/// The module namespace in the source's definition order.
const NAMESPACE_ORDER: &[&str] = &[
    "__doc__",
    "__all__",
    "_functools",
    "_warnings",
    "_io",
    "_os",
    "_shutil",
    "_errno",
    "_Random",
    "_sys",
    "_types",
    "_text_openflags",
    "_bin_openflags",
    "TMP_MAX",
    "template",
    "_exists",
    "_infer_return_type",
    "_sanitize_params",
    "_RandomNameSequence",
    "_candidate_tempdir_list",
    "_get_default_tempdir",
    "_name_sequence",
    "_get_candidate_names",
    "_mkstemp_inner",
    "_dont_follow_symlinks",
    "_resetperms",
    "gettempprefix",
    "gettempprefixb",
    "tempdir",
    "_gettempdir",
    "gettempdir",
    "gettempdirb",
    "mkstemp",
    "mkdtemp",
    "mktemp",
    "_TemporaryFileCloser",
    "_TemporaryFileWrapper",
    "NamedTemporaryFile",
    "_O_TMPFILE_WORKS",
    "TemporaryFile",
    "SpooledTemporaryFile",
    "TemporaryDirectory",
];

/// The class namespaces in the source's definition order (the macro emits
/// classmethods and properties after the plain methods).
const CLASS_ORDER: &[(&str, &[&str])] = &[
    (
        "SpooledTemporaryFile",
        &[
            "__module__",
            "__doc__",
            "_rolled",
            "__init__",
            "__class_getitem__",
            "_check",
            "rollover",
            "__enter__",
            "__exit__",
            "__iter__",
            "__del__",
            "close",
            "closed",
            "encoding",
            "errors",
            "fileno",
            "flush",
            "isatty",
            "mode",
            "name",
            "newlines",
            "readable",
            "read",
            "read1",
            "readinto",
            "readinto1",
            "readline",
            "readlines",
            "seekable",
            "seek",
            "tell",
            "truncate",
            "writable",
            "write",
            "writelines",
            "detach",
            // `IOBase.__next__`, inherited in CPython (this runtime's
            // `io.IOBase` has no methods).
            "__next__",
        ],
    ),
    (
        "TemporaryDirectory",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "_rmtree",
            "_cleanup",
            "__repr__",
            "__enter__",
            "__exit__",
            "cleanup",
            "__class_getitem__",
        ],
    ),
];

fn class_of(value: Option<Value>) -> Option<ClassRc> {
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Some(Rc::clone(class)),
        _ => None,
    }
}

/// `_os.O_<name>`, or `0` when the platform's `os` has no such flag.
fn os_flag(interp: &mut Interpreter, os: &Value, name: &str) -> Option<i64> {
    interp.get_attr(os, name).ok().and_then(|v| v.as_int())
}

/// Wire what the source gets from its imports and module-level statements:
/// the private module aliases, the open-flag sets, `TMP_MAX`, the platform's
/// `TemporaryFile`, `SpooledTemporaryFile`'s `io.IOBase` base and the hidden
/// classes standing in for the source's closures; then record the module
/// state for the native functions.
pub(crate) fn prepare_module(interp: &mut Interpreter, module: &Value) {
    let ValueKind::PyModule(module_rc) = module.kind() else {
        return;
    };
    let module_rc = Rc::clone(module_rc);
    for (alias, name) in [
        ("_functools", "functools"),
        ("_warnings", "warnings"),
        ("_io", "io"),
        ("_os", "os"),
        ("_shutil", "shutil"),
        ("_errno", "errno"),
        ("_sys", "sys"),
        ("_types", "types"),
    ] {
        if let Ok(dep) = interp.load_module(name) {
            module_rc.borrow_mut().insert_attr(alias.to_string(), dep);
        }
    }
    if let Ok(random) = interp.load_module("random")
        && let Ok(class) = interp.get_attr(&random, "Random")
    {
        module_rc
            .borrow_mut()
            .insert_attr("_Random".to_string(), class);
    }

    let os = module_rc.borrow().get_attr_value("_os");
    let mut unlink = Value::none();
    if let Some(os) = &os {
        let mut text_openflags = os_flag(interp, os, "O_RDWR").unwrap_or(0)
            | os_flag(interp, os, "O_CREAT").unwrap_or(0)
            | os_flag(interp, os, "O_EXCL").unwrap_or(0);
        if let Some(flag) = os_flag(interp, os, "O_NOFOLLOW") {
            text_openflags |= flag;
        }
        let mut bin_openflags = text_openflags;
        if let Some(flag) = os_flag(interp, os, "O_BINARY") {
            bin_openflags |= flag;
        }
        let tmp_max = os_flag(interp, os, "TMP_MAX").unwrap_or(10000);
        let o_tmpfile_works = interp.get_attr(os, "O_TMPFILE").is_ok();
        let mut m = module_rc.borrow_mut();
        m.insert_attr("_text_openflags".to_string(), Value::int(text_openflags));
        m.insert_attr("_bin_openflags".to_string(), Value::int(bin_openflags));
        m.insert_attr("TMP_MAX".to_string(), Value::int(tmp_max));
        if !support::windows() {
            m.insert_attr(
                "_O_TMPFILE_WORKS".to_string(),
                Value::bool_(o_tmpfile_works),
            );
        }
        drop(m);
        unlink = interp
            .get_attr(os, "unlink")
            .unwrap_or_else(|_| Value::none());
    }

    // On non-POSIX and Cygwin systems, assume that we cannot unlink a file
    // while it is open.
    if support::windows() {
        let named = module_rc.borrow().get_attr_value("NamedTemporaryFile");
        if let Some(named) = named {
            module_rc
                .borrow_mut()
                .insert_attr("TemporaryFile".to_string(), named);
        }
    }

    if let Some(spooled) = class_of(module_rc.borrow().get_attr_value("SpooledTemporaryFile"))
        && let Ok(io) = interp.load_module("io")
        && let Some(io_base) = class_of(interp.get_attr(&io, "IOBase").ok())
    {
        crate::builtin_modules::macros::link_class_bases(&spooled, vec![io_base]);
        spooled.borrow_mut().bump_mutation_version();
    }

    let hidden_class = |name: &str| {
        let removed = module_rc.borrow_mut().attrs.shift_remove(name);
        class_of(removed)
    };
    let (Some(function_class), Some(onexc_class)) =
        (hidden_class("function"), hidden_class("_rmtree_onexc"))
    else {
        return;
    };
    {
        // `func_wrapper` is a plain function in CPython.
        let mut class = function_class.borrow_mut();
        class
            .attrs
            .insert("__module__".to_string(), Value::string("builtins"));
        class.bump_mutation_version();
    }

    for (class_name, order) in CLASS_ORDER {
        if let Some(class) = class_of(module_rc.borrow().get_attr_value(class_name)) {
            let mut class = class.borrow_mut();
            for name in *order {
                if let Some(value) = class.attrs.shift_remove(*name) {
                    class.attrs.insert((*name).to_string(), value);
                }
            }
            class.bump_mutation_version();
        }
    }

    support::install_state(State {
        module: Rc::clone(&module_rc),
        unlink,
        function_class,
        onexc_class,
        text_wrapper: None,
    });

    let mut module = module_rc.borrow_mut();
    for name in NAMESPACE_ORDER {
        if let Some(value) = module.attrs.shift_remove(*name) {
            module.attrs.insert((*name).to_string(), value);
        }
    }
}

/// `__class_getitem__ = classmethod(_types.GenericAlias)`.
fn class_getitem(qualname: &str, args: &[ExpandedCallArg]) -> Result<Value> {
    let (cls, rest) = args.split_first().ok_or_else(|| {
        support::type_error(format!(
            "{qualname}.__class_getitem__() takes exactly one argument (0 given)"
        ))
    })?;
    if rest.iter().any(|arg| arg.name.is_some()) || rest.len() != 1 {
        return Err(support::type_error(format!(
            "{qualname}.__class_getitem__() takes exactly one argument ({} given)",
            rest.len()
        )));
    }
    let item = &rest[0].value;
    let type_arguments = if matches!(item.kind(), ValueKind::Tuple(_)) {
        item.clone()
    } else {
        Value::tuple(vec![item.clone()])
    };
    Ok(pyrust_builtins::generic_alias::generic_alias(
        cls.value.clone(),
        type_arguments,
    ))
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
        "TMP_MAX" => Value::int(10000),
        "template" => Value::string("tmp"),
        "tempdir" => Value::none(),
        "_name_sequence" => Value::none(),
    }

    fn _exists(args) -> Result<Value> {
        create::exists_entry(_interp, args)
    }

    fn _infer_return_type(args) -> Result<Value> {
        names::infer_return_type_entry(_interp, args)
    }

    fn _sanitize_params(args) -> Result<Value> {
        names::sanitize_params_entry(_interp, args)
    }

    fn _candidate_tempdir_list(args) -> Result<Value> {
        names::no_args(names::F_CANDIDATE_TEMPDIR_LIST, args)?;
        names::candidate_tempdir_list(_interp)
    }

    fn _get_default_tempdir(args) -> Result<Value> {
        names::no_args(names::F_GET_DEFAULT_TEMPDIR, args)?;
        names::get_default_tempdir(_interp)
    }

    fn _get_candidate_names(args) -> Result<Value> {
        names::no_args(names::F_GET_CANDIDATE_NAMES, args)?;
        names::get_candidate_names(_interp)
    }

    fn _mkstemp_inner(args) -> Result<Value> {
        create::mkstemp_inner_entry(_interp, args)
    }

    fn _dont_follow_symlinks(args) -> Result<Value> {
        directory::dont_follow_symlinks_entry(_interp, args)
    }

    fn _resetperms(args) -> Result<Value> {
        directory::resetperms_entry(_interp, args)
    }

    fn gettempprefix(args) -> Result<Value> {
        names::no_args(names::F_GETTEMPPREFIX, args)?;
        names::gettempprefix(_interp)
    }

    fn gettempprefixb(args) -> Result<Value> {
        names::no_args(names::F_GETTEMPPREFIXB, args)?;
        names::gettempprefixb(_interp)
    }

    fn _gettempdir(args) -> Result<Value> {
        names::no_args(names::F_GETTEMPDIR_PRIVATE, args)?;
        names::gettempdir_private(_interp)
    }

    fn gettempdir(args) -> Result<Value> {
        names::no_args(names::F_GETTEMPDIR, args)?;
        names::gettempdir(_interp)
    }

    fn gettempdirb(args) -> Result<Value> {
        names::no_args_gettempdirb(args)?;
        names::gettempdirb(_interp)
    }

    fn mkstemp(args) -> Result<Value> {
        create::mkstemp(_interp, args)
    }

    fn mkdtemp(args) -> Result<Value> {
        create::mkdtemp(_interp, args)
    }

    fn mktemp(args) -> Result<Value> {
        create::mktemp(_interp, args)
    }

    fn NamedTemporaryFile(args) -> Result<Value> {
        wrapper::named_temporary_file(_interp, args)
    }

    #[cfg(unix)]
    fn TemporaryFile(args) -> Result<Value> {
        wrapper::temporary_file(_interp, args)
    }

    class _RandomNameSequence {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC_RANDOMNAMESEQUENCE),
            "characters" => Value::string(names::CHARACTERS),
        }

        #[getter]
        fn rng(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            names::rng(_interp, self_val.0)
        }

        fn __iter__(args) -> Result<Value> {
            names::rns_iter(args)
        }

        fn __next__(args) -> Result<Value> {
            names::rns_next(_interp, args)
        }
    }

    class _TemporaryFileCloser {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC_TEMPORARYFILECLOSER),
            "cleanup_called" => Value::bool_(false),
            "close_called" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            wrapper::closer_init(_interp, args)
        }

        fn cleanup(args) -> Result<Value> {
            wrapper::closer_cleanup(_interp, args)
        }

        fn close(args) -> Result<Value> {
            wrapper::closer_close(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            wrapper::closer_del(_interp, args)
        }
    }

    class _TemporaryFileWrapper {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC_TEMPORARYFILEWRAPPER),
        }

        fn __init__(args) -> Result<Value> {
            wrapper::wrapper_init(_interp, args)
        }

        fn __getattr__(args) -> Result<Value> {
            wrapper::wrapper_getattr(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            wrapper::wrapper_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            wrapper::wrapper_exit(_interp, args)
        }

        fn close(args) -> Result<Value> {
            wrapper::wrapper_close(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            let _ = _interp;
            wrapper::wrapper_iter(args)
        }
    }

    class SpooledTemporaryFile {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC_SPOOLEDTEMPORARYFILE),
            "_rolled" => Value::bool_(false),
        }

        fn __init__(args) -> Result<Value> {
            spooled::init(_interp, args)
        }

        fn _check(args) -> Result<Value> {
            spooled::check(_interp, args)
        }

        fn rollover(args) -> Result<Value> {
            spooled::rollover_entry(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            spooled::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            spooled::exit(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            spooled::iter(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            spooled::next(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            spooled::del(_interp, args)
        }

        fn close(args) -> Result<Value> {
            spooled::delegate0(_interp, spooled::M_CLOSE, "close", args)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            spooled::delegate_attr(_interp, self_val.0, "closed")
        }

        #[getter]
        fn encoding(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            spooled::delegate_attr(_interp, self_val.0, "encoding")
        }

        #[getter]
        fn errors(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            spooled::delegate_attr(_interp, self_val.0, "errors")
        }

        fn fileno(args) -> Result<Value> {
            spooled::fileno(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            spooled::delegate0(_interp, spooled::M_FLUSH, "flush", args)
        }

        fn isatty(args) -> Result<Value> {
            spooled::delegate0(_interp, spooled::M_ISATTY, "isatty", args)
        }

        #[getter]
        fn mode(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            spooled::mode(_interp, self_val.0)
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            spooled::name(_interp, self_val.0)
        }

        #[getter]
        fn newlines(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            spooled::delegate_attr(_interp, self_val.0, "newlines")
        }

        fn readable(args) -> Result<Value> {
            spooled::delegate0(_interp, spooled::M_READABLE, "readable", args)
        }

        fn read(args) -> Result<Value> {
            spooled::delegate_varargs(_interp, "SpooledTemporaryFile.read", "read", args)
        }

        fn read1(args) -> Result<Value> {
            spooled::delegate_varargs(_interp, "SpooledTemporaryFile.read1", "read1", args)
        }

        fn readinto(args) -> Result<Value> {
            spooled::readinto(_interp, false, args)
        }

        fn readinto1(args) -> Result<Value> {
            spooled::readinto(_interp, true, args)
        }

        fn readline(args) -> Result<Value> {
            spooled::delegate_varargs(_interp, "SpooledTemporaryFile.readline", "readline", args)
        }

        fn readlines(args) -> Result<Value> {
            spooled::delegate_varargs(_interp, "SpooledTemporaryFile.readlines", "readlines", args)
        }

        fn seekable(args) -> Result<Value> {
            spooled::delegate0(_interp, spooled::M_SEEKABLE, "seekable", args)
        }

        fn seek(args) -> Result<Value> {
            spooled::delegate_varargs(_interp, "SpooledTemporaryFile.seek", "seek", args)
        }

        fn tell(args) -> Result<Value> {
            spooled::delegate0(_interp, spooled::M_TELL, "tell", args)
        }

        fn truncate(args) -> Result<Value> {
            spooled::truncate(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            spooled::delegate0(_interp, spooled::M_WRITABLE, "writable", args)
        }

        fn write(args) -> Result<Value> {
            spooled::write(_interp, false, args)
        }

        fn writelines(args) -> Result<Value> {
            spooled::write(_interp, true, args)
        }

        fn detach(args) -> Result<Value> {
            spooled::delegate0(_interp, spooled::M_DETACH, "detach", args)
        }

        #[classmethod]
        fn __class_getitem__(args) -> Result<Value> {
            class_getitem("SpooledTemporaryFile", args)
        }
    }

    class TemporaryDirectory {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC_TEMPORARYDIRECTORY),
        }

        fn __init__(args) -> Result<Value> {
            directory::init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            directory::repr(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            directory::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            directory::exit(_interp, args)
        }

        fn cleanup(args) -> Result<Value> {
            directory::cleanup(_interp, args)
        }

        #[classmethod]
        fn _rmtree(args) -> Result<Value> {
            directory::rmtree(_interp, args)
        }

        #[classmethod]
        fn _cleanup(args) -> Result<Value> {
            directory::cleanup_cls(_interp, args)
        }

        #[classmethod]
        fn __class_getitem__(args) -> Result<Value> {
            class_getitem("TemporaryDirectory", args)
        }
    }

    // `func_wrapper` of `_TemporaryFileWrapper.__getattr__` (hidden).
    class function {
        fn __call__(args) -> Result<Value> {
            wrapper::func_wrapper_call(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            wrapper::func_wrapper_repr(_interp, args)
        }
    }

    // `onexc` of `TemporaryDirectory._rmtree` (hidden).
    class _rmtree_onexc {
        fn __call__(args) -> Result<Value> {
            directory::onexc_call(_interp, args)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::interpreter::Interpreter;

    fn run(src: &str, what: &str) {
        let mut interp = Interpreter::default();
        interp.exec_source(src, None, None).expect(what);
    }

    #[test]
    fn named_temporary_file_round_trips_and_deletes() {
        run(
            r#"
import os, tempfile
with tempfile.TemporaryDirectory() as base:
    with tempfile.NamedTemporaryFile(dir=base, prefix="t_", suffix=".x") as f:
        f.write(b"payload")
        f.seek(0)
        assert f.read() == b"payload"
        assert os.path.basename(f.name).startswith("t_")
        name = f.name
    assert not os.path.exists(name)
    with tempfile.NamedTemporaryFile(dir=base, delete_on_close=False) as g:
        g.write(b"kept")
        g.close()
        with open(g.name, "rb") as reopened:
            assert reopened.read() == b"kept"
    assert not os.path.exists(g.name)
assert not os.path.exists(base)
"#,
            "NamedTemporaryFile should create, reopen and delete its file",
        );
    }

    #[test]
    fn spooled_file_rolls_over_past_max_size() {
        run(
            r#"
import tempfile
with tempfile.SpooledTemporaryFile(max_size=4, mode="w+", encoding="utf-8") as f:
    f.write("abc")
    assert not f._rolled
    f.write("defg")
    assert f._rolled and f.tell() == 7, f.tell()
    f.seek(0)
    assert f.read() == "abcdefg"
"#,
            "SpooledTemporaryFile should roll over past max_size",
        );
    }

    #[test]
    fn mixed_path_types_are_rejected() {
        run(
            r#"
import tempfile
try:
    tempfile.mkdtemp(prefix=b"a", suffix="b")
except TypeError as e:
    assert str(e) == "Can't mix bytes and non-bytes in path components.", e
else:
    raise AssertionError("mixed str/bytes must raise TypeError")
"#,
            "mkdtemp should refuse mixed str/bytes components",
        );
    }
}
