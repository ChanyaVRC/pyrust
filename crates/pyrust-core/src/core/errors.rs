use std::borrow::Cow;
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use crate::object_model::{
    PyClass, Value, ValueKind, class_chain_contains_builtin_exception, format_unicode_decode_str,
    format_unicode_encode_str,
};

// ─────────────────────────────────────────────────────────────────────────────
// Error types
// ─────────────────────────────────────────────────────────────────────────────

/// Heap-allocated payload of [`PyError`].
///
/// Kept behind `Box<PyErrorKind>` inside [`PyError`] so `PyError` is a single
/// pointer (`8 B`) and `Result<Value, PyError>` stays `16 B` across all
/// fallible VM and runtime call boundaries.
#[derive(Debug, Clone)]
pub enum PyErrorKind {
    Lex(String),
    Parse(String),
    Runtime(String),
    /// A named Python exception identified by **class name string**.
    ///
    /// Used by builtin code in `pyrust-core` and `pyrust-builtins` that
    /// cannot hold a `Rc<RefCell<PyClass>>` because the class objects live
    /// in the interpreter crate.  The VM materialises this into a
    /// `PyInstance` via an env-hierarchy name lookup before propagating.
    ///
    /// `class_name` is a `Cow<'static, str>` so the overwhelmingly common
    /// case (a string literal like `"TypeError"`) is zero-allocation; rare
    /// dynamic class names can still be carried via `Cow::Owned`.
    Named(Cow<'static, str>, String), // (class_name, message)
    /// A named Python exception identified by **class identity** (`Rc`).
    ///
    /// Used by interpreter-internal raise sites that already hold the class
    /// object (e.g. the VM dispatch loop).  The VM can materialise this into
    /// a `PyInstance` directly, with no env-hierarchy name lookup — making
    /// the hot path (typed exception from a built-in opcode) zero-lookup.
    ///
    /// Construct via [`PyError::class`].  Call sites in `pyrust-core` and
    /// `pyrust-builtins` that cannot reference a `PyClass` Rc should
    /// continue to use [`PyError::named`] / `PyErrorKind::Named`.
    Class(Rc<RefCell<PyClass>>, String), // (class, message)
    /// A `KeyError` that carries the **raw key `Value`** as `args[0]`.
    ///
    /// CPython stores the key object itself in `args[0]`, not a stringified
    /// repr.  This variant lets all raise sites (builtin and VM) pass the key
    /// through without pre-rendering it as a string.  The VM materialises it
    /// as `instantiate_exception(KeyError_class, vec![key])`.
    KeyError(Value),
    /// An `ImportError` (or `ModuleNotFoundError`) that carries the module
    /// name so the VM can set `.name` and `.path` on the resulting instance.
    ///
    /// CPython 3.12: `ImportError.__init__` accepts `*args, name=None,
    /// path=None` keyword arguments and stores them as instance attributes.
    /// Raise sites that know the module name should use this variant instead
    /// of `PyErrorKind::Named("ImportError", …)` so that `e.name` works in
    /// `except ImportError as e:` blocks.
    ///
    /// `class_name` is `"ImportError"` or `"ModuleNotFoundError"`.
    /// `module_name` is `None` when the module name is not available.
    ImportError {
        class_name: &'static str,
        message: String,
        module_name: Option<String>,
        path: Option<String>,
        name_from: Option<String>,
    },
    /// An `OSError` (or one of its subclasses) raised from an OS-level
    /// operation.  Carries the structured fields that CPython 3.12 sets on
    /// every OS-sourced exception: `errno`, `strerror`, and optionally
    /// `filename` and `filename2`.
    ///
    /// The VM materialises this into a `PyInstance` via
    /// `instantiate_os_error`, which populates `errno`, `strerror`,
    /// `filename`, and `filename2` as instance attributes — matching
    /// CPython's `OSError.__init__(errno, strerror[, filename])` behaviour.
    /// Two-path operations (e.g. `os.rename`) set both `filename` (src) and
    /// `filename2` (dst).
    OsError {
        class_name: &'static str,
        errno: i64,
        strerror: String,
        filename: Option<String>,
        filename2: Option<String>,
        winerror: Option<i64>,
    },
    /// A `UnicodeDecodeError` raised from an internal decoding operation (e.g.
    /// `bytes.decode()`).  Carries the five structured fields that CPython 3.12
    /// sets on every `UnicodeDecodeError` instance: `encoding`, `object`,
    /// `start`, `end`, and `reason`.
    ///
    /// The VM materialises this into a `PyInstance` via
    /// `instantiate_unicode_decode_error`, populating all five attributes.
    UnicodeDecodeError {
        encoding: String,
        object: Vec<u8>,
        start: usize,
        end: usize,
        reason: String,
    },
    /// A `UnicodeEncodeError` raised from an internal encoding operation (e.g.
    /// `str.encode()`).  Carries the five structured fields that CPython 3.12
    /// sets on every `UnicodeEncodeError` instance.
    UnicodeEncodeError {
        encoding: String,
        object: String,
        start: usize,
        end: usize,
        reason: String,
    },
    /// A `NameError` (or `UnboundLocalError`) raised by the VM when a name
    /// lookup fails.  Carries the identifier string so the VM can set `.name`
    /// on the resulting instance, matching CPython 3.12 parity.
    ///
    /// CPython 3.12: `NameError.__init__` stores the identifier that was not
    /// found as `self.name`.  The attribute is `None` for user-constructed
    /// instances (`NameError('msg')`) and the identifier string for
    /// interpreter-raised instances.
    ///
    /// `class_name` is `"NameError"` or `"UnboundLocalError"`.
    /// `name` is the identifier that was not found (set as the `.name`
    /// attribute); `None` for `UnboundLocalError` (CPython 3.12 parity).
    NameError {
        class_name: &'static str,
        message: String,
        name: Option<String>,
    },
    /// An `AttributeError` raised by the VM when an attribute lookup fails.
    /// Carries the attribute name and the receiver object so the VM can set
    /// `.name` and `.obj` on the resulting instance, matching CPython 3.12
    /// parity.
    ///
    /// CPython 3.12: `AttributeError.__init__` stores the attribute name as
    /// `self.name` and the object on which the lookup was attempted as
    /// `self.obj`.  User-constructed instances (`AttributeError('msg')`) have
    /// both set to `None`.
    ///
    /// `name` is the attribute that was not found; `None` when not available.
    /// `obj` is the receiver on which the lookup was attempted; `None` when
    /// not available.
    AttributeError {
        message: String,
        name: Option<String>,
        obj: Option<Value>,
    },
    /// A compile-time `SyntaxError` (or its `IndentationError` / `TabError`
    /// subclasses) raised by the lexer or parser with the source location
    /// CPython 3.12 stores in `SyntaxError.args[1]` (issue #3402).  Boxed so
    /// the extra location fields do not grow every other variant.
    Syntax(Box<SyntaxErrorInfo>),
    Raised(Value),
}

/// How the `text` attribute of a lexer/parser syntax error is derived from the
/// source once it is known.  CPython 3.12 builds it differently for tokenizer
/// errors (`_syntaxerror_range`) and parser errors
/// (`_PyPegen_raise_error_known_location`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxTextRule {
    /// Tokenizer error: the error line without its trailing newline.
    TokenizerLine,
    /// Parser error: the error line, keeping its trailing newline only when the
    /// tokenizer had not read past it.  `tokenizer_lineno` is the line the
    /// tokenizer stood on when the error was raised; `0` means it had reached
    /// the end of the input (unclosed-bracket errors).
    ParserLine { tokenizer_lineno: u32 },
}

