//! The binary layers of a standard stream: the buffered `.buffer`
//! (`_io.BufferedReader` for stdin, `_io.BufferedWriter` for stdout and
//! stderr) and the raw `.buffer.raw` (`_io.FileIO`).
//!
//! Both exchange bytes with the process handles directly (see `os_io`), so
//! writes through any layer keep program order and reads of stdin through any
//! layer consume one byte sequence.  The error messages and argument checks
//! follow `Modules/_io/bufferedio.c`, `fileio.c` and `iobase.c` of CPython
//! 3.12.3.

use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_core::{
    BuiltinState, BuiltinTypeOps, PyError, PyErrorKind, Result, Value, builtin_ops_is,
};

use super::{
    NativeHost, StdioHost, StdioKind, StdioShared, at_most_one, no_args, no_kwargs, one_arg,
    optional_ssize, os_io, ssize, type_error, type_name_of, unsupported, value_error,
};

// ── Ops and state ────────────────────────────────────────────────────────────

/// `_io.BufferedReader` / `_io.BufferedWriter` over a standard stream.
pub(super) struct BufferOps {
    type_name: &'static str,
    /// The method-owner prefix of argument errors (`BufferedWriter`).
    owner: &'static str,
}

const READER_OPS: &BufferOps = &BufferOps {
    type_name: "_io.BufferedReader",
    owner: "BufferedReader",
};

const WRITER_OPS: &BufferOps = &BufferOps {
    type_name: "_io.BufferedWriter",
    owner: "BufferedWriter",
};

/// `_io.FileIO` over a standard stream's file descriptor.
pub(super) struct RawOps;

const RAW_OPS: &RawOps = &RawOps;

/// The state of a buffered or raw layer.
struct LayerState {
    shared: Rc<StdioShared>,
    /// The raw `FileIO` under a buffered layer (`None` for the raw layer).
    raw: Option<Value>,
    /// A buffered layer after `detach()`.
    detached: bool,
    /// The instance `__dict__` (`FileIO.name` lives here, as in CPython).
    attrs: IndexMap<String, Value>,
}

pub(super) fn is_binary_ops(ops: &dyn BuiltinTypeOps) -> bool {
    builtin_ops_is::<BufferOps>(ops) || builtin_ops_is::<RawOps>(ops)
}

fn make_raw(shared: Rc<StdioShared>) -> Value {
    let mut attrs = IndexMap::new();
    attrs.insert("name".to_string(), Value::string(shared.kind.name()));
    Value::builtin_object(
        RAW_OPS,
        Box::new(LayerState {
            shared,
            raw: None,
            detached: false,
            attrs,
        }),
    )
}

/// The `.buffer` of a text layer: a buffered layer over a raw one, or the
/// raw layer alone when `buffered` is false (`-u` stdout and stderr).
pub(super) fn make_layer(shared: Rc<StdioShared>, buffered: bool) -> Value {
    if !buffered {
        return make_raw(shared);
    }
    let ops = if shared.kind.readable() {
        READER_OPS
    } else {
        WRITER_OPS
    };
    let raw = make_raw(Rc::clone(&shared));
    Value::builtin_object(
        ops,
        Box::new(LayerState {
            shared,
            raw: Some(raw),
            detached: false,
            attrs: IndexMap::new(),
        }),
    )
}

fn with_layer<R>(state: &BuiltinState, f: impl FnOnce(&LayerState) -> R) -> R {
    let borrow = state.borrow();
    f(borrow
        .downcast_ref::<LayerState>()
        .expect("stdio: bad binary layer state"))
}

fn with_layer_mut<R>(state: &BuiltinState, f: impl FnOnce(&mut LayerState) -> R) -> R {
    let mut borrow = state.borrow_mut();
    f(borrow
        .downcast_mut::<LayerState>()
        .expect("stdio: bad binary layer state"))
}

/// What a method call needs to know about its layer.
#[derive(Clone, Copy)]
struct Layer {
    kind: StdioKind,
    closed: bool,
}

impl Layer {
    fn readable(self) -> bool {
        self.kind.readable()
    }
}

fn layer_of(state: &BuiltinState) -> Layer {
    with_layer(state, |l| Layer {
        kind: l.shared.kind,
        closed: l.shared.closed.get(),
    })
}

