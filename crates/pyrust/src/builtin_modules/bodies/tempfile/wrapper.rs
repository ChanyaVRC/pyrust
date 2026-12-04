//! `_TemporaryFileCloser`, `_TemporaryFileWrapper`, `NamedTemporaryFile` and
//! `TemporaryFile`.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use pyrust_builtins::file::FileOpenOptions;

use crate::builtin_modules::json::args::{self, Sig};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ConsumerIterator, ExpandedCallArg, Interpreter, ProviderIterator, value_type_name_str,
};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

use super::create::{global_flags, mkstemp_inner};
use super::names::sanitize_params;
use super::support::{
    attr_is_true, call, contains, function_class, global, method, os_call, receiver, saved_unlink,
    set_attr, sig, truthy, try_except, type_error, windows,
};

const SIG_CLOSER_INIT: Sig = sig(
    "_TemporaryFileCloser.__init__",
    &["self", "file", "name", "delete", "delete_on_close"],
    2,
    &[],
);
const SIG_CLOSER_CLEANUP: Sig = sig(
    "_TemporaryFileCloser.cleanup",
    &["self", "windows", "unlink"],
    2,
    &[],
);
const SIG_CLOSER_CLOSE: Sig = sig("_TemporaryFileCloser.close", &["self"], 0, &[]);
const SIG_CLOSER_DEL: Sig = sig("_TemporaryFileCloser.__del__", &["self"], 0, &[]);
const SIG_WRAPPER_INIT: Sig = sig(
    "_TemporaryFileWrapper.__init__",
    &["self", "file", "name", "delete", "delete_on_close"],
    2,
    &[],
);
const SIG_WRAPPER_GETATTR: Sig = sig(
    "_TemporaryFileWrapper.__getattr__",
    &["self", "name"],
    0,
    &[],
);
const SIG_WRAPPER_ENTER: Sig = sig("_TemporaryFileWrapper.__enter__", &["self"], 0, &[]);
const SIG_WRAPPER_EXIT: Sig = sig(
    "_TemporaryFileWrapper.__exit__",
    &["self", "exc", "value", "tb"],
    0,
    &[],
);
const SIG_WRAPPER_CLOSE: Sig = sig("_TemporaryFileWrapper.close", &["self"], 0, &[]);
const SIG_WRAPPER_ITER: Sig = sig("_TemporaryFileWrapper.__iter__", &["self"], 0, &[]);
const SIG_NAMED: Sig = sig(
    "NamedTemporaryFile",
    &[
        "mode",
        "buffering",
        "encoding",
        "newline",
        "suffix",
        "prefix",
        "dir",
        "delete",
    ],
    8,
    &["errors", "delete_on_close"],
);
#[cfg(unix)]
const SIG_TEMPORARY: Sig = sig(
    "TemporaryFile",
    &[
        "mode",
        "buffering",
        "encoding",
        "newline",
        "suffix",
        "prefix",
        "dir",
    ],
    7,
    &["errors"],
);

// ---------------------------------------------------------------------------
// _TemporaryFileCloser
// ---------------------------------------------------------------------------

/// `_TemporaryFileCloser.__init__(self, file, name, delete=True,
/// delete_on_close=True)`.
pub(super) fn closer_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CLOSER_INIT, args)?;
    let this = b.take_or_none(0);
    let file = b.take_or_none(1);
    let name = b.take_or_none(2);
    let delete = b.take_or(3, || Value::bool_(true));
    let delete_on_close = b.take_or(4, || Value::bool_(true));
    // `__del__` runs the cleanup; make sure the finalizer queue is running.
    interp.arm_finalizers();
    set_attr(interp, &this, "file", file)?;
    set_attr(interp, &this, "name", name)?;
    set_attr(interp, &this, "delete", delete)?;
    set_attr(interp, &this, "delete_on_close", delete_on_close)?;
    Ok(Value::none())
}

/// `try: body() finally: finally_()`: the `finally` error replaces the body's.
fn try_finally(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<()>,
    finally_: impl FnOnce(&mut Interpreter) -> Result<()>,
) -> Result<()> {
    let outcome = body(interp);
    finally_(interp)?;
    outcome
}

