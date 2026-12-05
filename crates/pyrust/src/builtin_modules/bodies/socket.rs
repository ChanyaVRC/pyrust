// `socket` module — 100% native Rust port of CPython 3.12.3's `Lib/socket.py`
// (issues #3205, #3611); no Python source is injected.
//
// As in the source, the module re-exports `_socket` (`from _socket import
// *`), turns the `AF_*` / `SOCK_*` / `MSG_*` / `AI_*` constants into the
// `AddressFamily` / `SocketKind` / `MsgFlag` / `AddressInfo` enums
// (`IntEnum._convert_`), and defines `socket` (a `_socket.socket` subclass
// with `makefile()`, `sendfile()`, `dup()`, `accept()` and the `_io_refs`
// close protocol), `SocketIO` (an `io.RawIOBase`), `fromfd`, `socketpair`,
// `getfqdn`, `create_connection`, `has_dualstack_ipv6`, `create_server` and
// the enum-converting `getaddrinfo`.  The methods call each other through the
// instance, so subclasses (`ssl.SSLSocket`, user sockets) behave as in
// CPython.
//
// `makefile()` returns the C `io` stack CPython builds: `_io.BufferedReader`
// / `_io.BufferedWriter` / `_io.BufferedRWPair` (ported in
// `socket/buffered.rs`, as this runtime's `io` has no buffered classes) and
// the `_io.TextIOWrapper` port of `bz2/text.rs`.
//
// Layout of `bodies/socket/`: `methods` (the `def`s), `socket_io`
// (`SocketIO` and the `IOBase` defaults it inherits), `buffered`, `docs`
// (CPython's docstrings).
//
// Reference: <https://docs.python.org/3.12/library/socket.html>

#[path = "socket/buffered.rs"]
mod buffered;
#[path = "socket/docs.rs"]
mod docs;
#[path = "socket/methods.rs"]
mod methods;
#[path = "socket/socket_io.rs"]
mod socket_io;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyValueRef;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyModule, Value, ValueKind};

type ClassRc = Rc<RefCell<PyClass>>;

/// `__all__` before the `_socket` exports.
const ALL_HEAD: [&str; 7] = [
    "fromfd",
    "getfqdn",
    "create_connection",
    "create_server",
    "has_dualstack_ipv6",
    "AddressFamily",
    "SocketKind",
];

/// The module-level names `Lib/socket.py` binds after `from _socket import
/// *`, in its namespace order.
const MODULE_TAIL_ORDER: [&str; 33] = [
    "os",
    "sys",
    "io",
    "selectors",
    "IntEnum",
    "IntFlag",
    "errno",
    "EBADF",
    "EAGAIN",
    "EWOULDBLOCK",
    "__all__",
    "AddressFamily",
    "SocketKind",
    "MsgFlag",
    "AddressInfo",
    "_LOCALHOST",
    "_LOCALHOST_V6",
    "_intenum_converter",
    "errorTab",
    "_GiveupOnSendfile",
    "socket",
    "fromfd",
    "fromshare",
    "socketpair",
    "_blocking_errnos",
    "SocketIO",
    "getfqdn",
    "_GLOBAL_DEFAULT_TIMEOUT",
    "create_connection",
    "has_dualstack_ipv6",
    "create_server",
    "getaddrinfo",
    "SocketType",
];

/// `socket.socket`'s class namespace in the source's order.
const SOCKET_CLASS_ORDER: [&str; 22] = [
    "__module__",
    "__doc__",
    "__init__",
    "__enter__",
    "__exit__",
    "__repr__",
    "__getstate__",
    "dup",
    "accept",
    "makefile",
    "_sendfile_use_sendfile",
    "_sendfile_use_send",
    "_check_sendfile_params",
    "sendfile",
    "_decref_socketios",
    "_real_close",
    "close",
    "detach",
    "family",
    "type",
    "get_inheritable",
    "set_inheritable",
];

/// `SocketIO`'s own definitions in the source's order (the inherited
/// `IOBase` defaults follow).
const SOCKET_IO_ORDER: [&str; 12] = [
    "__module__",
    "__doc__",
    "__init__",
    "readinto",
    "write",
    "readable",
    "writable",
    "seekable",
    "fileno",
    "name",
    "mode",
    "close",
];