fn close_layer(state: &BuiltinState) {
    with_layer(state, |l| l.shared.closed.set(true));
}

// ── Errors ───────────────────────────────────────────────────────────────────

/// `CHECK_CLOSED` of a buffered layer and the closed checks of the IOBase
/// methods (`... of closed file`).
fn closed(msg: &str) -> PyError {
    value_error(msg)
}

/// `err_closed` of `FileIO` (no final period).
fn raw_closed() -> PyError {
    value_error("I/O operation on closed file")
}

/// `iobase_check_closed` (with a final period).
fn iobase_closed() -> PyError {
    value_error("I/O operation on closed file.")
}

fn os_error(errno: i64, strerror: &str) -> PyError {
    PyError::new(PyErrorKind::OsError {
        class_name: "OSError",
        errno,
        strerror: strerror.to_string(),
        filename: None,
        filename2: None,
        winerror: None,
    })
}

/// `lseek()` on a pipe or terminal: `EINVAL` from the Windows CRT, `ESPIPE`
/// elsewhere.
fn seek_error() -> PyError {
    if cfg!(windows) {
        os_error(22, "Invalid argument")
    } else {
        os_error(29, "Illegal seek")
    }
}

fn detached_error() -> PyError {
    value_error("raw stream has been detached")
}

fn bytes_required(value: &Value) -> PyError {
    type_error(format!(
        "a bytes-like object is required, not '{}'",
        type_name_of(value)
    ))
}

fn readinto_target_error(value: &Value) -> PyError {
    type_error(format!(
        "readinto() argument must be read-write bytes-like object, not {}",
        type_name_of(value)
    ))
}

fn stop_iteration() -> PyError {
    PyError::named("StopIteration", String::new())
}

// ── Attributes ───────────────────────────────────────────────────────────────

fn buffer_getattr(state: &BuiltinState, name: &str) -> Option<Value> {
    with_layer(state, |l| {
        if l.detached && matches!(name, "name" | "mode" | "closed" | "raw") {
            return None;
        }
        match name {
            "raw" => l.raw.clone(),
            "closed" => Some(Value::bool_(l.shared.closed.get())),
            "name" | "mode" => {
                let raw = l.raw.as_ref()?;
                let pyrust_core::ValueKind::BuiltinObject { state, .. } = raw.kind() else {
                    return None;
                };
                raw_getattr(state, name)
            }
            _ => l.attrs.get(name).cloned(),
        }
    })
}

fn raw_getattr(state: &BuiltinState, name: &str) -> Option<Value> {
    with_layer(state, |l| match name {
        "mode" => Some(Value::string(if l.shared.kind.readable() {
            "rb"
        } else {
            "wb"
        })),
        "closed" => Some(Value::bool_(l.shared.closed.get())),
        "closefd" => Some(Value::bool_(false)),
        _ => l.attrs.get(name).cloned(),
    })
}

/// The attributes a layer refuses to set or delete.
fn readonly_error(type_name: &str, is_raw: bool, name: &str) -> Option<PyError> {
    let getset = if is_raw {
        matches!(name, "mode" | "closed" | "closefd")
    } else {
        matches!(name, "name" | "mode" | "closed")
    };
    if getset {
        return Some(PyError::named(
            "AttributeError",
            format!("attribute '{name}' of '{type_name}' objects is not writable"),
        ));
    }
    if !is_raw && name == "raw" {
        return Some(PyError::named(
            "AttributeError",
            "readonly attribute".to_string(),
        ));
    }
    None
}

fn set_attr(
    type_name: &str,
    is_raw: bool,
    state: &BuiltinState,
    name: &str,
    value: Value,
) -> Result<()> {
    if let Some(error) = readonly_error(type_name, is_raw, name) {
        return Err(error);
    }
    with_layer_mut(state, |l| {
        l.attrs.insert(name.to_string(), value);
    });
    Ok(())
}

pub(super) fn delete_attr(
    ops: &dyn BuiltinTypeOps,
    state: &BuiltinState,
    name: &str,
) -> Result<()> {
    let type_name = ops.type_name();
    let is_raw = builtin_ops_is::<RawOps>(ops);
    if let Some(error) = readonly_error(type_name, is_raw, name) {
        return Err(error);
    }
    with_layer_mut(state, |l| match l.attrs.shift_remove(name) {
        Some(_) => Ok(()),
        None => Err(PyError::attribute_error(
            format!("'{type_name}' object has no attribute '{name}'"),
            Some(name.to_string()),
            None,
        )),
    })
}

