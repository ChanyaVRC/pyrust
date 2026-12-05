pub use pyrust_core::{
    PyError, PyErrorKind, Result, SyntaxErrorInfo, SyntaxErrorPending, SyntaxTextRule,
};

/// Message of the `PyError::Runtime` that `exec_program_with_linenos` returns
/// once an uncaught exception has already been reported through a replaced
/// `sys.excepthook` (CPython's `PyErr_PrintEx`).  The process still exits with
/// status 1, but the CLI must not print a second traceback for it.
pub const UNCAUGHT_ALREADY_REPORTED: &str = "\u{0}uncaught-exception-already-reported";

/// Print an error that escaped to the CLI, skipping errors whose report was
/// already delivered by `sys.excepthook` ([`UNCAUGHT_ALREADY_REPORTED`]).
///
/// `PyError::Runtime` carries a fully formatted message (for example the
/// traceback text), so it is printed raw rather than through `Display`.
pub fn print_escaped_error(err: &PyError) {
    match err.kind() {
        PyErrorKind::Runtime(msg) if msg == UNCAUGHT_ALREADY_REPORTED => {}
        PyErrorKind::Runtime(msg) => eprint_line(msg),
        other => eprint_line(&other.to_string()),
    }
}

/// Print `text` and a line end to stderr the way CPython's default
/// `sys.stderr` writes it: on Windows its text layer has `newline=None`, so
/// every `\n` goes out as `\r\n`; elsewhere text is written unchanged.
pub fn eprint_line(text: &str) {
    if cfg!(windows) {
        let mut translated = text.replace('\n', "\r\n");
        translated.push_str("\r\n");
        eprint!("{translated}");
    } else {
        eprintln!("{text}");
    }
}
