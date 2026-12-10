//! Native `sys.stdin`, `sys.stdout` and `sys.stderr`, with their `.buffer`
//! and `.buffer.raw` layers.
//!
//! CPython 3.12.3 builds each standard stream in `create_stdio`
//! (`Python/pylifecycle.c`): a `TextIOWrapper` over a `BufferedReader` /
//! `BufferedWriter` over a `FileIO` for fd 0, 1 or 2.  Under `-u`, stdout and
//! stderr have no buffered layer.  pyrust keeps the three layers as native
//! objects over the process handles:
//!
//! * the text layer ([`StdioOps`], `_io.TextIOWrapper`, in `text`) owns the
//!   encoding, error handler, newline mode and read-ahead text;
//! * the binary layer (`_io.BufferedReader` / `_io.BufferedWriter`) and the
//!   raw layer (`_io.FileIO`), both in `binary`, exchange `bytes` with the
//!   handles;
//! * the layers of one stream share a [`StdioShared`].  Its `closed` flag is
//!   set by closing any layer, the same way closing one CPython layer closes
//!   the layers below it.
//!
//! Every write goes straight to the process handle, so text, `.buffer` and
//! `.buffer.raw` output keep program order.  Codec work beyond plain UTF-8,
//! and the Python-level conversions some arguments need, go through a
//! [`StdioHost`].  The interpreter supplies one with Python semantics;
//! [`NativeHost`] covers the built-in codecs where no interpreter is at hand.

mod binary;
mod host;
mod os_io;
mod text;

use std::cell::Cell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_core::{
    BuiltinState, BuiltinTypeOps, PyError, Result, Value, ValueKind, builtin_ops_is,
};

pub use host::{NativeHost, StdioHost};

/// Which standard I/O channel a stream wraps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdioKind {
    Stdin,
    Stdout,
    Stderr,
}

impl StdioKind {
    /// The file descriptor (`fileno()`).
    pub fn fd(self) -> i64 {
        match self {
            StdioKind::Stdin => 0,
            StdioKind::Stdout => 1,
            StdioKind::Stderr => 2,
        }
    }

    /// The stream's `name` (`'<stdin>'`, ...).
    pub fn name(self) -> &'static str {
        match self {
            StdioKind::Stdin => "<stdin>",
            StdioKind::Stdout => "<stdout>",
            StdioKind::Stderr => "<stderr>",
        }
    }

    fn readable(self) -> bool {
        self == StdioKind::Stdin
    }
}

/// The startup configuration of the standard streams: CPython's
/// `config->stdio_encoding`, `config->stdio_errors` and
/// `config->buffered_stdio`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdioConfig {
    /// The encoding of all three streams.
    pub encoding: String,
    /// The error handler of stdin and stdout (stderr always uses
    /// `backslashreplace`).
    pub errors: String,
    /// `False` under `-u` / `PYTHONUNBUFFERED`.
    pub buffered: bool,
}

impl Default for StdioConfig {
    fn default() -> Self {
        Self {
            encoding: "utf-8".to_string(),
            errors: default_stdio_errors(false).to_string(),
            buffered: true,
        }
    }
}

/// `config_get_stdio_errors`: the error handler stdin and stdout use when
/// neither `PYTHONIOENCODING` nor an embedder chose one.
///
/// UTF-8 mode and Windows always use `surrogateescape`.  Elsewhere it depends
/// on the `LC_CTYPE` locale that `setlocale(LC_CTYPE, "")` selects from the
/// environment: the legacy `C` / `POSIX` locales and the locale coercion
/// targets (`C.UTF-8`, `C.utf8`, `UTF-8`) use `surrogateescape`, and every
/// other locale uses `strict`.
pub fn default_stdio_errors(utf8_mode: bool) -> &'static str {
    if utf8_mode || cfg!(windows) {
        return "surrogateescape";
    }
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "C".to_string());
    match locale.as_str() {
        "C" | "POSIX" | "C.UTF-8" | "C.utf8" | "UTF-8" => "surrogateescape",
        _ => "strict",
    }
}