fn buffer_repr(type_name: &str, state: &BuiltinState) -> String {
    match buffer_getattr(state, "name") {
        Some(name) => format!("<{type_name} name={}>", name.repr_raw()),
        None => format!("<{type_name}>"),
    }
}

fn raw_repr(state: &BuiltinState) -> String {
    with_layer(state, |l| {
        if l.shared.closed.get() {
            return "<_io.FileIO [closed]>".to_string();
        }
        let mode = if l.shared.kind.readable() { "rb" } else { "wb" };
        match l.attrs.get("name") {
            Some(name) => format!(
                "<_io.FileIO name={} mode='{mode}' closefd=False>",
                name.repr_raw()
            ),
            None => format!(
                "<_io.FileIO fd={} mode='{mode}' closefd=False>",
                l.shared.kind.fd()
            ),
        }
    })
}

const IOBASE_METHODS: [&str; 15] = [
    "flush",
    "fileno",
    "isatty",
    "readable",
    "writable",
    "seekable",
    "tell",
    "seek",
    "truncate",
    "close",
    "readline",
    "readlines",
    "writelines",
    "__enter__",
    "__exit__",
];

fn buffer_has_method(reader: bool, name: &str) -> bool {
    IOBASE_METHODS.contains(&name)
        || matches!(
            name,
            "write"
                | "read"
                | "read1"
                | "readinto"
                | "readinto1"
                | "detach"
                | "__iter__"
                | "__next__"
        )
        || (reader && name == "peek")
}

fn raw_has_method(name: &str) -> bool {
    IOBASE_METHODS.contains(&name)
        || matches!(
            name,
            "write" | "read" | "readall" | "readinto" | "__iter__" | "__next__"
        )
}

// ── Shared IOBase methods ────────────────────────────────────────────────────

/// `IOBase.writelines(lines, /)`: `self.write(item)` for every item.
fn writelines(
    receiver: &Value,
    closed_now: bool,
    lines: &Value,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    if closed_now {
        return Err(iobase_closed());
    }
    for line in host.iterate(lines)? {
        super::call_stdio_method(receiver, "write", vec![line], &IndexMap::new(), host)?;
    }
    Ok(Value::none())
}

/// `IOBase.readlines(hint=-1, /)`: `self.readline()` until end of file or
/// `hint` bytes.
fn readlines(
    receiver: &Value,
    closed_now: bool,
    hint: i64,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    if closed_now {
        return Err(iobase_closed());
    }
    let mut lines = Vec::new();
    let mut total = 0usize;
    loop {
        let line =
            super::call_stdio_method(receiver, "readline", Vec::new(), &IndexMap::new(), host)?;
        let len = match line.kind() {
            pyrust_core::ValueKind::Bytes(bytes) => bytes.len(),
            _ => 0,
        };
        if len == 0 {
            break;
        }
        total += len;
        lines.push(line);
        if hint > 0 && total > hint as usize {
            break;
        }
    }
    Ok(Value::list(lines))
}

/// `seek(target, whence=0, /)` argument count checks.
fn seek_arity(kwargs: &IndexMap<String, Value>, args: &[Value], owner: &str) -> Result<()> {
    no_kwargs(owner, "seek", kwargs)?;
    match args.len() {
        0 => Err(type_error(
            "seek expected at least 1 argument, got 0".to_string(),
        )),
        1 | 2 => Ok(()),
        n => Err(type_error(format!(
            "seek expected at most 2 arguments, got {n}"
        ))),
    }
}

/// The bytes `value` exports, or the bytes-like `TypeError`.
fn bytes_arg(value: &Value, host: &mut dyn StdioHost) -> Result<Vec<u8>> {
    host.bytes_like(value)?.ok_or_else(|| bytes_required(value))
}

/// Read into the writable buffer `target` from stdin.
fn readinto(
    target: &Value,
    once: bool,
    check: impl FnOnce() -> Result<()>,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    // Argument Clinic converts the buffer before the method checks `closed`.
    let mut check = Some(check);
    let mut fill = |data: &mut [u8]| -> Result<usize> {
        if let Some(check) = check.take() {
            check()?;
        }
        os_io::read_into(data, once)
    };
    match host.readinto(target, &mut fill)? {
        Some(count) => Ok(Value::int(count as i64)),
        None => Err(readinto_target_error(target)),
    }
}