/// Location data a lexer/parser syntax error carries before it is resolved
/// against its source text and filename.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxErrorPending {
    /// Absolute char indices into the source being lexed, in CPython's
    /// `tok->cur` convention: `offset` is the 0-based column of `cur` within
    /// its line and `end_offset` the 0-based column of `end_cur`.  The lexer
    /// converts this to lines/offsets before the error leaves it.
    Chars {
        cur: usize,
        end_cur: usize,
        rule: SyntaxTextRule,
    },
    /// `lineno` / `offset` / `end_lineno` / `end_offset` are set; only `text`
    /// remains to be derived with `rule`.  `newline_token` marks an error
    /// anchored on a NEWLINE token: when that is the implicit newline at the
    /// end of `eval`/`single` input (no `'\n'` in the source), CPython reports
    /// `offset == end_offset == 0`.
    Text {
        rule: SyntaxTextRule,
        newline_token: bool,
    },
    /// `eval` / `single` input holding nothing but blank lines and comments.
    /// CPython reports its ENDMARKER: `lineno` is the number of source lines
    /// (`0` for empty input), both offsets are `0`, and `text` is the last
    /// line as written.
    EmptyInput,
    /// An error CPython raises from its compiler or symtable pass (#3434).
    /// The offsets are still 1-based *char* columns; CPython reports UTF-8
    /// byte columns there, and reads `text` back from the named file only
    /// (`None` for pseudo filenames such as `<string>`), whatever the mode.
    Compile,
}

/// Structured payload of [`PyErrorKind::Syntax`]: the exception class plus the
/// `(filename, lineno, offset, text, end_lineno, end_offset)` fields CPython
/// 3.12 stores on compile-time syntax errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxErrorInfo {
    /// `"SyntaxError"`, `"IndentationError"` or `"TabError"`.
    pub class_name: &'static str,
    pub msg: String,
    pub filename: Option<String>,
    pub lineno: Option<i64>,
    pub offset: Option<i64>,
    pub text: Option<String>,
    pub end_lineno: Option<i64>,
    pub end_offset: Option<i64>,
    /// `Some` while the error still needs its source text / filename.
    pub pending: Option<SyntaxErrorPending>,
    /// Raised by CPython's symtable or future pass (`nonlocal` at module
    /// level, duplicate arguments, unknown `__future__` features, ...), which
    /// set the location as attributes after building the exception, so
    /// `args == (msg,)` (#3434).
    pub symtable: bool,
}

impl SyntaxErrorInfo {
    /// A `SyntaxError` raised by CPython's compiler (`symtable == false`) or
    /// symtable pass (`symtable == true`) at a known 1-based line and 1-based
    /// *char* offsets (see [`SyntaxErrorPending::Compile`]).  `end` is `None`
    /// when the end of the node is not known.  `filename` is filled in
    /// on resolution when not given here.
    pub fn compile_stage(
        msg: impl Into<String>,
        filename: Option<String>,
        (lineno, offset): (u32, u32),
        end: Option<(u32, u32)>,
        symtable: bool,
    ) -> Self {
        Self {
            class_name: "SyntaxError",
            msg: msg.into(),
            filename,
            lineno: Some(i64::from(lineno)),
            offset: Some(i64::from(offset)),
            text: None,
            end_lineno: end.map(|(line, _)| i64::from(line)),
            end_offset: end.map(|(_, offset)| i64::from(offset)),
            pending: Some(SyntaxErrorPending::Compile),
            symtable,
        }
    }

    /// A `SyntaxError` positioned by absolute char indices into the source
    /// being lexed (see [`SyntaxErrorPending::Chars`]).
    pub fn at_chars(
        msg: impl Into<String>,
        cur: usize,
        end_cur: usize,
        rule: SyntaxTextRule,
    ) -> Self {
        Self {
            class_name: "SyntaxError",
            msg: msg.into(),
            filename: None,
            lineno: None,
            offset: None,
            text: None,
            end_lineno: None,
            end_offset: None,
            pending: Some(SyntaxErrorPending::Chars { cur, end_cur, rule }),
            symtable: false,
        }
    }

    /// A `SyntaxError` at a known 1-based line and CPython-style offsets whose
    /// `text` is still to be derived from the source with `rule`.
    pub fn at_lines(
        msg: impl Into<String>,
        (lineno, offset): (u32, i64),
        (end_lineno, end_offset): (u32, i64),
        rule: SyntaxTextRule,
        newline_token: bool,
    ) -> Self {
        Self {
            class_name: "SyntaxError",
            msg: msg.into(),
            filename: None,
            lineno: Some(i64::from(lineno)),
            offset: Some(offset),
            text: None,
            end_lineno: Some(i64::from(end_lineno)),
            end_offset: Some(end_offset),
            pending: Some(SyntaxErrorPending::Text {
                rule,
                newline_token,
            }),
            symtable: false,
        }
    }