/// State shared by the text, buffered and raw layers of one standard stream.
pub struct StdioShared {
    kind: StdioKind,
    /// `False` under `-u`: stdout and stderr then have no buffered layer, so
    /// their `.buffer` is the raw `FileIO`.
    buffered: bool,
    /// The raw layer's `closed`; every layer above it reports this flag.
    closed: Cell<bool>,
}

impl StdioShared {
    fn has_buffer_layer(&self) -> bool {
        self.buffered || self.kind == StdioKind::Stdin
    }
}

// ── Text layer ───────────────────────────────────────────────────────────────

/// `_io.TextIOWrapper` over a standard stream.
pub struct StdioOps;

pub const STDIO_OPS: &StdioOps = &StdioOps;
pub const STDIO_TYPE_NAME: &str = "_io.TextIOWrapper";

/// The state of a text-layer object.
pub struct StdioState {
    pub kind: StdioKind,
    shared: Rc<StdioShared>,
    text: text::TextState,
}

impl StdioState {
    fn new(kind: StdioKind, config: &StdioConfig) -> Self {
        let errors = match kind {
            StdioKind::Stderr => "backslashreplace",
            StdioKind::Stdin | StdioKind::Stdout => config.errors.as_str(),
        };
        Self {
            kind,
            shared: Rc::new(StdioShared {
                kind,
                buffered: config.buffered,
                closed: Cell::new(false),
            }),
            text: text::TextState::new(kind, &config.encoding, errors, !config.buffered),
        }
    }
}

/// The active Windows ANSI code page (`cp{GetACP()}`), matching CPython 3.12's
/// `_locale.getencoding()` and `config_get_locale_encoding()`.  Returns `None`
/// on non-Windows platforms.
#[cfg(windows)]
pub fn windows_ansi_encoding() -> Option<String> {
    unsafe extern "system" {
        fn GetACP() -> u32;
    }
    // SAFETY: `GetACP` is a thread-safe Win32 query with no preconditions.
    let acp = unsafe { GetACP() };
    Some(format!("cp{acp}"))
}

/// The active Windows ANSI code page (`None` on non-Windows platforms).
#[cfg(not(windows))]
pub fn windows_ansi_encoding() -> Option<String> {
    None
}

/// The default encoding a standard stream uses when `PYTHONIOENCODING` did not
/// specify one: UTF-8 in UTF-8 mode, UTF-8 on interactive Windows consoles per
/// PEP 528 (unless `PYTHONLEGACYWINDOWSSTDIO` is set), and the Windows ANSI
/// code page (`cp{GetACP()}`, normalized to `utf-8` for `cp65001`) for
/// redirected/piped Windows streams or legacy Windows stdio.
pub fn default_stdio_encoding(
    kind: StdioKind,
    utf8_mode: bool,
    legacy_windows_stdio: bool,
) -> String {
    if utf8_mode {
        return "utf-8".to_string();
    }
    if cfg!(windows)
        && (legacy_windows_stdio || !os_io::is_terminal(kind))
        && let Some(acp) = windows_ansi_encoding()
    {
        return if acp == "cp65001" {
            "utf-8".to_string()
        } else {
            acp
        };
    }
    "utf-8".to_string()
}

/// Whether the standard-stream channel is attached to an interactive terminal
/// (Windows console / POSIX tty).
pub fn stdio_is_terminal(kind: StdioKind) -> bool {
    os_io::is_terminal(kind)
}

/// Create the text-layer object for `kind` with the startup `config`.
pub fn make_std_stream(kind: StdioKind, config: &StdioConfig) -> Value {
    Value::builtin_object(STDIO_OPS, Box::new(StdioState::new(kind, config)))
}

/// Create a `sys.stdout` value with the default configuration.
pub fn make_stdout() -> Value {
    make_std_stream(StdioKind::Stdout, &StdioConfig::default())
}