// ── Buffered layer ───────────────────────────────────────────────────────────

fn buffer_call(
    receiver: &Value,
    ops: &BufferOps,
    state: &BuiltinState,
    method: &str,
    args: Vec<Value>,
    kwargs: &IndexMap<String, Value>,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    let owner = ops.owner;
    let layer = layer_of(state);
    let reader = layer.readable();
    let detached = with_layer(state, |l| l.detached);
    if detached && !matches!(method, "readable" | "writable") {
        return Err(detached_error());
    }
    match method {
        "write" if reader => Err(unsupported("write")),
        "write" => {
            let data = one_arg(owner, method, args, kwargs)?;
            let data = bytes_arg(&data, host)?;
            if layer.closed {
                return Err(closed("write to closed file"));
            }
            os_io::write_pieces(layer.kind, &[&data], true, false);
            Ok(Value::int(data.len() as i64))
        }
        "writelines" => {
            let lines = one_arg("_IOBase", method, args, kwargs)?;
            writelines(receiver, layer.closed, &lines, host)
        }
        "flush" => {
            no_args(owner, method, &args, kwargs)?;
            if layer.closed {
                // The reader forwards to `FileIO.flush` (IOBase's).
                return Err(if reader {
                    iobase_closed()
                } else {
                    closed("flush of closed file")
                });
            }
            os_io::flush(layer.kind);
            Ok(Value::none())
        }
        "fileno" | "isatty" | "seekable" => {
            no_args(owner, method, &args, kwargs)?;
            if layer.closed {
                return Err(raw_closed());
            }
            Ok(match method {
                "fileno" => Value::int(layer.kind.fd()),
                "isatty" => Value::bool_(os_io::is_terminal(layer.kind)),
                _ => Value::bool_(false),
            })
        }
        // `BufferedReader.writable()` and `BufferedWriter.readable()` are
        // IOBase's constant `False`.
        "readable" | "writable" => {
            let forwarded = (method == "readable") == reader;
            if !forwarded {
                no_args("_IOBase", method, &args, kwargs)?;
                return Ok(Value::bool_(false));
            }
            no_args(owner, method, &args, kwargs)?;
            if detached {
                return Err(detached_error());
            }
            if layer.closed {
                return Err(raw_closed());
            }
            Ok(Value::bool_(true))
        }
        "tell" => {
            no_args(owner, method, &args, kwargs)?;
            if layer.closed {
                return Err(raw_closed());
            }
            Err(seek_error())
        }
        "seek" => {
            seek_arity(kwargs, &args, owner)?;
            if layer.closed {
                return Err(closed("seek of closed file"));
            }
            Err(unsupported("File or stream is not seekable."))
        }
        "truncate" => {
            let pos = at_most_one(owner, method, args, kwargs)?;
            if layer.closed {
                return Err(closed("truncate of closed file"));
            }
            if reader {
                return Err(unsupported("truncate"));
            }
            os_io::flush(layer.kind);
            Err(truncate_error(pos.as_ref()))
        }
        "close" => {
            no_args(owner, method, &args, kwargs)?;
            if !layer.closed {
                os_io::flush(layer.kind);
                close_layer(state);
            }
            Ok(Value::none())
        }
        "detach" => {
            no_args(owner, method, &args, kwargs)?;
            os_io::flush(layer.kind);
            Ok(with_layer_mut(state, |l| {
                l.detached = true;
                l.raw.take().unwrap_or_else(Value::none)
            }))
        }
        "__enter__" | "__iter__" => {
            no_args("_IOBase", method, &args, kwargs)?;
            if layer.closed {
                return Err(iobase_closed());
            }
            Ok(receiver.clone())
        }
        "__exit__" => {
            no_kwargs("_IOBase", method, kwargs)?;
            buffer_call(receiver, ops, state, "close", Vec::new(), kwargs, host)
        }
        "readlines" => {
            let hint = at_most_one("_IOBase", method, args, kwargs)?;
            let hint = optional_ssize(host, hint.as_ref())?;
            readlines(receiver, layer.closed, hint, host)
        }
        // The writer inherits BufferedIOBase's unsupported readers.
        "read" | "readline" | "readinto" | "__next__" if !reader => Err(unsupported("read")),
        "read1" | "readinto1" if !reader => Err(unsupported("read1")),
        "read" => {
            let size = at_most_one(owner, method, args, kwargs)?;
            let size = optional_ssize(host, size.as_ref())?;
            if layer.closed {
                return Err(closed("read of closed file"));
            }
            let data = match size {
                -1 => os_io::read_to_end()?,
                n if n < -1 => {
                    return Err(value_error("read length must be non-negative or -1"));
                }
                n => os_io::read_exact_or_eof(n as usize)?,
            };
            Ok(Value::bytes(data))
        }
        "read1" => {
            let size = at_most_one(owner, method, args, kwargs)?;
            let size = match size {
                Some(value) => ssize(host, &value)?,
                None => -1,
            };
            if layer.closed {
                return Err(closed("read of closed file"));
            }
            let limit = (size >= 0).then_some(size as usize);
            if limit == Some(0) {
                return Ok(Value::bytes(Vec::new()));
            }
            Ok(Value::bytes(os_io::read_once(limit)?))
        }
        "peek" => {
            let size = at_most_one(owner, method, args, kwargs)?;
            if let Some(value) = size {
                ssize(host, &value)?;
            }
            if layer.closed {
                return Err(closed("peek of closed file"));
            }
            Ok(Value::bytes(os_io::peek()?))
        }
        "readline" => {
            let size = at_most_one(owner, method, args, kwargs)?;
            let size = optional_ssize(host, size.as_ref())?;
            if layer.closed {
                return Err(closed("readline of closed file"));
            }
            Ok(Value::bytes(read_line(size)?))
        }
        "__next__" => {
            no_args(owner, method, &args, kwargs)?;
            if layer.closed {
                return Err(closed("readline of closed file"));
            }
            let line = os_io::read_line()?;
            if line.is_empty() {
                return Err(stop_iteration());
            }
            Ok(Value::bytes(line))
        }
        "readinto" | "readinto1" => {
            let target = one_arg(owner, method, args, kwargs)?;
            let is_closed = layer.closed;
            readinto(
                &target,
                method == "readinto1",
                || {
                    if is_closed {
                        Err(closed("readinto of closed file"))
                    } else {
                        Ok(())
                    }
                },
                host,
            )
        }
        _ => Err(PyError::attribute_error(
            format!("'{}' object has no attribute '{method}'", ops.type_name),
            Some(method.to_string()),
            Some(receiver.clone()),
        )),
    }
}