    /// A `SyntaxError` for `eval` / `single` input without any statement,
    /// located once the source is known (see
    /// [`SyntaxErrorPending::EmptyInput`]).
    pub fn empty_input(msg: impl Into<String>) -> Self {
        Self {
            class_name: "SyntaxError",
            msg: msg.into(),
            filename: None,
            lineno: None,
            offset: None,
            text: None,
            end_lineno: None,
            end_offset: None,
            pending: Some(SyntaxErrorPending::EmptyInput),
            symtable: false,
        }
    }
}

/// Compact boxed error type (`8 B`) used across the workspace `Result<T>`.
///
/// The payload lives on the heap in [`PyErrorKind`] so the error branch stays
/// cold and `Result<Value, PyError>` fits in `16 B` (two machine registers).
/// Wrapped in [`std::mem::ManuallyDrop`] so [`Drop`] can recycle the emptied
/// allocation into `SPARE_ERROR_BOX` while preserving `Box`'s non-null niche
/// (`size_of::<Option<PyError>>() == 8`, `size_of::<Result<()>>() == 8`).
#[repr(transparent)]
pub struct PyError(std::mem::ManuallyDrop<Box<PyErrorKind>>);

impl fmt::Debug for PyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PyError").field(self.kind()).finish()
    }
}

impl Clone for PyError {
    fn clone(&self) -> Self {
        Self::new(self.kind().clone())
    }
}

impl Drop for PyError {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: `drop` runs at most once, and `into_kind` suppresses `Drop`
        // via `ManuallyDrop::new(self)` before taking `self.0`.
        let boxed = unsafe { std::mem::ManuallyDrop::take(&mut self.0) };
        recycle_error_box(boxed);
    }
}

/// Drop `boxed`'s payload and return the emptied allocation to
/// `SPARE_ERROR_BOX` (out-of-line so `Result<_, PyError>` drop glue does not
/// bloat hot callers like `run_bytecode_inner_impl`).
#[cold]
#[inline(never)]
fn recycle_error_box(mut boxed: Box<PyErrorKind>) {
    // Drop the inner `PyErrorKind` fields *before* touching `SPARE_ERROR_BOX`
    // so re-entrant drops (e.g. a `Value` inside `Raised`/`KeyError`) cannot
    // observe or clobber a half-emptied spare box.
    let payload = std::mem::replace(&mut *boxed, PyErrorKind::Runtime(String::new()));
    drop(payload);
    // Park the emptied box for reuse. `try_with` handles thread-local teardown
    // cleanly; any previously parked empty box is dropped after `replace`.
    let displaced = SPARE_ERROR_BOX
        .try_with(|spare| spare.replace(Some(boxed)))
        .ok()
        .flatten();
    drop(displaced);
}

impl From<PyErrorKind> for PyError {
    #[inline]
    fn from(kind: PyErrorKind) -> Self {
        Self::new(kind)
    }
}

// Thread-local justification:
// (a) Why `thread_local!`: the parked box is raw scratch memory on the cold
//     error path; it is recycled without threading an allocator handle
//     through every `Result` return path, and without atomics or locks.
// (b) Multi-interpreter / multi-threaded impact: interpreters on one thread
//     share the single parked box, which only ever holds the empty placeholder
//     payload and therefore carries no Python-observable state; each OS thread
//     owns its own box and frees it on exit.
thread_local! {
    /// One emptied [`PyError`] box per thread, handed back by
    /// [`PyError::into_kind`] and reused by the next [`PyError::new`].
    ///
    /// Raising an exception that a handler then catches boxes one payload
    /// and unboxes it again a few instructions later; keeping that single
    /// allocation alive turns the pair into two moves (issue #3426).  The
    /// parked box only ever holds the empty [`PyErrorKind::Runtime`]
    /// placeholder, never a live exception value.
    static SPARE_ERROR_BOX: std::cell::Cell<Option<Box<PyErrorKind>>> =
        const { std::cell::Cell::new(None) };
}

impl PyError {
    /// Box a [`PyErrorKind`] into a compact [`PyError`].
    #[cold]
    #[inline]
    pub fn new(kind: PyErrorKind) -> Self {
        match SPARE_ERROR_BOX.try_with(std::cell::Cell::take) {
            Ok(Some(mut spare)) => {
                *spare = kind;
                Self(std::mem::ManuallyDrop::new(spare))
            }
            _ => Self(std::mem::ManuallyDrop::new(Box::new(kind))),
        }
    }

    /// Borrow the underlying [`PyErrorKind`].
    #[inline]
    pub fn kind(&self) -> &PyErrorKind {
        &self.0
    }

    /// Mutably borrow the underlying [`PyErrorKind`].
    #[inline]
    pub fn kind_mut(&mut self) -> &mut PyErrorKind {
        &mut self.0
    }

    /// Unbox and return the underlying [`PyErrorKind`].
    #[inline]
    pub fn into_kind(self) -> PyErrorKind {
        let mut this = std::mem::ManuallyDrop::new(self);
        // SAFETY: `this` is wrapped in `ManuallyDrop`, so `PyError::drop` will
        // not run and we take unique ownership of the inner `Box<PyErrorKind>`.
        let mut boxed = unsafe { std::mem::ManuallyDrop::take(&mut this.0) };
        let kind = std::mem::replace(&mut *boxed, PyErrorKind::Runtime(String::new()));
        // Park the emptied box for the next error.  A thread that is tearing
        // down its thread-locals simply frees it.
        let displaced = SPARE_ERROR_BOX
            .try_with(|spare| spare.replace(Some(boxed)))
            .ok()
            .flatten();
        drop(displaced);
        kind
    }

    /// Constructor for a lexer error.
    #[cold]
    #[inline]
    pub fn lex(msg: String) -> Self {
        Self::new(PyErrorKind::Lex(msg))
    }

    /// Constructor for a parser error.
    #[cold]
    #[inline]
    pub fn parse(msg: String) -> Self {
        Self::new(PyErrorKind::Parse(msg))
    }

    /// Constructor for a generic runtime error.
    #[cold]
    #[inline]
    pub fn runtime(msg: String) -> Self {
        Self::new(PyErrorKind::Runtime(msg))
    }

