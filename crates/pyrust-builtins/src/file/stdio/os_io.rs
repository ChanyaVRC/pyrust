//! The process standard handles under the stream layers.
//!
//! Writes go through Rust's `std::io::stdout()` / `stderr()`.  `print()`'s
//! native fast path uses the same handles, so every layer's output keeps
//! program order.  Reads share `std::io::stdin()`'s buffer, so text and
//! binary reads of stdin consume one byte sequence.

use std::io::{BufRead, IsTerminal, Read, Write};

use pyrust_core::{PyError, Result};

use super::StdioKind;

fn io_error(error: &std::io::Error) -> PyError {
    PyError::from_io_error(error, None)
}

/// On a Windows console, Rust's handles reject bytes that are not UTF-8.
/// `_WindowsConsoleIO` decodes such output with replacement characters, so
/// the lossy text is written instead.
#[cfg(windows)]
fn console_safe(kind: StdioKind, data: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if std::str::from_utf8(data).is_err() && is_terminal(kind) {
        return std::borrow::Cow::Owned(String::from_utf8_lossy(data).into_owned().into_bytes());
    }
    std::borrow::Cow::Borrowed(data)
}

#[cfg(not(windows))]
fn console_safe(_kind: StdioKind, data: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    std::borrow::Cow::Borrowed(data)
}

/// Write `pieces` to the stdout or stderr handle, then flush it when `flush`
/// is set.  `utf8` promises the pieces are UTF-8, which skips the console
/// check.  Write errors are ignored, as the previous stdio writers did.
pub(super) fn write_pieces<P: AsRef<[u8]>>(kind: StdioKind, pieces: &[P], flush: bool, utf8: bool) {
    fn emit<P: AsRef<[u8]>>(
        out: &mut dyn Write,
        kind: StdioKind,
        pieces: &[P],
        flush: bool,
        utf8: bool,
    ) {
        for piece in pieces {
            let piece = piece.as_ref();
            let _ = if utf8 {
                out.write_all(piece)
            } else {
                out.write_all(&console_safe(kind, piece))
            };
        }
        if flush {
            let _ = out.flush();
        }
    }
    match kind {
        StdioKind::Stdout => emit(&mut std::io::stdout().lock(), kind, pieces, flush, utf8),
        StdioKind::Stderr => emit(&mut std::io::stderr().lock(), kind, pieces, flush, utf8),
        StdioKind::Stdin => {}
    }
}

/// Flush the stdout or stderr handle.
pub(super) fn flush(kind: StdioKind) {
    match kind {
        StdioKind::Stdout => {
            let _ = std::io::stdout().flush();
        }
        StdioKind::Stderr => {
            let _ = std::io::stderr().flush();
        }
        StdioKind::Stdin => {}
    }
}

/// `os.isatty(fd)` for the channel's handle.
pub(super) fn is_terminal(kind: StdioKind) -> bool {
    match kind {
        StdioKind::Stdin => std::io::stdin().is_terminal(),
        StdioKind::Stdout => std::io::stdout().is_terminal(),
        StdioKind::Stderr => std::io::stderr().is_terminal(),
    }
}

/// One line of stdin, up to and including `\n` (empty at end of file).
pub(super) fn read_line() -> Result<Vec<u8>> {
    let mut line = Vec::new();
    std::io::stdin()
        .lock()
        .read_until(b'\n', &mut line)
        .map_err(|e| io_error(&e))?;
    Ok(line)
}

/// Up to `limit` bytes of one stdin line (`BufferedReader.readline(limit)`).
pub(super) fn read_line_limited(limit: usize) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
    while line.len() < limit {
        let available = lock.fill_buf().map_err(|e| io_error(&e))?;
        if available.is_empty() {
            break;
        }
        let room = limit - line.len();
        let window = &available[..available.len().min(room)];
        let (take, done) = match window.iter().position(|&b| b == b'\n') {
            Some(at) => (at + 1, true),
            None => (window.len(), false),
        };
        line.extend_from_slice(&window[..take]);
        lock.consume(take);
        if done {
            break;
        }
    }
    Ok(line)
}

/// The rest of stdin.
pub(super) fn read_to_end() -> Result<Vec<u8>> {
    let mut data = Vec::new();
    std::io::stdin()
        .lock()
        .read_to_end(&mut data)
        .map_err(|e| io_error(&e))?;
    Ok(data)
}

/// Up to `n` bytes of stdin, stopping early only at end of file
/// (`BufferedReader.read(n)`).
pub(super) fn read_exact_or_eof(n: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    std::io::stdin()
        .lock()
        .take(n as u64)
        .read_to_end(&mut data)
        .map_err(|e| io_error(&e))?;
    Ok(data)
}

/// At most one fill of the stdin buffer: up to `n` bytes (all buffered bytes
/// for `None`) without waiting for more (`read1`).
pub(super) fn read_once(n: Option<usize>) -> Result<Vec<u8>> {
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
    let available = lock.fill_buf().map_err(|e| io_error(&e))?;
    let take = n.map_or(available.len(), |n| n.min(available.len()));
    let data = available[..take].to_vec();
    lock.consume(take);
    Ok(data)
}

/// The buffered stdin bytes, filling the buffer once if it is empty
/// (`peek`).
pub(super) fn peek() -> Result<Vec<u8>> {
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
    let available = lock.fill_buf().map_err(|e| io_error(&e))?;
    Ok(available.to_vec())
}

/// Fill `target` from stdin: completely unless end of file comes first, or
/// with one buffer fill when `once` (`readinto1`).
pub(super) fn read_into(target: &mut [u8], once: bool) -> Result<usize> {
    let stdin = std::io::stdin();
    let mut lock = stdin.lock();
    let mut filled = 0usize;
    while filled < target.len() {
        let available = lock.fill_buf().map_err(|e| io_error(&e))?;
        if available.is_empty() {
            break;
        }
        let take = available.len().min(target.len() - filled);
        target[filled..filled + take].copy_from_slice(&available[..take]);
        lock.consume(take);
        filled += take;
        if once {
            break;
        }
    }
    Ok(filled)
}