/// `_TemporaryFileCloser.cleanup(self, windows=(_os.name == 'nt'),
/// unlink=_os.unlink)`.
fn closer_cleanup_impl(
    interp: &mut Interpreter,
    this: &Value,
    on_windows: bool,
    unlink: Value,
) -> Result<()> {
    if attr_is_true(interp, this, "cleanup_called")? {
        return Ok(());
    }
    set_attr(interp, this, "cleanup_called", Value::bool_(true))?;
    try_finally(
        interp,
        |interp| {
            if !attr_is_true(interp, this, "close_called")? {
                set_attr(interp, this, "close_called", Value::bool_(true))?;
                let file = interp.get_attr(this, "file")?;
                method(interp, &file, "close", &[])?;
            }
            Ok(())
        },
        |interp| {
            // Windows provides delete-on-close as a primitive, in which
            // case the file was deleted by self.file.close().
            let delete = attr_is_true(interp, this, "delete")?;
            if delete && !(on_windows && attr_is_true(interp, this, "delete_on_close")?) {
                let name = interp.get_attr(this, "name")?;
                try_except(interp, &["FileNotFoundError"], |interp| {
                    call(interp, unlink, &[name])
                })?
                .ok();
            }
            Ok(())
        },
    )
}

pub(super) fn closer_cleanup(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CLOSER_CLEANUP, args)?;
    let this = b.take_or_none(0);
    let on_windows = match b.take(1) {
        Some(value) => truthy(interp, &value)?,
        None => windows(),
    };
    let unlink = match b.take(2) {
        Some(value) => value,
        None => saved_unlink()?,
    };
    closer_cleanup_impl(interp, &this, on_windows, unlink)?;
    Ok(Value::none())
}

/// `self.cleanup()` through the instance, so an override is honoured.
fn call_cleanup(interp: &mut Interpreter, this: &Value) -> Result<()> {
    method(interp, this, "cleanup", &[]).map(|_| ())
}

/// `_TemporaryFileCloser.close(self)`.
pub(super) fn closer_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CLOSER_CLOSE, args)?;
    let this = b.take_or_none(0);
    if !attr_is_true(interp, &this, "close_called")? {
        set_attr(interp, &this, "close_called", Value::bool_(true))?;
        try_finally(
            interp,
            |interp| {
                let file = interp.get_attr(&this, "file")?;
                method(interp, &file, "close", &[]).map(|_| ())
            },
            |interp| {
                if attr_is_true(interp, &this, "delete")?
                    && attr_is_true(interp, &this, "delete_on_close")?
                {
                    call_cleanup(interp, &this)?;
                }
                Ok(())
            },
        )?;
    }
    Ok(Value::none())
}

/// `_TemporaryFileCloser.__del__(self)`.
pub(super) fn closer_del(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_CLOSER_DEL, args)?;
    let this = b.take_or_none(0);
    call_cleanup(interp, &this)?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _TemporaryFileWrapper
// ---------------------------------------------------------------------------

/// `_TemporaryFileWrapper.__init__(self, file, name, delete=True,
/// delete_on_close=True)`.
pub(super) fn wrapper_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_WRAPPER_INIT, args)?;
    let this = b.take_or_none(0);
    let file = b.take_or_none(1);
    let name = b.take_or_none(2);
    let delete = b.take_or(3, || Value::bool_(true));
    let delete_on_close = b.take_or(4, || Value::bool_(true));
    set_attr(interp, &this, "file", file.clone())?;
    set_attr(interp, &this, "name", name.clone())?;
    let closer_class = global("_TemporaryFileCloser")?;
    let closer = call(interp, closer_class, &[file, name, delete, delete_on_close])?;
    set_attr(interp, &this, "_closer", closer)?;
    Ok(Value::none())
}

/// `self.__dict__['file']`.
fn dict_file(this: &Value) -> Result<Value> {
    let ValueKind::PyInstance(instance) = this.kind() else {
        return Err(type_error(format!(
            "descriptor '__getattr__' requires a '_TemporaryFileWrapper' object but received a '{}'",
            value_type_name_str(this)
        )));
    };
    let file = instance.borrow().attrs.get_cloned("file");
    file.ok_or_else(|| PyError::key_error(Value::string("file")))
}

/// `_TemporaryFileWrapper.__getattr__(self, name)`: attribute lookups are
/// delegated to the underlying file and cached for non-numeric results
/// (i.e. methods are cached, closed and friends are not).
pub(super) fn wrapper_getattr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_WRAPPER_GETATTR, args)?;
    let this = b.take_or_none(0);
    let name = b.take_or_none(1);
    let file = dict_file(&this)?;
    let name_text = name
        .as_str()
        .ok_or_else(|| {
            type_error(format!(
                "attribute name must be string, not '{}'",
                value_type_name_str(&name)
            ))
        })?
        .to_string();
    let mut a = interp.get_attr(&file, &name_text)?;
    if super::support::hasattr(interp, &a, "__call__")? {
        let closer = interp.get_attr(&this, "_closer")?;
        a = make_func_wrapper(interp, a, closer)?;
    }
    let is_int = match a.kind() {
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => true,
        _ => {
            let int_class = super::support::primitive_class("int")?;
            super::support::isinstance(interp, &a, &int_class)?
        }
    };
    if !is_int {
        set_attr(interp, &this, &name_text, a.clone())?;
    }
    Ok(a)
}