    /// Convenience constructor for a named Python exception with a static
    /// class-name literal.  Avoids the per-call `"TypeError".to_string()`
    /// allocation that every error site would otherwise perform.
    ///
    /// Prefer [`PyError::class`] when the class `Rc` is already in scope
    /// (avoids an env-hierarchy name lookup in the VM handler).
    #[cold]
    #[inline]
    pub fn named(cls: &'static str, msg: impl Into<String>) -> Self {
        Self::new(PyErrorKind::Named(Cow::Borrowed(cls), msg.into()))
    }

    /// Constructor for a named Python exception with a **known class object**.
    ///
    /// The VM can materialise this directly (no env name lookup).  Use this
    /// from interpreter-internal raise sites that already hold the class `Rc`.
    #[cold]
    #[inline]
    pub fn class(cls: Rc<RefCell<PyClass>>, msg: impl Into<String>) -> Self {
        Self::new(PyErrorKind::Class(cls, msg.into()))
    }

    /// Constructor for a `KeyError` that stores the raw key `Value`.
    ///
    /// CPython keeps the original key object as `args[0]` of the `KeyError`
    /// instance, so `e.args[0]` returns the key itself (not a repr string).
    /// Use this at every dict/set key-not-found raise site instead of
    /// `PyError::named("KeyError", key.repr_raw())`.
    #[cold]
    #[inline]
    pub fn key_error(key: Value) -> Self {
        Self::new(PyErrorKind::KeyError(key))
    }

    /// Constructor for an `ImportError` or `ModuleNotFoundError` that carries
    /// the module name.
    ///
    /// `class_name` must be `"ImportError"` or `"ModuleNotFoundError"`.
    /// The VM materialises the exception and sets `.name` and `.path` on it.
    #[cold]
    #[inline]
    pub fn import_error(
        class_name: &'static str,
        message: impl Into<String>,
        module_name: Option<String>,
    ) -> Self {
        Self::new(PyErrorKind::ImportError {
            class_name,
            message: message.into(),
            module_name,
            path: None,
            name_from: None,
        })
    }

    /// Constructor for a `from <module> import <name>` `ImportError` that
    /// carries `name`, `path`, and `name_from` (matching CPython 3.12
    /// `PyErr_SetImportErrorSubclass` + `name_from`).
    #[cold]
    #[inline]
    pub fn import_from_error(
        message: impl Into<String>,
        module_name: Option<String>,
        path: Option<String>,
        name_from: Option<String>,
    ) -> Self {
        Self::new(PyErrorKind::ImportError {
            class_name: "ImportError",
            message: message.into(),
            module_name,
            path,
            name_from,
        })
    }

    /// Constructor for a `NameError` or `UnboundLocalError` that carries the
    /// identifier name so the VM can set `.name` on the resulting instance.
    ///
    /// `class_name` must be `"NameError"` or `"UnboundLocalError"`.
    /// `name` is the identifier that was not found; pass `None` for
    /// `UnboundLocalError` (CPython 3.12: `UnboundLocalError.name` is `None`).
    #[cold]
    #[inline]
    pub fn name_error(
        class_name: &'static str,
        message: impl Into<String>,
        name: Option<String>,
    ) -> Self {
        Self::new(PyErrorKind::NameError {
            class_name,
            message: message.into(),
            name,
        })
    }

    /// Constructor for an `AttributeError` that carries the attribute name and
    /// the receiver object so the VM can set `.name` and `.obj` on the
    /// resulting instance, matching CPython 3.12 parity.
    ///
    /// `name` is the attribute that was not found; pass `None` when not
    /// available.  `obj` is the receiver; pass `None` when not available.
    #[cold]
    #[inline]
    pub fn attribute_error(
        message: impl Into<String>,
        name: Option<String>,
        obj: Option<Value>,
    ) -> Self {
        Self::new(PyErrorKind::AttributeError {
            message: message.into(),
            name,
            obj,
        })
    }

    /// Constructor for a located compile-time syntax error (issue #3402).
    #[cold]
    pub fn syntax(info: SyntaxErrorInfo) -> Self {
        Self::new(PyErrorKind::Syntax(Box::new(info)))
    }

    /// The message of a lexer / parser / located syntax error, or `None` for
    /// every other error kind.
    pub fn syntax_message(&self) -> Option<&str> {
        match self.kind() {
            PyErrorKind::Lex(msg) | PyErrorKind::Parse(msg) => Some(msg),
            PyErrorKind::Syntax(info) => Some(&info.msg),
            _ => None,
        }
    }

    /// Constructor for an already-materialised Python exception value.
    #[cold]
    #[inline]
    pub fn raised(value: Value) -> Self {
        Self::new(PyErrorKind::Raised(value))
    }