/// `readline(size)` of stdin bytes.
fn read_line(size: i64) -> Result<Vec<u8>> {
    if size < 0 {
        os_io::read_line()
    } else {
        os_io::read_line_limited(size as usize)
    }
}

/// `FileIO.truncate(size)` on a pipe or terminal: the current position comes
/// from `lseek()` when `size` is `None`, and `ftruncate()` fails otherwise.
fn truncate_error(pos: Option<&Value>) -> PyError {
    match pos {
        Some(value) if !value.is_none() => os_error(22, "Invalid argument"),
        _ => seek_error(),
    }
}

// ── Raw layer ────────────────────────────────────────────────────────────────

/// A `FileIO` method whose clinic signature takes no arguments
/// (`close() takes no arguments`).
fn raw_no_args(method: &str, args: &[Value], kwargs: &IndexMap<String, Value>) -> Result<()> {
    if args.is_empty() && kwargs.is_empty() {
        return Ok(());
    }
    Err(type_error(format!("{method}() takes no arguments")))
}

fn raw_call(
    receiver: &Value,
    state: &BuiltinState,
    method: &str,
    args: Vec<Value>,
    kwargs: &IndexMap<String, Value>,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    const OWNER: &str = "FileIO";
    let layer = layer_of(state);
    let reader = layer.readable();
    let check_open = || {
        if layer.closed {
            Err(raw_closed())
        } else {
            Ok(())
        }
    };
    match method {
        "write" => {
            if !kwargs.is_empty() {
                return Err(type_error("write() takes no keyword arguments".to_string()));
            }
            match args.len() {
                0 => {
                    return Err(type_error(
                        "write() takes exactly 1 positional argument (0 given)".to_string(),
                    ));
                }
                1 => {}
                n => {
                    return Err(type_error(format!(
                        "write() takes at most 1 argument ({n} given)"
                    )));
                }
            }
            let data = bytes_arg(&args[0], host)?;
            check_open()?;
            if reader {
                return Err(unsupported("File not open for writing"));
            }
            os_io::write_pieces(layer.kind, &[&data], true, false);
            Ok(Value::int(data.len() as i64))
        }
        "read" => {
            let size = at_most_one(OWNER, method, args, kwargs)?;
            let size = optional_ssize(host, size.as_ref())?;
            check_open()?;
            if !reader {
                return Err(unsupported("File not open for reading"));
            }
            if size < 0 {
                return Ok(Value::bytes(os_io::read_to_end()?));
            }
            if size == 0 {
                return Ok(Value::bytes(Vec::new()));
            }
            Ok(Value::bytes(os_io::read_once(Some(size as usize))?))
        }
        "readall" => {
            raw_no_args(method, &args, kwargs)?;
            check_open()?;
            if !reader {
                // `read()` on a write-only descriptor.
                return Err(os_error(9, "Bad file descriptor"));
            }
            Ok(Value::bytes(os_io::read_to_end()?))
        }
        "readinto" => {
            let target = one_arg(OWNER, method, args, kwargs)?;
            readinto(
                &target,
                true,
                || {
                    check_open()?;
                    if reader {
                        Ok(())
                    } else {
                        Err(unsupported("File not open for reading"))
                    }
                },
                host,
            )
        }
        "readline" => {
            let size = at_most_one("_IOBase", method, args, kwargs)?;
            let size = optional_ssize(host, size.as_ref())?;
            check_open()?;
            if !reader {
                return Err(unsupported("File not open for reading"));
            }
            Ok(Value::bytes(read_line(size)?))
        }
        "__next__" => {
            no_args("_IOBase", method, &args, kwargs)?;
            check_open()?;
            if !reader {
                return Err(unsupported("File not open for reading"));
            }
            let line = os_io::read_line()?;
            if line.is_empty() {
                return Err(stop_iteration());
            }
            Ok(Value::bytes(line))
        }
        "readlines" => {
            let hint = at_most_one("_IOBase", method, args, kwargs)?;
            let hint = optional_ssize(host, hint.as_ref())?;
            readlines(receiver, layer.closed, hint, host)
        }
        "writelines" => {
            let lines = one_arg("_IOBase", method, args, kwargs)?;
            writelines(receiver, layer.closed, &lines, host)
        }
        "flush" => {
            no_args("_IOBase", method, &args, kwargs)?;
            if layer.closed {
                return Err(iobase_closed());
            }
            os_io::flush(layer.kind);
            Ok(Value::none())
        }
        "fileno" | "isatty" | "readable" | "writable" | "seekable" => {
            no_args(OWNER, method, &args, kwargs)?;
            check_open()?;
            Ok(match method {
                "fileno" => Value::int(layer.kind.fd()),
                "isatty" => Value::bool_(os_io::is_terminal(layer.kind)),
                "readable" => Value::bool_(reader),
                "writable" => Value::bool_(!reader),
                _ => Value::bool_(false),
            })
        }
        "tell" => {
            raw_no_args(method, &args, kwargs)?;
            check_open()?;
            Err(seek_error())
        }
        "seek" => {
            seek_arity(kwargs, &args, OWNER)?;
            check_open()?;
            Err(seek_error())
        }
        "truncate" => {
            let pos = at_most_one(OWNER, method, args, kwargs)?;
            check_open()?;
            if reader {
                return Err(unsupported("File not open for writing"));
            }
            Err(truncate_error(pos.as_ref()))
        }
        "close" => {
            raw_no_args(method, &args, kwargs)?;
            close_layer(state);
            Ok(Value::none())
        }
        "__enter__" | "__iter__" => {
            no_args("_IOBase", method, &args, kwargs)?;
            if layer.closed {
                return Err(iobase_closed());
            }
            Ok(receiver.clone())
        }
        "__exit__" => {
            no_kwargs("_IOBase", method, kwargs)?;
            close_layer(state);
            Ok(Value::none())
        }
        _ => Err(PyError::attribute_error(
            format!("'_io.FileIO' object has no attribute '{method}'"),
            Some(method.to_string()),
            Some(receiver.clone()),
        )),
    }
}