/// The hidden `_io` classes of `makefile()`.
const HIDDEN_IO_CLASSES: [(&str, &str); 3] = [
    ("BufferedReader", "_io.BufferedReader"),
    ("BufferedWriter", "_io.BufferedWriter"),
    ("BufferedRWPair", "_io.BufferedRWPair"),
];

/// Per-interpreter module state.
struct State {
    module: Rc<RefCell<PyModule>>,
    buffered_reader: ClassRc,
    buffered_writer: ClassRc,
    buffered_rwpair: ClassRc,
    text_wrapper: Option<ClassRc>,
}

pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(f)
            .ok_or_else(|| PyError::runtime("socket: module is not initialised".into()))
    })
}

/// A global of the `socket` module, read when the source reads it.
fn global(name: &str) -> Result<Value> {
    let module = with_state(|st| Rc::clone(&st.module))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// The hidden buffered `_io` classes (`BufferedReader`, `BufferedWriter`,
/// `BufferedRWPair`).
fn buffered_classes() -> Result<(ClassRc, ClassRc, ClassRc)> {
    with_state(|st| {
        (
            Rc::clone(&st.buffered_reader),
            Rc::clone(&st.buffered_writer),
            Rc::clone(&st.buffered_rwpair),
        )
    })
}

/// The `_io.TextIOWrapper` class (the `bz2/text.rs` port of `textio.c`).
fn text_wrapper_class(interp: &mut Interpreter) -> Result<ClassRc> {
    if let Some(class) = with_state(|st| st.text_wrapper.clone())? {
        return Ok(class);
    }
    let class = crate::builtin_modules::bz2::detached_text_io_wrapper_class(interp)?;
    with_state(|st| st.text_wrapper = Some(Rc::clone(&class)))?;
    Ok(class)
}

/// The docstring of a native `socket` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn class_of(value: Option<Value>, what: &str) -> Result<ClassRc> {
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("socket: {what} is not a class"))),
    }
}

/// `IntEnum._convert_` / `IntFlag._convert_`: the module constants whose
/// names pass `prefix` become members (sorted by value, then name), and the
/// members replace the plain integers in the module namespace.
fn convert_enum(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
    class_name: &str,
    prefix: &str,
    flag: bool,
) -> Result<Value> {
    let mut members: Vec<(String, i64)> = module
        .borrow()
        .attrs_snapshot()
        .into_iter()
        // `lambda C: C.isupper() and C.startswith(prefix)`.
        .filter(|(name, _)| name.starts_with(prefix) && !name.chars().any(char::is_lowercase))
        .filter_map(|(name, value)| match value.kind() {
            ValueKind::Int(n) => Some((name, n)),
            _ => None,
        })
        .collect();
    members.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
    let entries: Vec<(&str, i64)> = members.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    let module_name = "socket";
    let class = if flag {
        crate::builtin_modules::macros::build_int_flag(interp, module_name, class_name, &entries)?
    } else {
        crate::builtin_modules::macros::build_int_enum(interp, module_name, class_name, &entries)?
    };
    let module_val = Value::py_module(Rc::clone(module));
    crate::builtin_modules::macros::install_enum_on_module(
        interp,
        &module_val,
        class_name,
        class.clone(),
        true,
        &entries,
    )?;
    Ok(class)
}