    /// Map a `std::io::ErrorKind` to the most-derived Python OSError subclass
    /// name following CPython 3.12's errno-to-subclass mapping.
    fn io_kind_to_class(kind: std::io::ErrorKind) -> &'static str {
        use std::io::ErrorKind::*;
        match kind {
            NotFound => "FileNotFoundError",
            PermissionDenied => "PermissionError",
            AlreadyExists => "FileExistsError",
            IsADirectory => "IsADirectoryError",
            NotADirectory => "NotADirectoryError",
            Interrupted => "InterruptedError",
            WouldBlock => "BlockingIOError",
            TimedOut => "TimeoutError",
            BrokenPipe => "BrokenPipeError",
            ConnectionRefused => "ConnectionRefusedError",
            ConnectionReset => "ConnectionResetError",
            ConnectionAborted => "ConnectionAbortedError",
            _ => "OSError",
        }
    }

    /// Convert a `std::io::Error` into a Python `OSError` (or subclass),
    /// attaching `filename` when provided.
    ///
    /// On Windows, `std::io::Error::raw_os_error()` carries a Win32 error code:
    /// `errno` is mapped via CPython's `winerror_to_errno()` (`PC/errmap.h`),
    /// `winerror` holds the raw Win32 code, and `strerror` is the trimmed
    /// `FormatMessageW` message so `str(e)` formats as `[WinError N] ...`.
    /// On Unix, `errno` is the POSIX errno and `winerror` is `None`.
    #[cold]
    pub fn from_io_error(e: &std::io::Error, filename: Option<&str>) -> Self {
        Self::from_io_error2(e, filename, None)
    }

    /// Like [`from_io_error`] but also sets `filename2` for two-path operations
    /// (e.g. `os.rename(src, dst)` where `filename2` is the destination).
    /// CPython 3.12 sets `filename2` on the exception for rename/link/symlink.
    #[cold]
    pub fn from_io_error2(
        e: &std::io::Error,
        filename: Option<&str>,
        filename2: Option<&str>,
    ) -> Self {
        let raw = e.raw_os_error().unwrap_or(0);
        // `std::io::Error::from_raw_os_error(N).to_string()` produces
        // "strerror(N) (os error N)" — strip the Rust-added trailer.
        // On Windows, FormatMessageW strings often end with a trailing ASCII
        // period and/or whitespace; CPython strips both (`<= ' '` and `'.'`).
        let strerror = if raw != 0 {
            let full = std::io::Error::from_raw_os_error(raw).to_string();
            let base = if let Some(pos) = full.rfind(" (os error ") {
                &full[..pos]
            } else {
                &full[..]
            };
            #[cfg(windows)]
            {
                base.trim_end_matches(|c: char| c.is_ascii_whitespace() || c == '.')
                    .to_owned()
            }
            #[cfg(not(windows))]
            {
                base.trim_end_matches('.').to_owned()
            }
        } else {
            e.to_string()
        };
        #[cfg(windows)]
        let (errno, winerror, class_name) = if raw != 0 {
            let posix = winerror_to_errno(raw as u32);
            let cls =
                errno_to_oserror_class(posix).unwrap_or_else(|| Self::io_kind_to_class(e.kind()));
            (posix, Some(i64::from(raw)), cls)
        } else {
            (0, None, Self::io_kind_to_class(e.kind()))
        };
        #[cfg(not(windows))]
        let (errno, winerror, class_name) = if raw != 0 {
            let posix = i64::from(raw);
            let cls =
                errno_to_oserror_class(posix).unwrap_or_else(|| Self::io_kind_to_class(e.kind()));
            (posix, None, cls)
        } else {
            (0, None, Self::io_kind_to_class(e.kind()))
        };
        Self::new(PyErrorKind::OsError {
            class_name,
            errno,
            strerror,
            filename: filename.map(|s| s.to_owned()),
            filename2: filename2.map(|s| s.to_owned()),
            winerror,
        })
    }

    /// Construct a POSIX/CRT `OSError` (or subclass) from a POSIX `errno` value
    /// with `winerror = None` and CRT `strerror(errno)` (matching CPython's
    /// `PyErr_SetFromErrnoWithFilename*`).
    #[cold]
    pub fn from_errno(errno: i64, filename: Option<&str>) -> Self {
        Self::from_errno2(errno, filename, None)
    }

    /// Like [`from_errno`] with an optional `filename2`.
    #[cold]
    pub fn from_errno2(errno: i64, filename: Option<&str>, filename2: Option<&str>) -> Self {
        let class_name = errno_to_oserror_class(errno).unwrap_or("OSError");
        let strerror = crt_strerror(errno as i32);
        Self::new(PyErrorKind::OsError {
            class_name,
            errno,
            strerror,
            filename: filename.map(|s| s.to_owned()),
            filename2: filename2.map(|s| s.to_owned()),
            winerror: None,
        })
    }

    /// Convert a `std::io::Error` into a CRT/POSIX `OSError` for APIs that
    /// CPython implements on top of the C runtime on Windows (`open()`,
    /// `io.FileIO`, `os.open()`, `os.close()`, `os.read()`, `os.write()`,
    /// `os.lseek()`, `os.dup()`, `os.truncate()`, `Path.read_bytes()`, etc.).
    ///
    /// On Windows, maps the Win32 `raw_os_error()` through `winerror_to_errno`,
    /// leaves `winerror = None`, and uses CRT `strerror(errno)` so `str(e)`
    /// formats as `[Errno N] ...` just like CPython 3.12.3.
    /// On Unix, identical to [`from_io_error`].
    #[cold]
    pub fn from_crt_io_error(e: &std::io::Error, filename: Option<&str>) -> Self {
        #[cfg(windows)]
        {
            if let Some(raw) = e.raw_os_error() {
                let posix = winerror_to_errno(raw as u32);
                let class_name = errno_to_oserror_class(posix)
                    .unwrap_or_else(|| Self::io_kind_to_class(e.kind()));
                return Self::new(PyErrorKind::OsError {
                    class_name,
                    errno: posix,
                    strerror: crt_strerror(posix as i32),
                    filename: filename.map(|s| s.to_owned()),
                    filename2: None,
                    winerror: None,
                });
            }
            Self::from_io_error(e, filename)
        }
        #[cfg(not(windows))]
        {
            Self::from_io_error(e, filename)
        }
    }

    /// Returns `true` when `self` is a `Named`, `Class`, `KeyError`, or `Raised` error
    /// whose exception class name equals `name`.
    ///
    /// Used by the generator/iterator machinery to cheaply detect
    /// `StopIteration` and `GeneratorExit` without materialising the error
    /// into a full `PyInstance`.  Works for the string-named (`Named`),
    /// class-identity (`Class`), and already-raised-instance (`Raised`)
    /// variants so that `PyErrorKind::Raised(StopIteration(...))` produced by
    /// `resume_generator` is treated the same as `PyErrorKind::Named`.
    #[inline]
    pub fn class_name_is(&self, name: &str) -> bool {
        match self.kind() {
            PyErrorKind::Named(cls, _) => cls.as_ref() == name,
            PyErrorKind::Class(cls, _) => class_chain_contains_builtin_exception(cls, name),
            PyErrorKind::KeyError(_) => name == "KeyError",
            PyErrorKind::ImportError { class_name, .. } => {
                // ModuleNotFoundError is a subclass of ImportError; treat it
                // as both so that `class_name_is("ImportError")` returns true
                // for a ModuleNotFoundError variant too.
                *class_name == name
                    || (name == "ImportError" && *class_name == "ModuleNotFoundError")
            }
            PyErrorKind::OsError { class_name, .. } => {
                // All OSError subclasses also match "OSError" for the fast-path check.
                *class_name == name
                    || (name == "OSError"
                        && matches!(
                            *class_name,
                            "FileNotFoundError"
                                | "PermissionError"
                                | "FileExistsError"
                                | "IsADirectoryError"
                                | "NotADirectoryError"
                                | "InterruptedError"
                                | "BlockingIOError"
                                | "ChildProcessError"
                                | "ProcessLookupError"
                                | "TimeoutError"
                                | "ConnectionError"
                                | "BrokenPipeError"
                                | "ConnectionAbortedError"
                                | "ConnectionRefusedError"
                                | "ConnectionResetError"
                        ))
            }
            PyErrorKind::UnicodeDecodeError { .. } => {
                name == "UnicodeDecodeError"
                    || name == "UnicodeError"
                    || name == "ValueError"
                    || name == "Exception"
                    || name == "BaseException"
            }
            PyErrorKind::UnicodeEncodeError { .. } => {
                name == "UnicodeEncodeError"
                    || name == "UnicodeError"
                    || name == "ValueError"
                    || name == "Exception"
                    || name == "BaseException"
            }
            PyErrorKind::AttributeError { .. } => {
                // AttributeError is a subclass of Exception → BaseException.
                matches!(name, "AttributeError" | "Exception" | "BaseException")
            }
            PyErrorKind::Syntax(info) => {
                // TabError < IndentationError < SyntaxError < Exception.
                name == info.class_name
                    || matches!(name, "SyntaxError" | "Exception" | "BaseException")
                    || (name == "IndentationError" && info.class_name == "TabError")
            }
            PyErrorKind::Raised(exc) => match exc.kind() {
                ValueKind::PyInstance(inst) => {
                    class_chain_contains_builtin_exception(&inst.borrow().class, name)
                }
                ValueKind::PyClass(cls) => class_chain_contains_builtin_exception(cls, name),
                _ => false,
            },
            _ => false,
        }
    }
}