/// The state of a `func_wrapper` closure: the wrapped callable.
pub(super) struct FuncWrapper {
    func: Value,
}

/// `@_functools.wraps(func) def func_wrapper(*args, **kwargs): return
/// func(*args, **kwargs)`, with `func_wrapper._closer = self._closer` so the
/// file is not closed while the wrapper is alive (issue #18879).
fn make_func_wrapper(interp: &mut Interpreter, func: Value, closer: Value) -> Result<Value> {
    let class = function_class()?;
    let wrapper = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class,
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&wrapper, FuncWrapper { func: func.clone() })?;
    let functools = global("_functools")?;
    let wraps = interp.get_attr(&functools, "wraps")?;
    let decorator = call(interp, wraps, &[func])?;
    let wrapper = call(interp, decorator, &[wrapper])?;
    set_attr(interp, &wrapper, "_closer", closer)?;
    Ok(wrapper)
}

/// `func_wrapper(*args, **kwargs)`.
pub(super) fn func_wrapper_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, rest) = receiver(args, "func_wrapper")?;
    let func = with_native_state(this, "function", |state: &FuncWrapper| {
        Ok(state.func.clone())
    })?;
    interp.call_function_expanded(func, rest)
}

/// `repr(func_wrapper)`: `<function <qualname> at 0x...>`.
pub(super) fn func_wrapper_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, _) = receiver(args, "__repr__")?;
    let qualname = interp.get_attr(this, "__qualname__")?;
    let qualname = super::support::path_display(&qualname);
    let id = this.object_id().as_int().unwrap_or(0);
    Ok(Value::string(format!("<function {qualname} at {id:#x}>")))
}

/// `_TemporaryFileWrapper.__enter__(self)`: the underlying `__enter__`
/// returns the wrong object (`self.file`), so return the wrapper.
pub(super) fn wrapper_enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_WRAPPER_ENTER, args)?;
    let this = b.take_or_none(0);
    let file = interp.get_attr(&this, "file")?;
    method(interp, &file, "__enter__", &[])?;
    Ok(this)
}

/// `_TemporaryFileWrapper.__exit__(self, exc, value, tb)`: trapped so the
/// file gets deleted when used in a `with` statement.
pub(super) fn wrapper_exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_WRAPPER_EXIT, args)?;
    let this = b.take_or_none(0);
    let exc = b.take_or_none(1);
    let value = b.take_or_none(2);
    let tb = b.take_or_none(3);
    let file = interp.get_attr(&this, "file")?;
    let result = method(interp, &file, "__exit__", &[exc, value, tb])?;
    let closer = interp.get_attr(&this, "_closer")?;
    method(interp, &closer, "cleanup", &[])?;
    Ok(result)
}

/// `_TemporaryFileWrapper.close(self)`.
pub(super) fn wrapper_close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_WRAPPER_CLOSE, args)?;
    let this = b.take_or_none(0);
    let closer = interp.get_attr(&this, "_closer")?;
    method(interp, &closer, "close", &[])?;
    Ok(Value::none())
}

/// The generator `_TemporaryFileWrapper.__iter__` returns: `for line in
/// self.file: yield line`, so the file stays open while it is iterated
/// (issue #23700).
struct LineGenerator {
    this: Value,
    /// `iter(self.file)` once the generator has started; `None` again once
    /// it is exhausted or raised.
    lines: Option<ConsumerIterator>,
    finished: bool,
}

fn advance_lines(
    interp: &mut Interpreter,
    state: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let (this, lines) = {
        let mut borrow = state.borrow_mut();
        let generator = borrow
            .downcast_mut::<LineGenerator>()
            .ok_or_else(|| PyError::runtime("tempfile: bad generator state".into()))?;
        if generator.finished {
            return Ok(None);
        }
        // A generator that raised or returned is finished.
        generator.finished = true;
        (generator.this.clone(), generator.lines.take())
    };
    let mut lines = match lines {
        Some(lines) => lines,
        None => {
            let file = interp.get_attr(&this, "file")?;
            ConsumerIterator::new(interp, &file)?
        }
    };
    let next = lines.next(interp)?;
    if next.is_some() {
        let mut borrow = state.borrow_mut();
        if let Some(generator) = borrow.downcast_mut::<LineGenerator>() {
            generator.lines = Some(lines);
            generator.finished = false;
        }
    }
    Ok(next)
}