/// Bind what `Lib/socket.py` gets from its imports and module-level
/// statements, finish the classes and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // `import _socket; from _socket import *`.
    let c_module = interp.load_module("_socket")?;
    let ValueKind::PyModule(c_module_rc) = c_module.kind() else {
        return Err(PyError::runtime("socket: _socket is not a module".into()));
    };
    let exports: Vec<(String, Value)> = c_module_rc
        .borrow()
        .attrs_snapshot()
        .into_iter()
        .filter(|(name, _)| !name.starts_with('_'))
        .collect();

    // The hidden `_io` classes leave the namespace.
    let mut hidden = Vec::new();
    {
        let mut m = module.borrow_mut();
        for (name, error_name) in HIDDEN_IO_CLASSES {
            let class = class_of(m.attrs.shift_remove(name), name)?;
            {
                let mut c = class.borrow_mut();
                c.attrs
                    .insert("__module__".to_string(), Value::string("_io"));
                c.error_name = Some(error_name);
                c.bump_mutation_version();
            }
            hidden.push(class);
        }
    }
    let rwpair = hidden.pop().expect("three hidden classes");
    let writer = hidden.pop().expect("three hidden classes");
    let reader = hidden.pop().expect("three hidden classes");

    // The defs the source defines over the `_socket` names.
    let own: Vec<(String, Value)> = module.borrow().attrs_snapshot().into_iter().collect();
    {
        let mut m = module.borrow_mut();
        let keep_dunders: Vec<(String, Value)> = own
            .iter()
            .filter(|(name, _)| name.starts_with("__"))
            .cloned()
            .collect();
        m.attrs.clear();
        for (name, value) in keep_dunders {
            m.insert_attr(name, value);
        }
        m.insert_attr("__doc__".to_string(), Value::string(docs::MODULE_DOC));
        m.insert_attr("_socket".to_string(), c_module.clone());
        for (name, value) in &exports {
            m.insert_attr(name.clone(), value.clone());
        }
        for (name, value) in own.into_iter().filter(|(n, _)| !n.starts_with("__")) {
            m.insert_attr(name, value);
        }
    }

    // `class socket(_socket.socket)` / `class SocketIO(io.RawIOBase)`.
    let c_socket = class_of(
        c_module_rc.borrow().get_attr_value("socket"),
        "_socket.socket",
    )?;
    let socket_cls = class_of(module.borrow().get_attr_value("socket"), "socket")?;
    link_class_bases(&socket_cls, vec![Rc::clone(&c_socket)]);
    {
        let mut c = socket_cls.borrow_mut();
        c.attrs
            .insert("__doc__".to_string(), Value::string(docs::SOCKET_DOC));
        crate::builtin_modules::_socket::reorder_namespace(
            &mut c.attrs,
            &SOCKET_CLASS_ORDER,
            false,
        );
        c.bump_mutation_version();
    }
    let io = interp.load_module("io")?;
    let raw_io_base = class_of(Some(interp.get_attr(&io, "RawIOBase")?), "io.RawIOBase")?;
    let socket_io_cls = class_of(module.borrow().get_attr_value("SocketIO"), "SocketIO")?;
    link_class_bases(&socket_io_cls, vec![raw_io_base]);
    {
        let mut c = socket_io_cls.borrow_mut();
        c.attrs
            .insert("__doc__".to_string(), Value::string(docs::SOCKET_IO_DOC));
        crate::builtin_modules::_socket::reorder_namespace(&mut c.attrs, &SOCKET_IO_ORDER, false);
        c.bump_mutation_version();
    }

    // import os, sys, io, selectors; from enum import IntEnum, IntFlag;
    // import errno
    let os = interp.load_module("os")?;
    let sys = interp.load_module("sys")?;
    let selectors = interp.load_module("selectors")?;
    let enum_mod = interp.load_module("enum")?;
    let int_enum = interp.get_attr(&enum_mod, "IntEnum")?;
    let int_flag = interp.get_attr(&enum_mod, "IntFlag")?;
    let errno = interp.load_module("errno")?;
    let ebadf = interp.get_attr(&errno, "EBADF")?;
    let eagain = interp.get_attr(&errno, "EAGAIN")?;
    let ewouldblock = interp.get_attr(&errno, "EWOULDBLOCK")?;

    // `__all__ = [...]; __all__.extend(os._get_exports_list(_socket))`.
    let mut all: Vec<String> = ALL_HEAD.iter().map(|s| (*s).to_string()).collect();
    let mut c_names: Vec<String> = exports.iter().map(|(name, _)| name.clone()).collect();
    c_names.sort();
    all.extend(c_names);
    if cfg!(windows) {
        all.push("errorTab".to_string());
        // `if hasattr(_socket.socket, "share")`.
        all.push("fromshare".to_string());
    }
    if !all.iter().any(|name| name == "socketpair") {
        all.push("socketpair".to_string());
    }

    {
        let mut m = module.borrow_mut();
        for (name, value) in [
            ("os", os),
            ("sys", sys),
            ("io", io),
            ("selectors", selectors),
            ("IntEnum", int_enum),
            ("IntFlag", int_flag),
            ("errno", errno),
            ("EBADF", ebadf),
            ("EAGAIN", eagain.clone()),
            ("EWOULDBLOCK", ewouldblock.clone()),
            (
                "__all__",
                Value::list(all.iter().map(|n| Value::string(n.as_str())).collect()),
            ),
        ] {
            m.insert_attr(name.to_string(), value);
        }
    }

    STATE.with(|slot| {
        *slot.borrow_mut() = Some(State {
            module: Rc::clone(module),
            buffered_reader: reader,
            buffered_writer: writer,
            buffered_rwpair: rwpair,
            text_wrapper: None,
        });
    });

    convert_enum(interp, module, "AddressFamily", "AF_", false)?;
    convert_enum(interp, module, "SocketKind", "SOCK_", false)?;
    convert_enum(interp, module, "MsgFlag", "MSG_", true)?;
    convert_enum(interp, module, "AddressInfo", "AI_", true)?;

    // `_blocking_errnos = { EAGAIN, EWOULDBLOCK }`, `_GLOBAL_DEFAULT_TIMEOUT
    // = object()`, the WSA `errorTab`.
    let builtins = interp.load_module("builtins")?;
    let set_class = interp.get_attr(&builtins, "set")?;
    let object_class = interp.get_attr(&builtins, "object")?;
    let blocking = interp.call_function_expanded(
        set_class,
        &[ExpandedCallArg {
            name: None,
            value: Value::list(vec![eagain, ewouldblock]),
        }],
    )?;
    let default_timeout = interp.call_function_expanded(object_class, &[])?;
    {
        let mut m = module.borrow_mut();
        m.insert_attr("_LOCALHOST".to_string(), Value::string("127.0.0.1"));
        m.insert_attr("_LOCALHOST_V6".to_string(), Value::string("::1"));
        m.insert_attr("_blocking_errnos".to_string(), blocking);
        m.insert_attr("_GLOBAL_DEFAULT_TIMEOUT".to_string(), default_timeout);
        #[cfg(windows)]
        {
            let table = Value::dict(crate::value::PyDict::default());
            for &(code, text) in crate::builtin_modules::_socket::error_tab() {
                table.dict_insert(crate::value::PyKey::Int(code), Value::string(text))?;
            }
            m.insert_attr("errorTab".to_string(), table);
        }
    }

    // The namespace in the source's order: dunders, `_socket` and its
    // exports, then the module's own statements.
    {
        let mut m = module.borrow_mut();
        let attrs = &mut m.attrs;
        for name in MODULE_TAIL_ORDER {
            if name == "socket" || name == "getaddrinfo" || name == "SocketType" {
                continue;
            }
            if let Some(value) = attrs.shift_remove(name) {
                attrs.insert(name.to_string(), value);
            }
        }
    }
    Ok(())
}