impl fmt::Display for PyErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PyErrorKind::Lex(s) => write!(f, "Lex error: {s}"),
            PyErrorKind::Parse(s) => write!(f, "Parse error: {s}"),
            PyErrorKind::Runtime(s) => write!(f, "Runtime error: {s}"),
            PyErrorKind::Named(cls, s) => write!(f, "{cls}: {s}"),
            PyErrorKind::Class(cls, s) => write!(f, "{}: {s}", cls.borrow().name),
            PyErrorKind::KeyError(key) => write!(f, "KeyError: {}", key.repr_raw()),
            PyErrorKind::ImportError {
                class_name,
                message,
                ..
            } => {
                write!(f, "{class_name}: {message}")
            }
            PyErrorKind::OsError {
                class_name,
                errno,
                strerror,
                filename,
                filename2,
                winerror,
            } => {
                let prefix = match winerror {
                    Some(we) if cfg!(windows) => format!("[WinError {we}]"),
                    _ => format!("[Errno {errno}]"),
                };
                match (filename, filename2) {
                    (Some(fname), Some(fname2)) => {
                        write!(
                            f,
                            "{class_name}: {prefix} {strerror}: '{fname}' -> '{fname2}'"
                        )
                    }
                    (Some(fname), None) => {
                        write!(f, "{class_name}: {prefix} {strerror}: '{fname}'")
                    }
                    (None, _) => write!(f, "{class_name}: {prefix} {strerror}"),
                }
            }
            PyErrorKind::UnicodeDecodeError {
                encoding,
                object,
                start,
                end,
                reason,
            } => {
                let msg = format_unicode_decode_str(encoding, object, *start, *end, reason);
                write!(f, "UnicodeDecodeError: {msg}")
            }
            PyErrorKind::UnicodeEncodeError {
                encoding,
                object,
                start,
                end,
                reason,
            } => {
                let msg = format_unicode_encode_str(encoding, object, *start, *end, reason);
                write!(f, "UnicodeEncodeError: {msg}")
            }
            PyErrorKind::NameError {
                class_name,
                message,
                ..
            } => {
                write!(f, "{class_name}: {message}")
            }
            PyErrorKind::AttributeError { message, .. } => {
                write!(f, "AttributeError: {message}")
            }
            PyErrorKind::Syntax(info) => write!(f, "{}: {}", info.class_name, info.msg),
            PyErrorKind::Raised(value) => write!(f, "Uncaught exception: {}", value.repr_raw()),
        }
    }
}

impl fmt::Display for PyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.kind(), f)
    }
}

pub type Result<T> = std::result::Result<T, PyError>;

/// CPython 3.12.3 `winerror_to_errno()` (`PC/errmap.h`): map a Win32 (or
/// Winsock / HRESULT_FROM_WIN32) error code to its POSIX `errno` equivalent.
pub fn winerror_to_errno(winerror: u32) -> i64 {
    // Unwrap HRESULT_FROM_WIN32(x) == 0x8007xxxx.
    let winerror = if winerror & 0xFFFF_0000 == 0x8007_0000 {
        winerror & 0xFFFF
    } else {
        winerror
    };
    // Winsock error codes (10000..12000): six map to standard POSIX errnos,
    // the rest pass through unchanged.
    if (10000..12000).contains(&winerror) {
        return match winerror {
            10004 | 10009 | 10013 | 10014 | 10022 | 10024 => i64::from(winerror - 10000),
            _ => i64::from(winerror),
        };
    }
    match winerror {
        2 | 3 | 15 | 18 | 53 | 67 | 161 | 206 => 2, // ENOENT
        10 => 7,                                    // E2BIG
        11 | 188..=202 => 8,                        // ENOEXEC
        6 | 114 | 130 => 9,                         // EBADF
        128 | 129 => 10,                            // ECHILD
        89 | 164 | 215 => 11,                       // EAGAIN
        7 | 8 | 9 | 1816 => 12,                     // ENOMEM
        5 | 16 | 19..=36 | 65 | 82 | 83 | 108 | 132 | 158 | 167 => 13, // EACCES
        80 | 183 => 17,                             // EEXIST
        17 => 18,                                   // EXDEV
        267 => 20,                                  // ENOTDIR
        4 => 24,                                    // EMFILE
        112 => 28,                                  // ENOSPC
        109 | 232 => 32,                            // EPIPE
        145 => 41,                                  // ENOTEMPTY
        1113 => 42,                                 // EILSEQ
        _ => 22,                                    // EINVAL
    }
}

