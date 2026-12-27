//! Native standard streams (`stdio`), `open()` argument validation, and the
//! process-shutdown flush registry.
//!
//! File objects themselves are implemented by the native `_io` module in the
//! `pyrust` crate; this module only holds what that module shares with the
//! rest of the runtime.

use std::cell::RefCell;
#[cfg(windows)]
use std::collections::HashMap;
use std::rc::{Rc, Weak};
#[cfg(windows)]
use std::sync::atomic::{AtomicI64, Ordering};
#[cfg(windows)]
use std::sync::{LazyLock, Mutex};

use pyrust_core::{PyError, Result};

use crate::bytes::decode_bytes;

mod stdio;

pub use stdio::{
    NativeHost, STDIO_OPS, STDIO_TYPE_NAME, StdioConfig, StdioHost, StdioKind, StdioOps,
    StdioState, call_stdio_method, default_stdio_encoding, default_stdio_errors,
    default_stdio_kind, delete_stdio_attr, flush_std_text, is_stdio_ops, make_std_stream,
    make_stderr, make_stdin, make_stdout, readline_std_text, set_std_stream_encoding,
    std_stream_encoding, stdio_has_method, stdio_is_terminal, windows_ansi_encoding,
    write_std_text,
};

/// Options checked by [`validate_open`].
#[derive(Debug, Clone, Copy)]
pub struct FileOpenOptions<'a> {
    pub mode: &'a str,
    pub buffering: i64,
    pub encoding: Option<&'a str>,
    pub errors: Option<&'a str>,
    pub newline: Option<&'a str>,
    pub closefd: bool,
}

/// Normalise an encoding name to the canonical lowercase form used internally.
fn normalise_encoding(enc: &str) -> String {
    enc.to_ascii_lowercase().replace('_', "-")
}

/// Validate an `open()` mode string; returns whether it is binary.
fn parse_mode(mode: &str) -> Result<bool> {
    let mut is_read = false;
    let mut is_write = false;
    let mut is_append = false;
    let mut is_create = false;
    let mut is_plus = false;
    let mut is_binary = false;
    let mut is_text = false;

    for c in mode.chars() {
        let slot = match c {
            'r' => &mut is_read,
            'w' => &mut is_write,
            'a' => &mut is_append,
            'x' => &mut is_create,
            '+' => &mut is_plus,
            'b' => &mut is_binary,
            't' => &mut is_text,
            _ => {
                return Err(PyError::named(
                    "ValueError",
                    format!("invalid mode: '{mode}'"),
                ));
            }
        };
        if *slot {
            return Err(PyError::named(
                "ValueError",
                format!("invalid mode: '{mode}'"),
            ));
        }
        *slot = true;
    }

    if is_binary && is_text {
        return Err(PyError::named(
            "ValueError",
            "can't have text and binary mode at once".to_string(),
        ));
    }

    let primary_count = usize::from(is_read)
        + usize::from(is_write)
        + usize::from(is_append)
        + usize::from(is_create);
    if primary_count != 1 {
        return Err(PyError::named(
            "ValueError",
            "must have exactly one of create/read/write/append mode".to_string(),
        ));
    }

    Ok(is_binary)
}

fn validate_newline(newline: Option<&str>) -> Result<()> {
    match newline {
        None | Some("" | "\n" | "\r" | "\r\n") => Ok(()),
        Some(other) => Err(PyError::named(
            "ValueError",
            format!("illegal newline value: {other}"),
        )),
    }
}

/// Check `opts` the way `open()` does before it touches the filesystem
/// (`mode`, the text-only arguments, `newline`, the encoding name), so a
/// caller creating the file itself (`tempfile`'s opener) raises the same
/// error without creating it.
pub fn validate_open(opts: &FileOpenOptions<'_>) -> Result<()> {
    if parse_mode(opts.mode)? {
        if opts.encoding.is_some() {
            return Err(PyError::named(
                "ValueError",
                "binary mode doesn't take an encoding argument".to_string(),
            ));
        }
        if opts.errors.is_some() {
            return Err(PyError::named(
                "ValueError",
                "binary mode doesn't take an errors argument".to_string(),
            ));
        }
        if opts.newline.is_some() {
            return Err(PyError::named(
                "ValueError",
                "binary mode doesn't take a newline argument".to_string(),
            ));
        }
        return Ok(());
    }

    if opts.buffering == 0 {
        return Err(PyError::named(
            "ValueError",
            "can't have unbuffered text I/O".to_string(),
        ));
    }

    validate_newline(opts.newline)?;

    // `encoding="locale"` (3.10+) asks for the locale encoding, which is UTF-8
    // here (the same mapping `subprocess` uses); any other name is checked up
    // front via decode_bytes so unknown encodings raise LookupError before
    // touching the filesystem.
    if let Some(enc) = opts.encoding
        && normalise_encoding(enc) != "locale"
    {
        decode_bytes(b"", enc, "strict")?;
    }
    Ok(())
}

/// An object with buffered output that [`flush_open_files_at_exit`] writes
/// natively (the `io` module's buffered and text classes), as CPython's
/// shutdown finalizes leaked file objects.  Implementations must not run
/// Python code and must tolerate being called while already borrowed.
pub trait ExitFlush {
    fn flush_at_exit(&self);
}