pub(super) fn call_method(
    receiver: &Value,
    ops: &dyn BuiltinTypeOps,
    state: &BuiltinState,
    method: &str,
    args: Vec<Value>,
    kwargs: &IndexMap<String, Value>,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    if builtin_ops_is::<RawOps>(ops) {
        return raw_call(receiver, state, method, args, kwargs, host);
    }
    let ops = if ops.type_name() == READER_OPS.type_name {
        READER_OPS
    } else {
        WRITER_OPS
    };
    buffer_call(receiver, ops, state, method, args, kwargs, host)
}

// ── BuiltinTypeOps ───────────────────────────────────────────────────────────

impl BuiltinTypeOps for BufferOps {
    fn type_name(&self) -> &'static str {
        self.type_name
    }

    fn repr(&self, state: &BuiltinState) -> String {
        buffer_repr(self.type_name, state)
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn has_method(&self, name: &str) -> bool {
        buffer_has_method(self.type_name == READER_OPS.type_name, name)
    }

    fn call_method(
        &self,
        state: &BuiltinState,
        name: &str,
        args: Vec<Value>,
        kwargs: &IndexMap<String, Value>,
    ) -> Result<Value> {
        let ops = if self.type_name == READER_OPS.type_name {
            READER_OPS
        } else {
            WRITER_OPS
        };
        let receiver = Value::builtin_object_shared(ops, Rc::clone(state));
        buffer_call(&receiver, ops, state, name, args, kwargs, &mut NativeHost)
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        buffer_getattr(state, name)
    }

    fn setattr(&self, state: &BuiltinState, name: &str, value: Value) -> Result<()> {
        set_attr(self.type_name, false, state, name, value)
    }

    fn is_iterable(&self) -> bool {
        true
    }

    fn is_iterator(&self) -> bool {
        true
    }

    fn iter_next(&self, state: &BuiltinState) -> Result<Option<Value>> {
        match self.call_method(state, "__next__", Vec::new(), &IndexMap::new()) {
            Ok(line) => Ok(Some(line)),
            Err(error) if error.class_name_is("StopIteration") => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl BuiltinTypeOps for RawOps {
    fn type_name(&self) -> &'static str {
        "_io.FileIO"
    }

    fn repr(&self, state: &BuiltinState) -> String {
        raw_repr(state)
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn has_method(&self, name: &str) -> bool {
        raw_has_method(name)
    }

    fn call_method(
        &self,
        state: &BuiltinState,
        name: &str,
        args: Vec<Value>,
        kwargs: &IndexMap<String, Value>,
    ) -> Result<Value> {
        let receiver = Value::builtin_object_shared(RAW_OPS, Rc::clone(state));
        raw_call(&receiver, state, name, args, kwargs, &mut NativeHost)
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        raw_getattr(state, name)
    }

    fn setattr(&self, state: &BuiltinState, name: &str, value: Value) -> Result<()> {
        set_attr("_io.FileIO", true, state, name, value)
    }

    fn is_iterable(&self) -> bool {
        true
    }

    fn is_iterator(&self) -> bool {
        true
    }

    fn iter_next(&self, state: &BuiltinState) -> Result<Option<Value>> {
        match self.call_method(state, "__next__", Vec::new(), &IndexMap::new()) {
            Ok(line) => Ok(Some(line)),
            Err(error) if error.class_name_is("StopIteration") => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn shared(kind: StdioKind) -> Rc<StdioShared> {
        Rc::new(StdioShared {
            kind,
            buffered: true,
            closed: Cell::new(false),
        })
    }

    fn call(value: &Value, method: &str, args: Vec<Value>) -> Result<Value> {
        super::super::call_stdio_method(value, method, args, &IndexMap::new(), &mut NativeHost)
    }

    fn repr_of(value: &Value) -> String {
        let pyrust_core::ValueKind::BuiltinObject { ops, state } = value.kind() else {
            panic!("not a builtin object");
        };
        ops.repr(state)
    }

    #[test]
    fn layers_report_cpython_reprs_and_modes() {
        let writer = make_layer(shared(StdioKind::Stdout), true);
        assert_eq!(repr_of(&writer), "<_io.BufferedWriter name='<stdout>'>");
        let raw = buffer_getattr(
            match writer.kind() {
                pyrust_core::ValueKind::BuiltinObject { state, .. } => state,
                _ => unreachable!(),
            },
            "raw",
        )
        .expect("raw");
        assert_eq!(
            repr_of(&raw),
            "<_io.FileIO name='<stdout>' mode='wb' closefd=False>"
        );
        let reader = make_layer(shared(StdioKind::Stdin), true);
        assert_eq!(repr_of(&reader), "<_io.BufferedReader name='<stdin>'>");
        call(&raw, "close", Vec::new()).expect("close");
        assert_eq!(repr_of(&raw), "<_io.FileIO [closed]>");
    }

    #[test]
    fn closed_layers_use_the_per_method_messages() {
        let writer = make_layer(shared(StdioKind::Stdout), true);
        call(&writer, "close", Vec::new()).expect("close");
        let message =
            |method: &str, args: Vec<Value>| call(&writer, method, args).unwrap_err().to_string();
        assert!(
            message("write", vec![Value::bytes(b"x".to_vec())]).contains("write to closed file")
        );
        assert!(message("flush", Vec::new()).contains("flush of closed file"));
        assert!(message("seek", vec![Value::int(0)]).contains("seek of closed file"));
        assert!(message("truncate", Vec::new()).contains("truncate of closed file"));
        assert!(message("fileno", Vec::new()).contains("I/O operation on closed file"));
        assert!(
            call(&writer, "readable", Vec::new())
                .map(|v| matches!(v.kind(), pyrust_core::ValueKind::Bool(false)))
                .unwrap_or(false)
        );
        assert!(message("read", Vec::new()).contains("read"));
    }

    #[test]
    fn argument_errors_match_cpython() {
        let writer = make_layer(shared(StdioKind::Stdout), true);
        let err = call(&writer, "write", vec![Value::int(1)]).unwrap_err();
        assert!(
            err.to_string()
                .contains("a bytes-like object is required, not 'int'")
        );
        let err = call(&writer, "write", Vec::new()).unwrap_err();
        assert!(
            err.to_string()
                .contains("BufferedWriter.write() takes exactly one argument (0 given)")
        );
        let err = call(&writer, "seek", Vec::new()).unwrap_err();
        assert!(
            err.to_string()
                .contains("seek expected at least 1 argument, got 0")
        );
        let err = call(&writer, "seek", vec![Value::int(0)]).unwrap_err();
        assert!(err.to_string().contains("File or stream is not seekable."));
        let raw = make_layer(shared(StdioKind::Stdout), false);
        let err = call(&raw, "read", Vec::new()).unwrap_err();
        assert!(err.to_string().contains("File not open for reading"));
        let err = call(&raw, "close", vec![Value::int(1)]).unwrap_err();
        assert!(err.to_string().contains("close() takes no arguments"));
    }

    #[test]
    fn readonly_attributes_follow_the_layer() {
        let writer = make_layer(shared(StdioKind::Stdout), true);
        let pyrust_core::ValueKind::BuiltinObject { ops, state } = writer.kind() else {
            unreachable!();
        };
        let err = ops.setattr(state, "name", Value::string("x")).unwrap_err();
        assert!(
            err.to_string()
                .contains("attribute 'name' of '_io.BufferedWriter' objects is not writable")
        );
        let err = ops.setattr(state, "raw", Value::none()).unwrap_err();
        assert!(err.to_string().contains("readonly attribute"));
        ops.setattr(state, "custom", Value::int(1)).expect("custom");
        delete_attr(ops, state, "custom").expect("delete custom");
        let err = delete_attr(ops, state, "custom").unwrap_err();
        assert!(
            err.to_string()
                .contains("'_io.BufferedWriter' object has no attribute 'custom'")
        );
        let raw = make_layer(shared(StdioKind::Stdout), false);
        let pyrust_core::ValueKind::BuiltinObject { ops, state } = raw.kind() else {
            unreachable!();
        };
        ops.setattr(state, "name", Value::string("renamed"))
            .expect("FileIO.name is an instance attribute");
        delete_attr(ops, state, "name").expect("delete name");
        assert_eq!(ops.repr(state), "<_io.FileIO fd=1 mode='wb' closefd=False>");
    }
}