/// CPython 3.12.3 `_Py_errnomap` (`Objects/exceptions.c`): map a platform
/// `errno` value to its specialized `OSError` subclass name, or `None` when
/// plain `OSError` applies.
pub fn errno_to_oserror_class(errno: i64) -> Option<&'static str> {
    #[cfg(windows)]
    {
        match errno {
            1 | 13 => Some("PermissionError"),
            2 => Some("FileNotFoundError"),
            3 => Some("ProcessLookupError"),
            4 => Some("InterruptedError"),
            10 => Some("ChildProcessError"),
            11 | 10035 | 10036 | 10037 => Some("BlockingIOError"),
            17 => Some("FileExistsError"),
            20 => Some("NotADirectoryError"),
            21 => Some("IsADirectoryError"),
            32 | 10058 => Some("BrokenPipeError"),
            10053 => Some("ConnectionAbortedError"),
            10054 => Some("ConnectionResetError"),
            10060 => Some("TimeoutError"),
            10061 => Some("ConnectionRefusedError"),
            _ => None,
        }
    }
    #[cfg(target_os = "macos")]
    {
        match errno {
            1 | 13 => Some("PermissionError"),
            2 => Some("FileNotFoundError"),
            3 => Some("ProcessLookupError"),
            4 => Some("InterruptedError"),
            10 => Some("ChildProcessError"),
            35 | 36 | 37 => Some("BlockingIOError"),
            17 => Some("FileExistsError"),
            20 => Some("NotADirectoryError"),
            21 => Some("IsADirectoryError"),
            32 | 58 => Some("BrokenPipeError"),
            53 => Some("ConnectionAbortedError"),
            54 => Some("ConnectionResetError"),
            60 => Some("TimeoutError"),
            61 => Some("ConnectionRefusedError"),
            _ => None,
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        match errno {
            1 | 13 => Some("PermissionError"),
            2 => Some("FileNotFoundError"),
            3 => Some("ProcessLookupError"),
            4 => Some("InterruptedError"),
            10 => Some("ChildProcessError"),
            11 | 114 | 115 => Some("BlockingIOError"),
            17 => Some("FileExistsError"),
            20 => Some("NotADirectoryError"),
            21 => Some("IsADirectoryError"),
            32 | 108 => Some("BrokenPipeError"),
            103 => Some("ConnectionAbortedError"),
            104 => Some("ConnectionResetError"),
            110 => Some("TimeoutError"),
            111 => Some("ConnectionRefusedError"),
            _ => None,
        }
    }
}