pyrust_module! {
    exception _GiveupOnSendfile;

    class socket {
        fn __init__(args) -> Result<Value> {
            methods::socket_init(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            methods::socket_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            methods::socket_exit(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            methods::socket_repr(_interp, args)
        }

        fn __getstate__(args) -> Result<Value> {
            methods::socket_getstate(_interp, args)
        }

        fn dup(args) -> Result<Value> {
            methods::socket_dup(_interp, args)
        }

        fn accept(args) -> Result<Value> {
            methods::socket_accept(_interp, args)
        }

        fn makefile(args) -> Result<Value> {
            methods::socket_makefile(_interp, args)
        }

        fn _sendfile_use_sendfile(args) -> Result<Value> {
            methods::sendfile_use_sendfile(_interp, args)
        }

        fn _sendfile_use_send(args) -> Result<Value> {
            methods::sendfile_use_send(_interp, args)
        }

        fn _check_sendfile_params(args) -> Result<Value> {
            methods::check_sendfile_params(_interp, args)
        }

        fn sendfile(args) -> Result<Value> {
            methods::socket_sendfile(_interp, args)
        }

        fn _decref_socketios(args) -> Result<Value> {
            methods::decref_socketios(_interp, args)
        }

        fn _real_close(args) -> Result<Value> {
            methods::real_close(_interp, args)
        }

        fn close(args) -> Result<Value> {
            methods::socket_close(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            methods::socket_detach(_interp, args)
        }

        #[getter]
        fn family(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            methods::socket_family(_interp, self_val.0)
        }

        #[getter("type")]
        fn sock_type(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            methods::socket_type(_interp, self_val.0)
        }

        fn get_inheritable(args) -> Result<Value> {
            methods::get_inheritable(_interp, args)
        }

        fn set_inheritable(args) -> Result<Value> {
            methods::set_inheritable(_interp, args)
        }
    }

    fn _intenum_converter(args) -> Result<Value> {
        methods::intenum_converter_fn(_interp, args)
    }

    fn fromfd(args) -> Result<Value> {
        methods::fromfd(_interp, args)
    }

    #[cfg(windows)]
    fn fromshare(args) -> Result<Value> {
        methods::fromshare(_interp, args)
    }

    fn socketpair(args) -> Result<Value> {
        methods::socketpair(_interp, args)
    }

    class SocketIO {
        fn __init__(args) -> Result<Value> {
            socket_io::init(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            socket_io::readinto(_interp, args)
        }

        fn write(args) -> Result<Value> {
            socket_io::write(_interp, args)
        }

        fn readable(args) -> Result<Value> {
            socket_io::readable(_interp, args)
        }

        fn writable(args) -> Result<Value> {
            socket_io::writable(_interp, args)
        }

        fn seekable(args) -> Result<Value> {
            socket_io::seekable(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            socket_io::fileno(_interp, args)
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            socket_io::name(_interp, self_val.0)
        }

        #[getter]
        fn mode(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            socket_io::mode(_interp, self_val.0)
        }

        fn close(args) -> Result<Value> {
            socket_io::close(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            socket_io::del(_interp, args)
        }

        // The `io.RawIOBase` / `io.IOBase` defaults (pyrust's are empty).
        fn read(args) -> Result<Value> {
            socket_io::read(_interp, args)
        }

        fn readall(args) -> Result<Value> {
            socket_io::readall(_interp, args)
        }

        fn readline(args) -> Result<Value> {
            socket_io::readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            socket_io::readlines(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            socket_io::writelines(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            socket_io::flush(_interp, args)
        }

        fn isatty(args) -> Result<Value> {
            socket_io::isatty(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            socket_io::seek(_interp, args)
        }

        fn tell(args) -> Result<Value> {
            socket_io::tell(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            socket_io::truncate(_interp, args)
        }

        fn _checkClosed(args) -> Result<Value> {
            socket_io::check_closed_method(_interp, args)
        }

        fn _checkReadable(args) -> Result<Value> {
            socket_io::check_readable_method(_interp, args)
        }

        fn _checkWritable(args) -> Result<Value> {
            socket_io::check_writable_method(_interp, args)
        }

        fn _checkSeekable(args) -> Result<Value> {
            socket_io::check_seekable_method(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            socket_io::iter(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            socket_io::next(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            socket_io::enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            socket_io::exit(_interp, args)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            socket_io::closed(_interp, self_val.0)
        }
    }

    fn getfqdn(args) -> Result<Value> {
        methods::getfqdn(_interp, args)
    }

    fn create_connection(args) -> Result<Value> {
        methods::create_connection(_interp, args)
    }

    fn has_dualstack_ipv6(args) -> Result<Value> {
        methods::has_dualstack_ipv6(_interp, args)
    }

    fn create_server(args) -> Result<Value> {
        methods::create_server(_interp, args)
    }

    fn getaddrinfo(args) -> Result<Value> {
        methods::getaddrinfo(_interp, args)
    }

    // ── `makefile()`'s hidden `_io` classes (removed from the namespace) ──

    class BufferedReader {
        fn __init__(args) -> Result<Value> {
            buffered::reader_init(_interp, args)
        }

        fn read(args) -> Result<Value> {
            buffered::read(_interp, args)
        }

        fn read1(args) -> Result<Value> {
            buffered::read1(_interp, args)
        }

        fn readinto(args) -> Result<Value> {
            buffered::readinto(_interp, args, false)
        }

        fn readinto1(args) -> Result<Value> {
            buffered::readinto(_interp, args, true)
        }

        fn readline(args) -> Result<Value> {
            buffered::readline(_interp, args)
        }

        fn readlines(args) -> Result<Value> {
            buffered::readlines(_interp, args)
        }

        fn peek(args) -> Result<Value> {
            buffered::peek(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            buffered::next(_interp, args)
        }

        fn write(args) -> Result<Value> {
            buffered::unsupported_write(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            buffered::writelines(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            buffered::flush(_interp, args)
        }

        fn close(args) -> Result<Value> {
            buffered::close(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            buffered::del(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            buffered::detach(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            buffered::forward(_interp, args, "fileno")
        }

        fn isatty(args) -> Result<Value> {
            buffered::forward(_interp, args, "isatty")
        }

        fn readable(args) -> Result<Value> {
            buffered::forward(_interp, args, "readable")
        }

        fn writable(args) -> Result<Value> {
            buffered::forward(_interp, args, "writable")
        }

        fn seekable(args) -> Result<Value> {
            buffered::forward(_interp, args, "seekable")
        }

        fn tell(args) -> Result<Value> {
            buffered::tell(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            buffered::seek(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            buffered::truncate(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            buffered::iter(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            buffered::iter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            buffered::exit(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            buffered::repr(_interp, args)
        }

        #[getter]
        fn raw(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            buffered::raw(self_val.0)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            buffered::raw_attr(_interp, self_val.0, "closed")
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            buffered::raw_attr(_interp, self_val.0, "name")
        }

        #[getter]
        fn mode(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            buffered::raw_attr(_interp, self_val.0, "mode")
        }
    }

    class BufferedWriter {
        fn __init__(args) -> Result<Value> {
            buffered::writer_init(_interp, args)
        }

        fn write(args) -> Result<Value> {
            buffered::write(_interp, args)
        }

        fn writelines(args) -> Result<Value> {
            buffered::writelines(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            buffered::flush(_interp, args)
        }

        fn close(args) -> Result<Value> {
            buffered::close(_interp, args)
        }

        fn __del__(args) -> Result<Value> {
            buffered::del(_interp, args)
        }

        fn detach(args) -> Result<Value> {
            buffered::detach(_interp, args)
        }

        fn read(args) -> Result<Value> {
            buffered::unsupported_read(_interp, args, "read")
        }

        fn read1(args) -> Result<Value> {
            buffered::unsupported_read(_interp, args, "read1")
        }

        fn readinto(args) -> Result<Value> {
            buffered::unsupported_read(_interp, args, "readinto")
        }

        fn readline(args) -> Result<Value> {
            buffered::unsupported_read(_interp, args, "read")
        }

        fn fileno(args) -> Result<Value> {
            buffered::forward(_interp, args, "fileno")
        }

        fn isatty(args) -> Result<Value> {
            buffered::forward(_interp, args, "isatty")
        }

        fn readable(args) -> Result<Value> {
            buffered::forward(_interp, args, "readable")
        }

        fn writable(args) -> Result<Value> {
            buffered::forward(_interp, args, "writable")
        }

        fn seekable(args) -> Result<Value> {
            buffered::forward(_interp, args, "seekable")
        }

        fn tell(args) -> Result<Value> {
            buffered::tell(_interp, args)
        }

        fn seek(args) -> Result<Value> {
            buffered::seek(_interp, args)
        }

        fn truncate(args) -> Result<Value> {
            buffered::truncate(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            buffered::iter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            buffered::exit(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            buffered::repr(_interp, args)
        }

        #[getter]
        fn raw(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            buffered::raw(self_val.0)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            buffered::raw_attr(_interp, self_val.0, "closed")
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            buffered::raw_attr(_interp, self_val.0, "name")
        }

        #[getter]
        fn mode(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            buffered::raw_attr(_interp, self_val.0, "mode")
        }
    }

    class BufferedRWPair {
        fn __init__(args) -> Result<Value> {
            buffered::rwpair_init(_interp, args)
        }

        fn read(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, false, "read")
        }

        fn peek(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, false, "peek")
        }

        fn read1(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, false, "read1")
        }

        fn readinto(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, false, "readinto")
        }

        fn readinto1(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, false, "readinto1")
        }

        fn readline(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, false, "readline")
        }

        fn readlines(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, false, "readlines")
        }

        fn __next__(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, false, "__next__")
        }

        fn write(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, true, "write")
        }

        fn writelines(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, true, "writelines")
        }

        fn flush(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, true, "flush")
        }

        fn readable(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, false, "readable")
        }

        fn writable(args) -> Result<Value> {
            buffered::pair_forward(_interp, args, true, "writable")
        }

        fn isatty(args) -> Result<Value> {
            buffered::pair_isatty(_interp, args)
        }

        fn close(args) -> Result<Value> {
            buffered::pair_close(_interp, args)
        }

        fn fileno(args) -> Result<Value> {
            buffered::pair_unsupported(_interp, args, "fileno")
        }

        fn seekable(args) -> Result<Value> {
            buffered::pair_seekable(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            buffered::iter(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            buffered::iter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            buffered::exit(_interp, args)
        }

        #[getter]
        fn closed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            buffered::pair_closed(_interp, self_val.0)
        }
    }
}