pub(super) fn wrapper_iter(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_WRAPPER_ITER, args)?;
    let this = b.take_or_none(0);
    Ok(Value::generator(Box::new(ProviderIterator::new(
        Box::new(LineGenerator {
            this,
            lines: None,
            finished: false,
        }),
        advance_lines,
        "generator",
        "generator",
        None,
    ))))
}

// ---------------------------------------------------------------------------
// io.open over an already-open descriptor
// ---------------------------------------------------------------------------

/// `_io.text_encoding(encoding)`: `"locale"` (or `"utf-8"` in UTF-8 mode)
/// for `None`.
pub(super) fn text_encoding(interp: &mut Interpreter, encoding: Value) -> Result<Value> {
    if !encoding.is_none() {
        return Ok(encoding);
    }
    let sys = global("_sys")?;
    let flags = interp.get_attr(&sys, "flags")?;
    let utf8_mode = super::support::getattr_opt(interp, &flags, "utf8_mode")?;
    if let Some(utf8_mode) = utf8_mode
        && truthy(interp, &utf8_mode)?
    {
        return Ok(Value::string("utf-8"));
    }
    Ok(Value::string("locale"))
}

/// The arguments `_io.open(..., mode, buffering=..., newline=...,
/// encoding=..., errors=...)` receives, converted the way `open()` parses
/// them.
pub(super) struct OpenArgs {
    mode: String,
    buffering: i64,
    encoding: Option<String>,
    errors: Option<String>,
    newline: Option<String>,
}

fn optional_str(value: &Value, what: &str) -> Result<Option<String>> {
    match value.kind() {
        ValueKind::None => Ok(None),
        ValueKind::Str(text) => Ok(Some(text.to_string())),
        _ => Err(type_error(format!(
            "open() argument '{what}' must be str or None, not {}",
            value_type_name_str(value)
        ))),
    }
}

impl OpenArgs {
    pub(super) fn parse(
        mode: &Value,
        buffering: &Value,
        encoding: &Value,
        errors: &Value,
        newline: &Value,
    ) -> Result<OpenArgs> {
        let mode = mode.as_str().map(str::to_string).ok_or_else(|| {
            type_error(format!(
                "open() argument 'mode' must be str, not {}",
                value_type_name_str(mode)
            ))
        })?;
        let buffering = match buffering.kind() {
            ValueKind::Int(n) => n,
            ValueKind::Bool(b) => i64::from(b),
            _ => {
                return Err(type_error(format!(
                    "'{}' object cannot be interpreted as an integer",
                    value_type_name_str(buffering)
                )));
            }
        };
        let open = OpenArgs {
            mode,
            buffering,
            encoding: optional_str(encoding, "encoding")?,
            errors: optional_str(errors, "errors")?,
            newline: optional_str(newline, "newline")?,
        };
        // `open()` rejects bad modes and argument combinations before it
        // calls the opener, so no file is created for them.
        pyrust_builtins::file::validate_open(&open.options())?;
        Ok(open)
    }

    fn options(&self) -> FileOpenOptions<'_> {
        FileOpenOptions {
            mode: &self.mode,
            buffering: self.buffering,
            encoding: self.encoding.as_deref(),
            errors: self.errors.as_deref(),
            newline: self.newline.as_deref(),
            closefd: true,
        }
    }
}

/// `_io.open(fd, mode, ...)` followed by `raw.name = name` (the source opens
/// through an `opener` returning `fd`).  The descriptor is closed when the
/// file object cannot be built.
fn open_descriptor(
    interp: &mut Interpreter,
    fd: i64,
    open: &OpenArgs,
    name: &Value,
) -> Result<Value> {
    let file = crate::builtin_modules::io::open::open_owned_fd(
        interp,
        fd,
        crate::builtin_modules::io::open::OpenArgs {
            file: Value::int(fd),
            mode: &open.mode,
            buffering: open.buffering,
            encoding: open.encoding.as_deref(),
            errors: open.errors.as_deref(),
            newline: open.newline.as_deref(),
            closefd: true,
            opener: Value::none(),
        },
    )?;
    // raw = getattr(file, 'buffer', file); raw = getattr(raw, 'raw', raw)
    let named = (|| -> Result<()> {
        let mut raw = file.clone();
        for attr in ["buffer", "raw"] {
            if let Some(inner) =
                crate::builtin_modules::_pickle::support::lookup_attr(interp, &raw, attr)?
            {
                raw = inner;
            }
        }
        interp.assign_attr(raw, "name", name.clone())
    })();
    if let Err(err) = named {
        let _ = method(interp, &file, "close", &[]);
        return Err(err);
    }
    Ok(file)
}