/// Create a `sys.stderr` value with the default configuration.
pub fn make_stderr() -> Value {
    make_std_stream(StdioKind::Stderr, &StdioConfig::default())
}

/// Create a `sys.stdin` value with the default configuration.
pub fn make_stdin() -> Value {
    make_std_stream(StdioKind::Stdin, &StdioConfig::default())
}

/// If `value` is a standard-stream text object (one returned by
/// [`make_std_stream`]), report which channel it wraps; otherwise `None`.
///
/// `print()` uses this to decide whether the current `sys.stdout` is still the
/// native stream (fast path) or has been redirected to some other writable
/// object (`contextlib.redirect_stdout`, `io.StringIO`, a user file, ...),
/// whose `write()` method must then receive the output.
pub fn default_stdio_kind(value: &Value) -> Option<StdioKind> {
    let ValueKind::BuiltinObject { ops, state } = value.kind() else {
        return None;
    };
    // Match by concrete ops type: `StdioOps` is a zero-sized type, so address
    // identity is not stable across codegen units.
    if !builtin_ops_is::<StdioOps>(ops) {
        return None;
    }
    let borrow = state.borrow();
    borrow.downcast_ref::<StdioState>().map(|s| s.kind)
}

/// Whether `ops` is one of the standard-stream layers (text, buffered or
/// raw), whose methods [`call_stdio_method`] implements.
pub fn is_stdio_ops(ops: &dyn BuiltinTypeOps) -> bool {
    builtin_ops_is::<StdioOps>(ops) || binary::is_binary_ops(ops)
}

/// Call `method` on a standard-stream object (any layer) with `host`
/// supplying codec lookups and Python-level conversions.
pub fn call_stdio_method(
    receiver: &Value,
    method: &str,
    args: Vec<Value>,
    kwargs: &IndexMap<String, Value>,
    host: &mut dyn StdioHost,
) -> Result<Value> {
    let ValueKind::BuiltinObject { ops, state } = receiver.kind() else {
        return Err(PyError::runtime("stdio: receiver is not a stream".into()));
    };
    if builtin_ops_is::<StdioOps>(ops) {
        return text::call_method(receiver, state, method, args, kwargs, host);
    }
    binary::call_method(receiver, ops, state, method, args, kwargs, host)
}

/// Write `pieces` to the standard stream `stream` (a text-layer object), as
/// consecutive `stream.write(piece)` calls would, then flush when `flush` or
/// the stream's `write_through` asks for it.  `print()` uses this for the
/// native `sys.stdout` / `sys.stderr`.
pub fn write_std_text(
    stream: &Value,
    pieces: &[&str],
    flush: bool,
    host: &mut dyn StdioHost,
) -> Result<()> {
    let ValueKind::BuiltinObject { ops, state } = stream.kind() else {
        return Err(PyError::runtime("stdio: not a standard stream".into()));
    };
    if !builtin_ops_is::<StdioOps>(ops) {
        return Err(PyError::runtime("stdio: not a standard stream".into()));
    }
    text::write_pieces(state, pieces, flush, host)
}

/// `stream.readline()` on a standard-stream text object (`input()` reads
/// through this).
pub fn readline_std_text(stream: &Value, host: &mut dyn StdioHost) -> Result<Value> {
    let ValueKind::BuiltinObject { ops, state } = stream.kind() else {
        return Err(PyError::runtime("stdio: not a standard stream".into()));
    };
    if !builtin_ops_is::<StdioOps>(ops) {
        return Err(PyError::runtime("stdio: not a standard stream".into()));
    }
    text::readline_value(state, -1, host)
}

/// `stream.flush()` on a standard-stream text object.
pub fn flush_std_text(stream: &Value) -> Result<()> {
    let ValueKind::BuiltinObject { ops, state } = stream.kind() else {
        return Ok(());
    };
    if !builtin_ops_is::<StdioOps>(ops) {
        return Ok(());
    }
    text::flush(state)
}

