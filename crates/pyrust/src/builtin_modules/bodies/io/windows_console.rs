//! `_io._WindowsConsoleIO`: the raw console stream class CPython's `io`
//! publishes on Windows, so `isinstance(stream, io._WindowsConsoleIO)` (pytest's
//! capture) works.
//!
//! shortcut: pyrust's own stdio never uses it and it cannot open a console
//! handle, so `__init__` only reproduces CPython's argument errors and then
//! refuses like a non-console file; upgrade if console I/O is ever ported.

use crate::builtin_modules::bz2::support::str_text;
use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

/// `_WindowsConsoleIO(file, mode='r', closefd=True, opener=None)`.
pub(super) fn init(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut slots = crate::builtin_modules::json::args::parse_c(
        "_WindowsConsoleIO",
        &["file", "mode", "closefd", "opener"],
        1,
        args.get(1..).unwrap_or_default(),
    )?;
    if slots[0]
        .as_ref()
        .and_then(Value::as_int)
        .is_some_and(|fd| fd < 0)
    {
        return Err(PyError::named(
            "ValueError",
            "negative file descriptor".to_string(),
        ));
    }
    let mode = slots[1]
        .take()
        .and_then(|v| str_text(&v))
        .unwrap_or_else(|| "r".to_string());
    let message = match mode.as_str() {
        "r" => "Cannot open console output buffer for reading".to_string(),
        "w" => "Cannot open console input buffer for writing".to_string(),
        _ => format!("invalid mode: {mode}"),
    };
    Err(PyError::named("ValueError", message))
}