/// Return the C runtime `strerror(errno)` message for a POSIX `errno` value.
///
/// On Windows, `std::io::Error::from_raw_os_error` queries Win32
/// `FormatMessageW` rather than the C runtime `errno` table.  CPython's
/// `PyErr_SetFromErrno*` and `os.strerror` call CRT `strerror`, which returns
/// POSIX messages like `"No such file or directory"` for `ENOENT (2)`.
pub fn crt_strerror(errno: i32) -> String {
    #[cfg(windows)]
    {
        unsafe extern "C" {
            fn strerror_s(
                buf: *mut std::ffi::c_char,
                size: usize,
                errnum: std::ffi::c_int,
            ) -> std::ffi::c_int;
        }
        let mut buf = [0u8; 256];
        // SAFETY: `buf` is a writable 256-byte stack buffer; `strerror_s`
        // always NUL-terminates its output within `size` bytes.
        let rc = unsafe {
            strerror_s(
                buf.as_mut_ptr().cast::<std::ffi::c_char>(),
                buf.len(),
                errno as std::ffi::c_int,
            )
        };
        if rc == 0 {
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            return String::from_utf8_lossy(&buf[..len]).into_owned();
        }
        "Unknown error".to_owned()
    }
    #[cfg(not(windows))]
    {
        let full = std::io::Error::from_raw_os_error(errno).to_string();
        let base = match full.rfind(" (os error ") {
            Some(pos) => &full[..pos],
            None => &full[..],
        };
        base.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::{PyError, PyErrorKind, Result};
    use crate::object_model::Value;

    #[test]
    fn unboxed_error_box_is_reused_and_retains_no_value() {
        // A private thread owns the spare box this test observes.
        std::thread::spawn(|| {
            let payload = Value::list(vec![Value::int(1)]);
            let error = PyError::raised(payload.clone());
            let first_box = std::ptr::from_ref(error.kind());

            let kind = error.into_kind();
            assert!(matches!(&kind, PyErrorKind::Raised(value) if value.is_identical_to(&payload)));
            drop(kind);
            assert_eq!(
                payload.refcount(),
                1,
                "the parked box must not keep the raised value alive"
            );

            // The next error reuses the parked box and carries its own payload.
            let next = PyError::runtime("next".to_string());
            assert_eq!(std::ptr::from_ref(next.kind()), first_box);
            assert!(matches!(next.kind(), PyErrorKind::Runtime(message) if message == "next"));

            // With the spare in use, a second live error gets its own box.
            let other = PyError::runtime("other".to_string());
            assert_ne!(std::ptr::from_ref(other.kind()), first_box);
            assert!(
                matches!(other.into_kind(), PyErrorKind::Runtime(message) if message == "other")
            );
            assert!(matches!(next.into_kind(), PyErrorKind::Runtime(message) if message == "next"));
        })
        .join()
        .expect("error box reuse must not panic");
    }

    #[test]
    fn dropped_error_box_is_reused_and_retains_no_value() {
        std::thread::spawn(|| {
            let payload = Value::list(vec![Value::int(42)]);
            let error = PyError::raised(payload.clone());
            let first_box = std::ptr::from_ref(error.kind());

            drop(error);
            assert_eq!(
                payload.refcount(),
                1,
                "dropping PyError must release its payload before parking the box"
            );

            let reused = PyError::named("StopIteration", String::new());
            assert_eq!(
                std::ptr::from_ref(reused.kind()),
                first_box,
                "dropping PyError must recycle its box into SPARE_ERROR_BOX"
            );
            assert!(reused.class_name_is("StopIteration"));
            drop(reused);
        })
        .join()
        .expect("dropped error box reuse must not panic");
    }

    #[test]
    fn winerror_to_errno_matches_cpython_errmap() {
        use super::winerror_to_errno;
        assert_eq!(winerror_to_errno(2), 2); // ERROR_FILE_NOT_FOUND -> ENOENT
        assert_eq!(winerror_to_errno(3), 2); // ERROR_PATH_NOT_FOUND -> ENOENT
        assert_eq!(winerror_to_errno(4), 24); // ERROR_TOO_MANY_OPEN_FILES -> EMFILE
        assert_eq!(winerror_to_errno(5), 13); // ERROR_ACCESS_DENIED -> EACCES
        assert_eq!(winerror_to_errno(6), 9); // ERROR_INVALID_HANDLE -> EBADF
        assert_eq!(winerror_to_errno(8), 12); // ERROR_NOT_ENOUGH_MEMORY -> ENOMEM
        assert_eq!(winerror_to_errno(15), 2); // ERROR_INVALID_DRIVE -> ENOENT
        assert_eq!(winerror_to_errno(16), 13); // ERROR_CURRENT_DIRECTORY -> EACCES
        assert_eq!(winerror_to_errno(17), 18); // ERROR_NOT_SAME_DEVICE -> EXDEV
        assert_eq!(winerror_to_errno(18), 2); // ERROR_NO_MORE_FILES -> ENOENT
        assert_eq!(winerror_to_errno(19), 13); // ERROR_WRITE_PROTECT -> EACCES
        assert_eq!(winerror_to_errno(32), 13); // ERROR_SHARING_VIOLATION -> EACCES
        assert_eq!(winerror_to_errno(33), 13); // ERROR_LOCK_VIOLATION -> EACCES
        assert_eq!(winerror_to_errno(80), 17); // ERROR_FILE_EXISTS -> EEXIST
        assert_eq!(winerror_to_errno(82), 13); // ERROR_CANNOT_MAKE -> EACCES
        assert_eq!(winerror_to_errno(87), 22); // ERROR_INVALID_PARAMETER -> EINVAL
        assert_eq!(winerror_to_errno(109), 32); // ERROR_BROKEN_PIPE -> EPIPE
        assert_eq!(winerror_to_errno(112), 28); // ERROR_DISK_FULL -> ENOSPC
        assert_eq!(winerror_to_errno(123), 22); // ERROR_INVALID_NAME -> EINVAL
        assert_eq!(winerror_to_errno(145), 41); // ERROR_DIR_NOT_EMPTY -> ENOTEMPTY
        assert_eq!(winerror_to_errno(183), 17); // ERROR_ALREADY_EXISTS -> EEXIST
        assert_eq!(winerror_to_errno(206), 2); // ERROR_FILENAME_EXCED_RANGE -> ENOENT
        assert_eq!(winerror_to_errno(267), 20); // ERROR_DIRECTORY -> ENOTDIR
        assert_eq!(winerror_to_errno(10004), 4); // WSAEINTR -> EINTR
        assert_eq!(winerror_to_errno(10009), 9); // WSAEBADF -> EBADF
        assert_eq!(winerror_to_errno(10013), 13); // WSAEACCES -> EACCES
        assert_eq!(winerror_to_errno(10022), 22); // WSAEINVAL -> EINVAL
        assert_eq!(winerror_to_errno(10061), 10061); // WSAECONNREFUSED -> pass through
        assert_eq!(winerror_to_errno(0x8007_0002), 2); // HRESULT_FROM_WIN32(2) -> ENOENT
    }

    #[test]
    fn errno_to_oserror_class_matches_host_platform() {
        use super::errno_to_oserror_class;
        assert_eq!(errno_to_oserror_class(1), Some("PermissionError"));
        assert_eq!(errno_to_oserror_class(2), Some("FileNotFoundError"));
        assert_eq!(errno_to_oserror_class(13), Some("PermissionError"));
        assert_eq!(errno_to_oserror_class(17), Some("FileExistsError"));
        assert_eq!(errno_to_oserror_class(20), Some("NotADirectoryError"));
        assert_eq!(errno_to_oserror_class(21), Some("IsADirectoryError"));
        assert_eq!(errno_to_oserror_class(32), Some("BrokenPipeError"));
        assert_eq!(errno_to_oserror_class(22), None);
        assert_eq!(errno_to_oserror_class(999_999), None);

        #[cfg(windows)]
        {
            assert_eq!(errno_to_oserror_class(11), Some("BlockingIOError"));
            assert_eq!(errno_to_oserror_class(10035), Some("BlockingIOError"));
            assert_eq!(errno_to_oserror_class(10058), Some("BrokenPipeError"));
            assert_eq!(errno_to_oserror_class(10060), Some("TimeoutError"));
            assert_eq!(
                errno_to_oserror_class(10061),
                Some("ConnectionRefusedError")
            );
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(errno_to_oserror_class(11), None); // EDEADLK on Darwin
            assert_eq!(errno_to_oserror_class(35), Some("BlockingIOError"));
            assert_eq!(errno_to_oserror_class(58), Some("BrokenPipeError"));
            assert_eq!(errno_to_oserror_class(60), Some("TimeoutError"));
            assert_eq!(errno_to_oserror_class(61), Some("ConnectionRefusedError"));
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            assert_eq!(errno_to_oserror_class(11), Some("BlockingIOError"));
            assert_eq!(errno_to_oserror_class(108), Some("BrokenPipeError"));
            assert_eq!(errno_to_oserror_class(110), Some("TimeoutError"));
            assert_eq!(errno_to_oserror_class(111), Some("ConnectionRefusedError"));
        }
    }

    #[test]
    fn pyerror_and_result_sizes_stay_compact() {
        assert_eq!(
            size_of::<PyError>(),
            8,
            "PyError must stay a single boxed pointer (8 B)"
        );
        assert_eq!(
            size_of::<Result<Value>>(),
            16,
            "Result<Value, PyError> must stay 16 B (two registers)"
        );
        assert_eq!(
            size_of::<Result<()>>(),
            8,
            "Result<(), PyError> must use Box non-null niche (8 B)"
        );
        assert_eq!(
            size_of::<Option<PyError>>(),
            8,
            "Option<PyError> must use Box non-null niche (8 B)"
        );
    }
}