/// The encoding a standard-stream text object reports, if `stream` is one.
pub fn std_stream_encoding(stream: &Value) -> Option<String> {
    let ValueKind::BuiltinObject { ops, state } = stream.kind() else {
        return None;
    };
    if !builtin_ops_is::<StdioOps>(ops) {
        return None;
    }
    let borrow = state.borrow();
    borrow
        .downcast_ref::<StdioState>()
        .map(|s| s.text.encoding().to_string())
}

/// Replace the encoding of a standard-stream text object with the codec name
/// `codecs.lookup(encoding).name` gave for it (`init_stdio_encoding`).
pub fn set_std_stream_encoding(stream: &Value, encoding: &str) {
    let ValueKind::BuiltinObject { ops, state } = stream.kind() else {
        return;
    };
    if !builtin_ops_is::<StdioOps>(ops) {
        return;
    }
    if let Some(s) = state.borrow_mut().downcast_mut::<StdioState>() {
        s.text.set_codec(encoding, encoding);
    }
}

/// Delete an instance attribute of a standard-stream object (`del
/// sys.stdout.mode`).
pub fn delete_stdio_attr(target: &Value, name: &str) -> Result<()> {
    let ValueKind::BuiltinObject { ops, state } = target.kind() else {
        return Err(PyError::runtime("stdio: not a standard stream".into()));
    };
    if builtin_ops_is::<StdioOps>(ops) {
        return text::delete_attr(state, name);
    }
    binary::delete_attr(ops, state, name)
}

/// The `__init__`-time `stdio_has_method` table of the text layer.
pub fn stdio_has_method(name: &str) -> bool {
    text::has_method(name)
}

impl BuiltinTypeOps for StdioOps {
    fn type_name(&self) -> &'static str {
        STDIO_TYPE_NAME
    }

    fn repr(&self, state: &BuiltinState) -> String {
        text::repr(state)
    }

    fn truthy(&self, _state: &BuiltinState) -> bool {
        true
    }

    fn has_method(&self, name: &str) -> bool {
        text::has_method(name)
    }

    fn call_method(
        &self,
        state: &BuiltinState,
        name: &str,
        args: Vec<Value>,
        kwargs: &IndexMap<String, Value>,
    ) -> Result<Value> {
        let receiver = Value::builtin_object_shared(STDIO_OPS, Rc::clone(state));
        text::call_method(&receiver, state, name, args, kwargs, &mut NativeHost)
    }

    fn getattr(&self, state: &BuiltinState, name: &str) -> Option<Value> {
        text::getattr(state, name)
    }

    fn setattr(&self, state: &BuiltinState, name: &str, value: Value) -> Result<()> {
        text::setattr(state, name, value, &mut NativeHost)
    }

    fn is_iterable(&self) -> bool {
        true
    }

    fn is_iterator(&self) -> bool {
        true
    }

    fn iter_next(&self, state: &BuiltinState) -> Result<Option<Value>> {
        text::next_line(state, &mut NativeHost)
    }
}

// ── Shared helpers ───────────────────────────────────────────────────────────

fn unsupported(what: &str) -> PyError {
    PyError::named("io.UnsupportedOperation", what.to_string())
}

fn value_error(msg: &str) -> PyError {
    PyError::named("ValueError", msg.to_string())
}

fn type_error(msg: String) -> PyError {
    PyError::named("TypeError", msg)
}

/// `TypeError` naming the type of `value`.
fn type_name_of(value: &Value) -> String {
    pyrust_core::builtin_type_name(value).into_owned()
}

/// Reject keyword arguments: `Owner.method() takes no keyword arguments`.
fn no_kwargs(owner: &str, method: &str, kwargs: &IndexMap<String, Value>) -> Result<()> {
    if kwargs.is_empty() {
        return Ok(());
    }
    Err(type_error(format!(
        "{owner}.{method}() takes no keyword arguments"
    )))
}