pyrust_core::gil_local! {
    /// Weak handles to the [`ExitFlush`] objects, oldest first.
    static EXIT_FLUSHES: RefCell<Vec<Weak<dyn ExitFlush>>> = const { RefCell::new(Vec::new()) };
}

/// Record `entry` for the shutdown flush; the handle never keeps it alive.
pub fn register_exit_flush(entry: Weak<dyn ExitFlush>) {
    let _ = EXIT_FLUSHES.try_with(|entries| {
        let mut entries = entries.borrow_mut();
        // Drop dead handles before the Vec would grow (amortized O(1)).
        if entries.len() == entries.capacity() {
            entries.retain(|entry| entry.strong_count() > 0);
        }
        entries.push(entry);
    });
}

/// A synthetic descriptor for a file opened by path (Windows has no CRT
/// descriptor for it), resolvable by [`try_clone_file_by_fd`] and
/// [`lookup_open_file_raw_handle`] until [`unregister_path_fd`].
#[cfg(windows)]
pub fn register_path_fd(file: &std::fs::File) -> i64 {
    use std::os::windows::io::AsRawHandle;
    let fd = NEXT_WIN_FILENO.fetch_add(1, Ordering::Relaxed);
    WIN_FD_HANDLES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(fd, file.as_raw_handle() as usize);
    fd
}

/// Forget a descriptor from [`register_path_fd`] (before its handle closes).
pub fn unregister_path_fd(fd: i64) {
    #[cfg(windows)]
    {
        WIN_FD_HANDLES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&fd);
    }
    #[cfg(not(windows))]
    {
        let _ = fd;
    }
}

/// Flush every native `io` object registered with [`register_exit_flush`], as
/// CPython's shutdown does when it finalizes leaked file objects (#3318).
/// Errors are ignored, as in CPython. Handles stay open: the process is about
/// to exit, and leaving them open means no fd (e.g. a wrapped stderr) is
/// closed before the caller prints a pending traceback.
pub fn flush_open_files_at_exit() {
    // Newest first: a text wrapper hands its pending text to its buffer
    // before the buffer writes to the raw file.
    let live: Vec<Rc<dyn ExitFlush>> = EXIT_FLUSHES
        .try_with(|entries| {
            entries
                .borrow()
                .iter()
                .rev()
                .filter_map(Weak::upgrade)
                .collect()
        })
        .unwrap_or_default();
    for entry in live {
        entry.flush_at_exit();
    }
}

#[cfg(windows)]
static NEXT_WIN_FILENO: AtomicI64 = AtomicI64::new(20_000);
#[cfg(windows)]
static WIN_FD_HANDLES: LazyLock<Mutex<HashMap<i64, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Clone the underlying `std::fs::File` for a Windows descriptor from
/// [`register_path_fd`]. Returns `None` on non-Windows or if unknown.
pub fn try_clone_file_by_fd(fd: i64) -> Option<std::io::Result<std::fs::File>> {
    #[cfg(windows)]
    {
        use std::os::windows::io::{BorrowedHandle, RawHandle};
        let table = WIN_FD_HANDLES.lock().unwrap_or_else(|e| e.into_inner());
        let &raw = table.get(&fd)?;
        // SAFETY: `WIN_FD_HANDLES` only retains raw handles that the registrant
        // keeps open until it calls `unregister_path_fd` (before closing).
        let borrowed = unsafe { BorrowedHandle::borrow_raw(raw as RawHandle) };
        Some(borrowed.try_clone_to_owned().map(std::fs::File::from))
    }
    #[cfg(not(windows))]
    {
        let _ = fd;
        None
    }
}

/// Look up the borrowed raw Windows `HANDLE` for a synthetic fd returned by
/// `open(path).fileno()`. Returns `None` once the file is closed or dropped.
#[cfg(windows)]
pub fn lookup_open_file_raw_handle(fd: i64) -> Option<isize> {
    let table = WIN_FD_HANDLES.lock().unwrap_or_else(|e| e.into_inner());
    table.get(&fd).map(|&raw| raw as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Probe(std::cell::Cell<u32>);

    impl ExitFlush for Probe {
        fn flush_at_exit(&self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn shutdown_flush_reaches_registered_live_entries_only() {
        let live = Rc::new(Probe(std::cell::Cell::new(0)));
        let dead = Rc::new(Probe(std::cell::Cell::new(0)));
        register_exit_flush(Rc::downgrade(&live) as Weak<dyn ExitFlush>);
        register_exit_flush(Rc::downgrade(&dead) as Weak<dyn ExitFlush>);
        drop(dead);
        flush_open_files_at_exit();
        assert_eq!(live.0.get(), 1);
    }

    #[test]
    fn validate_open_matches_open_errors() {
        let ok = |mode, enc, nl| {
            validate_open(&FileOpenOptions {
                mode,
                buffering: -1,
                encoding: enc,
                errors: None,
                newline: nl,
                closefd: true,
            })
        };
        assert!(ok("r", None, None).is_ok());
        assert!(ok("rb", None, None).is_ok());
        assert!(ok("rb", Some("utf-8"), None).is_err());
        assert!(ok("rw", None, None).is_err());
        assert!(ok("r", None, Some("x")).is_err());
        assert!(ok("r", Some("no-such-codec"), None).is_err());
    }
}