// ---------------------------------------------------------------------------
// NamedTemporaryFile / TemporaryFile
// ---------------------------------------------------------------------------

/// `NamedTemporaryFile(mode='w+b', buffering=-1, encoding=None,
/// newline=None, suffix=None, prefix=None, dir=None, delete=True, *,
/// errors=None, delete_on_close=True)`.
pub(super) fn named_temporary_file(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_NAMED, args)?;
    let mode = b.take_or(0, || Value::string("w+b"));
    let buffering = b.take_or(1, || Value::int(-1));
    let mut encoding = b.take_or_none(2);
    let newline = b.take_or_none(3);
    let suffix = b.take_or_none(4);
    let prefix = b.take_or_none(5);
    let dir = b.take_or_none(6);
    let delete = b.take_or(7, || Value::bool_(true));
    let errors = b.take_or_none(8);
    let delete_on_close = b.take_or(9, || Value::bool_(true));

    let s = sanitize_params(interp, prefix, suffix, dir)?;

    #[allow(unused_mut)]
    let mut flags = global_flags("_bin_openflags")?;

    // Setting O_TEMPORARY in the flags causes the OS to delete
    // the file when it is closed.  This is only supported by Windows.
    let delete_flag = truthy(interp, &delete)?;
    let os_deletes = windows() && delete_flag && truthy(interp, &delete_on_close)?;
    #[cfg(windows)]
    if os_deletes {
        flags |= super::create::O_TEMPORARY;
    }

    if !contains(interp, &mode, &Value::string("b"))? {
        encoding = text_encoding(interp, encoding)?;
    }

    let open = OpenArgs::parse(&mode, &buffering, &encoding, &errors, &newline)?;
    let (fd, name) = mkstemp_inner(interp, &s.dir, &s.prefix, &s.suffix, flags, s.output)?;
    let file = match open_descriptor(interp, fd, &open, &name) {
        Ok(file) => file,
        Err(err) => {
            if !os_deletes {
                let _ = os_call(interp, "unlink", &[name]);
            }
            return Err(err);
        }
    };
    let wrapper_class = global("_TemporaryFileWrapper")?;
    match call(
        interp,
        wrapper_class,
        &[file.clone(), name.clone(), delete, delete_on_close],
    ) {
        Ok(wrapper) => Ok(wrapper),
        Err(err) => {
            let _ = method(interp, &file, "close", &[]);
            if !os_deletes {
                let _ = os_call(interp, "unlink", &[name]);
            }
            Err(err)
        }
    }
}

/// `TemporaryFile(mode='w+b', buffering=-1, encoding=None, newline=None,
/// suffix=None, prefix=None, dir=None, *, errors=None)` on POSIX: a file
/// unlinked as soon as it is created, named by its descriptor.  The
/// runtime's `os` has no `O_TMPFILE`, so this is the source's
/// `_mkstemp_inner()` fallback.
#[cfg(unix)]
pub(super) fn temporary_file(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_TEMPORARY, args)?;
    let mode = b.take_or(0, || Value::string("w+b"));
    let buffering = b.take_or(1, || Value::int(-1));
    let mut encoding = b.take_or_none(2);
    let newline = b.take_or_none(3);
    let suffix = b.take_or_none(4);
    let prefix = b.take_or_none(5);
    let dir = b.take_or_none(6);
    let errors = b.take_or_none(7);

    if !contains(interp, &mode, &Value::string("b"))? {
        encoding = text_encoding(interp, encoding)?;
    }

    let s = sanitize_params(interp, prefix, suffix, dir)?;
    let flags = global_flags("_bin_openflags")?;

    let open = OpenArgs::parse(&mode, &buffering, &encoding, &errors, &newline)?;
    let (fd, name) = mkstemp_inner(interp, &s.dir, &s.prefix, &s.suffix, flags, s.output)?;
    if let Err(err) = os_call(interp, "unlink", &[name]) {
        let _ = crate::builtin_modules::os::close_fd_raw(fd);
        return Err(err);
    }
    open_descriptor(interp, fd, &open, &Value::int(fd))
}