/// A `METH_NOARGS` method: `Owner.method() takes no arguments (N given)`.
fn no_args(
    owner: &str,
    method: &str,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<()> {
    no_kwargs(owner, method, kwargs)?;
    if args.is_empty() {
        return Ok(());
    }
    Err(type_error(format!(
        "{owner}.{method}() takes no arguments ({} given)",
        args.len()
    )))
}

/// A `METH_O` method: `Owner.method() takes exactly one argument (N given)`.
fn one_arg(
    owner: &str,
    method: &str,
    args: Vec<Value>,
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    no_kwargs(owner, method, kwargs)?;
    if args.len() != 1 {
        return Err(type_error(format!(
            "{owner}.{method}() takes exactly one argument ({} given)",
            args.len()
        )));
    }
    Ok(args.into_iter().next().unwrap_or_else(Value::none))
}

/// An optional positional argument: `method expected at most 1 argument,
/// got N`.
fn at_most_one(
    owner: &str,
    method: &str,
    args: Vec<Value>,
    kwargs: &IndexMap<String, Value>,
) -> Result<Option<Value>> {
    no_kwargs(owner, method, kwargs)?;
    if args.len() > 1 {
        return Err(type_error(format!(
            "{method} expected at most 1 argument, got {}",
            args.len()
        )));
    }
    Ok(args.into_iter().next())
}

/// `_Py_convert_optional_to_ssize_t`: `None` is `-1`.
fn optional_ssize(host: &mut dyn StdioHost, value: Option<&Value>) -> Result<i64> {
    match value {
        None => Ok(-1),
        Some(v) if v.is_none() => Ok(-1),
        Some(v) => host.index(v)?.ok_or_else(|| {
            type_error(format!(
                "argument should be integer or None, not '{}'",
                type_name_of(v)
            ))
        }),
    }
}

/// A `Py_ssize_t` argument (index protocol, no `None`).
fn ssize(host: &mut dyn StdioHost, value: &Value) -> Result<i64> {
    host.index(value)?.ok_or_else(|| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            type_name_of(value)
        ))
    })
}

/// The `str` value of `value` when it is a `str` or an instance of a `str`
/// subclass (which Argument Clinic's `str` converters accept).
fn str_value(value: &Value) -> Option<Value> {
    match value.kind() {
        ValueKind::Str(_) => Some(value.clone()),
        ValueKind::PyInstance(instance) => instance
            .borrow()
            .attrs
            .builtin_data()
            .filter(|data| matches!(data.kind(), ValueKind::Str(_)))
            .cloned(),
        _ => None,
    }
}

/// The number of code points in `s` (UTF-8 or CESU-8).
fn char_count(s: &str) -> usize {
    s.as_bytes().iter().filter(|&&b| b & 0xC0 != 0x80).count()
}

/// The byte offset of code point `n` in `s` (clamped to its length).
fn char_offset(s: &str, n: usize) -> usize {
    let mut seen = 0usize;
    for (at, &b) in s.as_bytes().iter().enumerate() {
        if b & 0xC0 != 0x80 {
            if seen == n {
                return at;
            }
            seen += 1;
        }
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OtherZeroSizedOps;

    impl BuiltinTypeOps for OtherZeroSizedOps {
        fn type_name(&self) -> &'static str {
            "other-zst"
        }
    }

    const OTHER_ZERO_SIZED_OPS: &OtherZeroSizedOps = &OtherZeroSizedOps;

    fn call(stream: &Value, method: &str, args: Vec<Value>) -> Result<Value> {
        call_stdio_method(stream, method, args, &IndexMap::new(), &mut NativeHost)
    }

    fn attr(value: &Value, name: &str) -> Value {
        let ValueKind::BuiltinObject { ops, state } = value.kind() else {
            panic!("not a builtin object");
        };
        ops.getattr(state, name)
            .unwrap_or_else(|| panic!("missing {name}"))
    }

    fn text_of(value: &Value) -> String {
        value.as_str().expect("str").to_string()
    }

    #[test]
    fn default_streams_retain_their_channel_identity() {
        assert!(matches!(
            default_stdio_kind(&make_stdin()),
            Some(StdioKind::Stdin)
        ));
        assert!(matches!(
            default_stdio_kind(&make_stdout()),
            Some(StdioKind::Stdout)
        ));
        assert!(matches!(
            default_stdio_kind(&make_stderr()),
            Some(StdioKind::Stderr)
        ));
        assert!(default_stdio_kind(&Value::string("redirected")).is_none());
        let unrelated = Value::builtin_object(OTHER_ZERO_SIZED_OPS, Box::new(()));
        assert!(default_stdio_kind(&unrelated).is_none());
        let buffer = attr(&make_stdout(), "buffer");
        assert!(default_stdio_kind(&buffer).is_none());
    }

    #[test]
    fn text_layer_exposes_the_textiowrapper_surface() {
        for method in [
            "write",
            "writelines",
            "flush",
            "fileno",
            "isatty",
            "read",
            "readline",
            "readlines",
            "readable",
            "writable",
            "seekable",
            "reconfigure",
            "close",
            "detach",
            "tell",
            "seek",
            "truncate",
            "__enter__",
            "__exit__",
        ] {
            assert!(stdio_has_method(method), "{method}");
        }
        assert!(!stdio_has_method("peek"));
    }

    #[test]
    fn stdio_dispatch_still_reaches_the_native_wrapper() {
        let stdout = make_stdout();
        let fd = call(&stdout, "fileno", Vec::new()).expect("stdout.fileno()");
        assert!(matches!(fd.kind(), ValueKind::Int(1)));
        assert_eq!(text_of(&attr(&stdout, "name")), "<stdout>");
        assert_eq!(text_of(&attr(&stdout, "mode")), "w");
    }

    #[test]
    fn startup_configuration_sets_encoding_errors_and_buffering() {
        let config = StdioConfig {
            encoding: "latin-1".to_string(),
            errors: "replace".to_string(),
            buffered: false,
        };
        let stdin = make_std_stream(StdioKind::Stdin, &config);
        let stdout = make_std_stream(StdioKind::Stdout, &config);
        let stderr = make_std_stream(StdioKind::Stderr, &config);
        assert_eq!(text_of(&attr(&stdout, "encoding")), "latin-1");
        assert_eq!(text_of(&attr(&stdout, "errors")), "replace");
        assert_eq!(text_of(&attr(&stdin, "errors")), "replace");
        assert_eq!(text_of(&attr(&stderr, "errors")), "backslashreplace");
        for stream in [&stdin, &stdout, &stderr] {
            assert!(matches!(
                attr(stream, "write_through").kind(),
                ValueKind::Bool(true)
            ));
            assert!(matches!(
                attr(stream, "line_buffering").kind(),
                ValueKind::Bool(false)
            ));
            assert!(attr(stream, "newlines").is_none());
        }
        // Without a buffered layer, stdout's `.buffer` is the raw `FileIO`.
        let raw = attr(&stdout, "buffer");
        let ValueKind::BuiltinObject { ops, .. } = raw.kind() else {
            panic!("buffer must be a builtin object");
        };
        assert_eq!(ops.type_name(), "_io.FileIO");
        let ValueKind::BuiltinObject { ops, .. } = attr(&stdin, "buffer").kind() else {
            panic!("buffer must be a builtin object");
        };
        assert_eq!(ops.type_name(), "_io.BufferedReader");
    }

    #[test]
    fn buffer_layer_is_cached_and_shares_the_closed_flag() {
        let stdout = make_stdout();
        let first = attr(&stdout, "buffer");
        let second = attr(&stdout, "buffer");
        assert!(first.is_identical_to(&second));
        let raw = attr(&first, "raw");
        assert!(raw.is_identical_to(&attr(&first, "raw")));
        assert!(matches!(
            attr(&stdout, "closed").kind(),
            ValueKind::Bool(false)
        ));
        call(&raw, "close", Vec::new()).expect("raw.close()");
        assert!(matches!(
            attr(&stdout, "closed").kind(),
            ValueKind::Bool(true)
        ));
        assert!(matches!(
            attr(&first, "closed").kind(),
            ValueKind::Bool(true)
        ));
        let err = call(&stdout, "write", vec![Value::string("x")]).unwrap_err();
        assert!(err.to_string().contains("I/O operation on closed file."));
    }

    #[test]
    fn reconfigure_updates_settings_and_validates_arguments() {
        let stdout = make_stdout();
        let mut kwargs = IndexMap::new();
        kwargs.insert("errors".to_string(), Value::string("replace"));
        kwargs.insert("line_buffering".to_string(), Value::bool_(true));
        call_stdio_method(&stdout, "reconfigure", Vec::new(), &kwargs, &mut NativeHost)
            .expect("reconfigure");
        assert_eq!(text_of(&attr(&stdout, "errors")), "replace");
        assert_eq!(text_of(&attr(&stdout, "encoding")), "utf-8");
        assert!(matches!(
            attr(&stdout, "line_buffering").kind(),
            ValueKind::Bool(true)
        ));

        let mut kwargs = IndexMap::new();
        kwargs.insert("encoding".to_string(), Value::string("latin-1"));
        call_stdio_method(&stdout, "reconfigure", Vec::new(), &kwargs, &mut NativeHost)
            .expect("reconfigure encoding");
        assert_eq!(text_of(&attr(&stdout, "encoding")), "latin-1");
        assert_eq!(text_of(&attr(&stdout, "errors")), "strict");

        let err = call(&stdout, "reconfigure", vec![Value::string("utf-8")]).unwrap_err();
        assert!(err.to_string().contains("takes no positional arguments"));
        let mut kwargs = IndexMap::new();
        kwargs.insert("newline".to_string(), Value::string("x"));
        let err = call_stdio_method(&stdout, "reconfigure", Vec::new(), &kwargs, &mut NativeHost)
            .unwrap_err();
        assert!(err.to_string().contains("illegal newline value: x"));
        let mut kwargs = IndexMap::new();
        kwargs.insert("bogus".to_string(), Value::none());
        let err = call_stdio_method(&stdout, "reconfigure", Vec::new(), &kwargs, &mut NativeHost)
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("'bogus' is an invalid keyword argument for reconfigure()")
        );
    }

    #[test]
    fn readonly_attributes_reject_assignment() {
        let stdout = make_stdout();
        let ValueKind::BuiltinObject { ops, state } = stdout.kind() else {
            panic!("stdout must be a builtin object");
        };
        let err = ops
            .setattr(state, "encoding", Value::string("x"))
            .unwrap_err();
        assert!(err.to_string().contains("readonly attribute"));
        let err = ops
            .setattr(state, "errors", Value::string("x"))
            .unwrap_err();
        assert!(err.to_string().contains("is not writable"));
        ops.setattr(state, "mode", Value::string("wb"))
            .expect("mode is an instance attribute");
        assert_eq!(text_of(&attr(&stdout, "mode")), "wb");
        ops.setattr(state, "custom", Value::int(3))
            .expect("arbitrary attribute");
        assert!(matches!(attr(&stdout, "custom").kind(), ValueKind::Int(3)));
        delete_stdio_attr(&stdout, "custom").expect("delete custom");
        assert!(ops.getattr(state, "custom").is_none());
    }

    #[test]
    fn default_errors_follow_the_platform_rule() {
        assert_eq!(default_stdio_errors(true), "surrogateescape");
        if cfg!(windows) {
            assert_eq!(default_stdio_errors(false), "surrogateescape");
        }
    }
}
