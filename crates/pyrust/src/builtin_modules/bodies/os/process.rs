//! Process & system control operations exposed by `os`:
//! `system`, `popen` (`_wrap_close`), `kill`, `waitpid`,
//! `waitstatus_to_exitcode`, `abort`, `umask`, `getlogin`, `times`,
//! `exec*` (`execv`/`execve`/`execl`/`execle`/`execlp`/`execlpe`/`execvp`/`execvpe`),
//! and `spawn*` (`spawnv`/`spawnve`/`spawnl`/`spawnle`, plus Unix `spawnvp*`/`spawnlp*`).

use std::cell::RefCell;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::rc::Rc;

use crate::builtin_modules::genericpath::ops as gp;
use crate::builtin_modules::macros::native_state::set_native_state;
use crate::error::{PyError, PyErrorKind, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

use super::environment;
use super::result_types::make_times_result;

// ── Process creation mode constants (`P_*`) ──────────────────────────────────

pub(super) const P_WAIT: i64 = 0;
pub(super) const P_NOWAIT: i64 = 1;
#[cfg(windows)]
pub(super) const P_OVERLAY: i64 = 2;
#[cfg(windows)]
pub(super) const P_NOWAITO: i64 = 3;
#[cfg(not(windows))]
pub(super) const P_NOWAITO: i64 = 1;
#[cfg(windows)]
pub(super) const P_DETACH: i64 = 4;

fn shell_command(cmd: &str) -> Command {
    #[cfg(windows)]
    {
        let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        let mut c = Command::new(comspec);
        c.args(["/c", cmd]);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", cmd]);
        c
    }
}

fn exit_status_to_wait_code(status: ExitStatus) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.into_raw() as i64
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(1) as i64
    }
}

/// CPython: `os.system(command)` -> int exit/wait status.
pub(super) fn system(interp: &mut Interpreter, command: &str) -> Result<Value> {
    interp.emit_audit_event_with("os.system", |_| Ok([Value::string(command)]))?;
    let status = shell_command(command)
        .status()
        .map_err(|e| PyError::from_io_error(&e, None))?;
    Ok(Value::int(exit_status_to_wait_code(status)))
}

// ── os.popen (`_wrap_close`) ─────────────────────────────────────────────────

enum PopenStream {
    Reader(BufReader<ChildStdout>),
    Writer(ChildStdin),
}

pub(super) struct PopenStreamState {
    child: Option<Child>,
    stream: Option<PopenStream>,
    mode: String,
    closed: bool,
    /// Decoded, newline-normalised characters read ahead but not yet returned.
    pending: String,
    /// Trailing bytes of an incomplete UTF-8 sequence awaiting the next chunk.
    carry: Vec<u8>,
    /// The last decoded character was `\r`; whether it is `\n` or `\r\n` is
    /// decided by the next chunk.
    pending_cr: bool,
    eof: bool,
}

fn closed_pipe_error() -> PyError {
    PyError::named("ValueError", "I/O operation on closed file.".to_string())
}

pub(super) fn popen_open(
    interp: &mut Interpreter,
    cmd: &str,
    mode: &str,
    buffering: i64,
) -> Result<Value> {
    if mode != "r" && mode != "w" {
        return Err(PyError::named(
            "ValueError",
            format!("invalid mode {mode:?}"),
        ));
    }
    if buffering == 0 || buffering < -1 {
        return Err(PyError::named(
            "ValueError",
            format!("invalid buffering size {buffering}"),
        ));
    }
    let mut command = shell_command(cmd);
    let mut child = if mode == "r" {
        command
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| PyError::from_io_error(&e, None))?
    } else {
        command
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| PyError::from_io_error(&e, None))?
    };

    let stream = if mode == "r" {
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PyError::runtime("os.popen: failed to capture stdout".to_string()))?;
        PopenStream::Reader(BufReader::new(stdout))
    } else {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PyError::runtime("os.popen: failed to capture stdin".to_string()))?;
        PopenStream::Writer(stdin)
    };

    let os_mod = interp.load_module("os")?;
    let cls_val = interp.get_attr(&os_mod, "_wrap_close")?;
    let cls = match cls_val.kind() {
        ValueKind::PyClass(rc) => Rc::clone(rc),
        _ => {
            return Err(PyError::runtime(
                "internal: os._wrap_close is not a class".to_string(),
            ));
        }
    };
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(
        &inst,
        PopenStreamState {
            child: Some(child),
            stream: Some(stream),
            mode: mode.to_string(),
            closed: false,
            pending: String::new(),
            carry: Vec::new(),
            pending_cr: false,
            eof: false,
        },
    )?;
    Ok(inst)
}

fn normalize_newlines(s: String) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s
    }
}

/// Append `data` to `out`, carrying a trailing incomplete UTF-8 sequence over
/// to the next call; invalid bytes become U+FFFD.
fn decode_utf8_chunk(carry: &mut Vec<u8>, data: &[u8], out: &mut String) {
    let mut bytes = std::mem::take(carry);
    bytes.extend_from_slice(data);
    let mut rest = bytes.as_slice();
    while let Err(error) = std::str::from_utf8(rest) {
        let (valid, after) = rest.split_at(error.valid_up_to());
        out.push_str(&String::from_utf8_lossy(valid));
        match error.error_len() {
            Some(len) => {
                out.push('\u{fffd}');
                rest = &after[len..];
            }
            None => {
                carry.extend_from_slice(after);
                return;
            }
        }
    }
    out.push_str(&String::from_utf8_lossy(rest));
}

impl PopenStreamState {
    /// Decode pipe output into `pending` until `stop` or EOF. `stop` sees the
    /// buffered text once, then only each newly decoded chunk, so a long line
    /// is scanned once rather than once per chunk.
    fn fill(&mut self, mut stop: impl FnMut(&str) -> bool) -> Result<()> {
        let Some(PopenStream::Reader(reader)) = self.stream.as_mut() else {
            return Ok(());
        };
        if stop(&self.pending) {
            return Ok(());
        }
        while !self.eof {
            let chunk = reader
                .fill_buf()
                .map_err(|e| PyError::from_io_error(&e, None))?;
            let mut text = String::new();
            if std::mem::take(&mut self.pending_cr) {
                text.push('\r');
            }
            let consumed = chunk.len();
            if consumed == 0 {
                self.eof = true;
                text.push_str(&String::from_utf8_lossy(&self.carry));
                self.carry.clear();
            } else {
                decode_utf8_chunk(&mut self.carry, chunk, &mut text);
                if text.ends_with('\r') {
                    text.pop();
                    self.pending_cr = true;
                }
            }
            reader.consume(consumed);
            let text = normalize_newlines(text);
            self.pending.push_str(&text);
            if stop(&text) {
                break;
            }
        }
        Ok(())
    }

    /// Remove and return the first `end` bytes of `pending`.
    fn take_pending(&mut self, end: usize) -> Value {
        Value::string(self.pending.drain(..end).collect::<String>())
    }

    fn ensure_readable(&self) -> Result<()> {
        if self.closed {
            return Err(closed_pipe_error());
        }
        match self.stream {
            Some(PopenStream::Reader(_)) => Ok(()),
            _ => Err(PyError::named(
                "io.UnsupportedOperation",
                "not readable".to_string(),
            )),
        }
    }
}

pub(super) fn popen_read(st: &mut PopenStreamState, size: Option<i64>) -> Result<Value> {
    st.ensure_readable()?;
    match size {
        None | Some(..0) => {
            st.fill(|_| false)?;
            Ok(Value::string(std::mem::take(&mut st.pending)))
        }
        Some(n) => {
            // Probe only: an unallocatable `n` is a MemoryError, as in CPython.
            Vec::<u8>::new()
                .try_reserve_exact(n as usize)
                .map_err(|_| PyError::named("MemoryError", String::new()))?;
            let n = n as usize;
            let mut chars = 0;
            st.fill(|new| {
                chars += new.chars().take(n.saturating_sub(chars)).count();
                chars >= n
            })?;
            let end = st
                .pending
                .char_indices()
                .nth(n)
                .map_or(st.pending.len(), |(i, _)| i);
            Ok(st.take_pending(end))
        }
    }
}

pub(super) fn popen_readline(st: &mut PopenStreamState, size: Option<i64>) -> Result<Value> {
    st.ensure_readable()?;
    let limit = size.filter(|&n| n >= 0).map(|n| n as usize);
    let mut chars = 0;
    st.fill(|new| {
        new.contains('\n')
            || limit.is_some_and(|limit| {
                chars += new.chars().take(limit.saturating_sub(chars)).count();
                chars >= limit
            })
    })?;
    let line_end = st.pending.find('\n').map_or(st.pending.len(), |i| i + 1);
    let end = limit.map_or(line_end, |limit| {
        st.pending
            .char_indices()
            .nth(limit)
            .map_or(line_end, |(i, _)| i.min(line_end))
    });
    Ok(st.take_pending(end))
}

pub(super) fn popen_readlines(st: &mut PopenStreamState) -> Result<Value> {
    if st.closed {
        return Err(closed_pipe_error());
    }
    let mut out = Vec::new();
    loop {
        let line = popen_readline(st, None)?;
        if line.as_str().is_some_and(str::is_empty) {
            break;
        }
        out.push(line);
    }
    Ok(Value::list(out))
}

pub(super) fn popen_next(st: &mut PopenStreamState) -> Result<Value> {
    let line = popen_readline(st, None)?;
    if line.as_str().is_some_and(str::is_empty) {
        Err(PyError::named("StopIteration", String::new()))
    } else {
        Ok(line)
    }
}

pub(super) fn popen_write(st: &mut PopenStreamState, data: &str) -> Result<Value> {
    if st.closed {
        return Err(closed_pipe_error());
    }
    let Some(PopenStream::Writer(writer)) = st.stream.as_mut() else {
        return Err(PyError::named(
            "io.UnsupportedOperation",
            "not writable".to_string(),
        ));
    };
    writer
        .write_all(data.as_bytes())
        .map_err(|e| PyError::from_io_error(&e, None))?;
    Ok(Value::int(data.chars().count() as i64))
}

pub(super) fn popen_flush(st: &mut PopenStreamState) -> Result<Value> {
    if st.closed {
        return Err(closed_pipe_error());
    }
    if let Some(PopenStream::Writer(writer)) = st.stream.as_mut() {
        writer
            .flush()
            .map_err(|e| PyError::from_io_error(&e, None))?;
    }
    Ok(Value::none())
}

pub(super) fn popen_close(st: &mut PopenStreamState) -> Result<Value> {
    if st.closed {
        return Ok(Value::none());
    }
    // Close pipe before waiting on child so writer EOF reaches child cleanly.
    if let Some(PopenStream::Writer(mut writer)) = st.stream.take() {
        let _ = writer.flush();
    } else {
        st.stream = None;
    }
    st.closed = true;
    let Some(mut child) = st.child.take() else {
        return Ok(Value::none());
    };
    let status = child.wait().map_err(|e| PyError::from_io_error(&e, None))?;
    let code = exit_status_to_wait_code(status);
    if code == 0 {
        Ok(Value::none())
    } else {
        Ok(Value::int(code))
    }
}

pub(super) fn popen_is_closed(st: &PopenStreamState) -> Value {
    Value::bool_(st.closed)
}

pub(super) fn popen_mode(st: &PopenStreamState) -> Value {
    Value::string(&st.mode)
}

pub(super) fn popen_readable(st: &PopenStreamState) -> Result<Value> {
    if st.closed {
        return Err(closed_pipe_error());
    }
    Ok(Value::bool_(st.mode == "r"))
}

pub(super) fn popen_writable(st: &PopenStreamState) -> Result<Value> {
    if st.closed {
        return Err(closed_pipe_error());
    }
    Ok(Value::bool_(st.mode == "w"))
}

// ── kill / waitpid / waitstatus_to_exitcode / abort / umask / getlogin / times ─

pub(super) fn kill(interp: &mut Interpreter, pid: i64, sig: i64) -> Result<Value> {
    interp.emit_audit_event_with("os.kill", |_| Ok([Value::int(pid), Value::int(sig)]))?;
    #[cfg(unix)]
    {
        // SAFETY: standard POSIX `kill`.
        if unsafe { libc::kill(pid as libc::pid_t, sig as libc::c_int) } < 0 {
            return Err(PyError::from_io_error(
                &std::io::Error::last_os_error(),
                None,
            ));
        }
        Ok(Value::none())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
            TerminateProcess,
        };
        const STILL_ACTIVE: u32 = 259;

        if pid <= 0 {
            return Err(PyError::named("OSError", "Invalid process id".to_string()));
        }
        if sig == 0 {
            // SAFETY: checks whether process exists and is still active.
            unsafe {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
                if handle.is_null() {
                    return Err(PyError::from_io_error(
                        &std::io::Error::last_os_error(),
                        None,
                    ));
                }
                let mut code: u32 = 0;
                let ok = GetExitCodeProcess(handle, &mut code);
                CloseHandle(handle);
                if ok == 0 || code != STILL_ACTIVE {
                    return Err(PyError::named(
                        "ProcessLookupError",
                        format!("process {pid} does not exist"),
                    ));
                }
            }
            return Ok(Value::none());
        }
        // SAFETY: opens process with terminate rights and terminates it.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid as u32);
            if handle.is_null() {
                return Err(PyError::from_io_error(
                    &std::io::Error::last_os_error(),
                    None,
                ));
            }
            let ok = TerminateProcess(handle, sig as u32);
            let err = std::io::Error::last_os_error();
            CloseHandle(handle);
            if ok == 0 {
                return Err(PyError::from_io_error(&err, None));
            }
        }
        Ok(Value::none())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (pid, sig);
        Err(PyError::named(
            "NotImplementedError",
            "os.kill is not supported on this platform".to_string(),
        ))
    }
}

pub(super) fn waitpid(pid: i64, options: i64) -> Result<Value> {
    #[cfg(unix)]
    {
        let mut status: libc::c_int = 0;
        // SAFETY: `status` is a valid out pointer for `waitpid`.
        let ret = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, options as libc::c_int) };
        if ret < 0 {
            return Err(PyError::from_io_error(
                &std::io::Error::last_os_error(),
                None,
            ));
        }
        Ok(Value::tuple(vec![
            Value::int(ret as i64),
            Value::int(status as i64),
        ]))
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, INFINITE, WaitForSingleObject,
        };
        // CPython on Windows calls UCRT `_cwait(&status, pid, options)`, where
        // `pid` is a Win32 process HANDLE returned by `os.spawn*(P_NOWAIT, ...)`
        // and `options` is ignored.
        let _ = options;
        if pid <= 0 {
            return Err(crt_errno_to_py(10, None));
        }
        let handle = pid as usize as HANDLE;
        // SAFETY: `handle` is validated by `WaitForSingleObject`; invalid
        // handles return `WAIT_FAILED` without crashing.
        unsafe {
            let wait_res = WaitForSingleObject(handle, INFINITE);
            if wait_res == WAIT_FAILED {
                return Err(crt_errno_to_py(10, None));
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            let err = std::io::Error::last_os_error();
            CloseHandle(handle);
            if ok == 0 {
                return Err(PyError::from_io_error(&err, None));
            }
            Ok(Value::tuple(vec![
                Value::int(pid),
                Value::int((exit_code as i64) << 8),
            ]))
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (pid, options);
        Err(PyError::named(
            "NotImplementedError",
            "os.waitpid is not supported on this platform".to_string(),
        ))
    }
}

pub(super) fn waitstatus_to_exitcode(status: i64) -> Result<Value> {
    #[cfg(unix)]
    {
        if status < i32::MIN as i64 || status > i32::MAX as i64 {
            return Err(PyError::named(
                "OverflowError",
                "Python int too large to convert to C int".to_string(),
            ));
        }
        let st = status as libc::c_int;
        if libc::WIFEXITED(st) {
            Ok(Value::int(libc::WEXITSTATUS(st) as i64))
        } else if libc::WIFSIGNALED(st) {
            let sig = libc::WTERMSIG(st);
            if sig <= 0 {
                return Err(PyError::named(
                    "ValueError",
                    format!("invalid wait status: {status}"),
                ));
            }
            Ok(Value::int(-(sig as i64)))
        } else if libc::WIFSTOPPED(st) {
            Err(PyError::named(
                "ValueError",
                format!(
                    "process stopped by delivery of signal {}",
                    libc::WSTOPSIG(st)
                ),
            ))
        } else {
            Err(PyError::named(
                "ValueError",
                format!("invalid wait status: {status}"),
            ))
        }
    }
    #[cfg(windows)]
    {
        if status < 0 {
            return Err(PyError::named(
                "OverflowError",
                "can't convert negative int to unsigned".to_string(),
            ));
        }
        if status > u32::MAX as i64 {
            return Err(PyError::named(
                "OverflowError",
                "Python int too large to convert to C unsigned long".to_string(),
            ));
        }
        let exitcode = (status as u32) >> 8;
        Ok(Value::int(exitcode as i64))
    }
    #[cfg(not(any(unix, windows)))]
    {
        if status < 0 {
            return Err(PyError::named(
                "ValueError",
                format!("invalid wait status: {status}"),
            ));
        }
        Ok(Value::int(status >> 8))
    }
}

pub(super) fn abort() -> Result<Value> {
    std::process::abort()
}

#[cfg(windows)]
pub(super) fn os_exit(status: i64) -> Result<Value> {
    let code = i32::try_from(status).map_err(|_| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C int".to_string(),
        )
    })?;
    unsafe extern "C" {
        fn _exit(status: std::ffi::c_int) -> !;
    }
    // SAFETY: MSVCRT `_exit` terminates the current process immediately
    // without flushing stdio buffers or running cleanup handlers.
    unsafe { _exit(code) }
}

pub(super) fn umask(mask: i64) -> Result<Value> {
    #[cfg(unix)]
    {
        // SAFETY: `umask` is always safe and returns the previous mask.
        let prev = unsafe { libc::umask(mask as libc::mode_t) };
        Ok(Value::int(prev as i64))
    }
    #[cfg(windows)]
    {
        unsafe extern "C" {
            fn _umask(pmode: i32) -> i32;
        }
        // SAFETY: UCRT `_umask` validates mask bits and returns the previous mask.
        let prev = unsafe { _umask((mask & 0o600) as i32) };
        if prev < 0 {
            return Err(PyError::named("OSError", "Invalid argument".to_string()));
        }
        Ok(Value::int(prev as i64))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = mask;
        Ok(Value::int(0))
    }
}

pub(super) fn getlogin() -> Result<Value> {
    #[cfg(unix)]
    {
        use std::ffi::CStr;
        // SAFETY: `getlogin` returns NULL or a NUL-terminated static string.
        let ptr = unsafe { libc::getlogin() };
        if !ptr.is_null() {
            let name = unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned();
            return Ok(Value::string(name));
        }
        Err(PyError::from_io_error(
            &std::io::Error::last_os_error(),
            None,
        ))
    }
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;

        let mut buf = vec![0u16; 257];
        let mut len: u32 = buf.len() as u32;
        // SAFETY: `buf` has length `len`; on success `len` includes the NUL terminator.
        let ok = unsafe { GetUserNameW(buf.as_mut_ptr(), &mut len) };
        if ok != 0 && len > 0 {
            let name = OsString::from_wide(&buf[..(len as usize - 1)])
                .to_string_lossy()
                .into_owned();
            return Ok(Value::string(name));
        }
        if let Ok(user) = std::env::var("USERNAME") {
            return Ok(Value::string(user));
        }
        Err(PyError::from_io_error(
            &std::io::Error::last_os_error(),
            None,
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(PyError::named(
            "OSError",
            "getlogin is not supported on this platform".to_string(),
        ))
    }
}

pub(super) fn times() -> Result<Value> {
    #[cfg(unix)]
    {
        // SAFETY: `times` fills a zero-initialized `tms` struct and returns clock ticks.
        let mut tms: libc::tms = unsafe { std::mem::zeroed() };
        let ticks = unsafe { libc::times(&mut tms) };
        if ticks == (-1_i64 as libc::clock_t) {
            return Err(PyError::from_io_error(
                &std::io::Error::last_os_error(),
                None,
            ));
        }
        let clk_tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let divisor = if clk_tck > 0 { clk_tck as f64 } else { 100.0 };
        Ok(make_times_result(
            tms.tms_utime as f64 / divisor,
            tms.tms_stime as f64 / divisor,
            tms.tms_cutime as f64 / divisor,
            tms.tms_cstime as f64 / divisor,
            ticks as f64 / divisor,
        ))
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

        fn ft_secs(ft: FILETIME) -> f64 {
            let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
            (ticks as f64) / 10_000_000.0
        }

        // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; all FILETIME
        // out-pointers are valid stack structs.
        unsafe {
            let mut creation: FILETIME = std::mem::zeroed();
            let mut exit: FILETIME = std::mem::zeroed();
            let mut kernel: FILETIME = std::mem::zeroed();
            let mut user: FILETIME = std::mem::zeroed();
            if GetProcessTimes(
                GetCurrentProcess(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            ) == 0
            {
                return Err(PyError::from_io_error(
                    &std::io::Error::last_os_error(),
                    None,
                ));
            }
            Ok(make_times_result(
                ft_secs(user),
                ft_secs(kernel),
                0.0,
                0.0,
                0.0,
            ))
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok(make_times_result(0.0, 0.0, 0.0, 0.0, 0.0))
    }
}

// ── exec* and spawn* helpers ─────────────────────────────────────────────────

#[cfg(windows)]
fn crt_errno_to_py(errno: i32, filename: Option<&str>) -> PyError {
    let (class_name, msg): (&'static str, &'static str) = match errno {
        2 => ("FileNotFoundError", "No such file or directory"),
        7 => ("OSError", "Arg list too long"),
        8 => ("OSError", "Exec format error"),
        9 => ("OSError", "Bad file descriptor"),
        10 => ("ChildProcessError", "No child processes"),
        11 => ("BlockingIOError", "Resource temporarily unavailable"),
        12 => ("OSError", "Not enough space"),
        13 => ("PermissionError", "Permission denied"),
        17 => ("FileExistsError", "File exists"),
        20 => ("NotADirectoryError", "Not a directory"),
        21 => ("IsADirectoryError", "Is a directory"),
        22 => ("OSError", "Invalid argument"),
        _ => ("OSError", "OS error"),
    };
    PyError::new(PyErrorKind::OsError {
        class_name,
        errno: errno as i64,
        strerror: msg.to_string(),
        filename: filename.map(str::to_owned),
        filename2: None,
        winerror: None,
    })
}

fn flush_std_streams() {
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
}

/// Extract a list or tuple of path/string arguments (`argv`).
fn extract_argv_list(
    interp: &mut Interpreter,
    argv: &Value,
    fn_name: &str,
) -> Result<Vec<OsString>> {
    let items: Vec<Value> = match argv.kind() {
        ValueKind::List(l) => l.clone(),
        ValueKind::Tuple(t) => t.to_vec(),
        _ => {
            return Err(PyError::named(
                "TypeError",
                format!("{fn_name}() arg 2 must be a tuple or list"),
            ));
        }
    };
    extract_argv_slice(interp, &items, fn_name)
}

fn extract_argv_slice(
    interp: &mut Interpreter,
    items: &[Value],
    fn_name: &str,
) -> Result<Vec<OsString>> {
    if items.is_empty() {
        return Err(PyError::named(
            "ValueError",
            format!("{fn_name}() arg 2 cannot be empty"),
        ));
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let pv = gp::fspath_resolve(interp, item).map_err(|_| {
            PyError::named(
                "TypeError",
                format!("{fn_name}() arg 2 must contain only strings"),
            )
        })?;
        let pb = pv.to_path_buf().map_err(|_| {
            PyError::named(
                "TypeError",
                format!("{fn_name}() arg 2 must contain only strings"),
            )
        })?;
        out.push(pb.into_os_string());
    }
    if out[0].is_empty() {
        return Err(PyError::named(
            "ValueError",
            format!("{fn_name}() arg 2 first element cannot be empty"),
        ));
    }
    Ok(out)
}

/// Extract an environment mapping (`dict`, `os.environ`, or any mapping with
/// `.keys()` and `__getitem__`) into `(key, value)` `OsString` pairs.
fn extract_env_pairs(interp: &mut Interpreter, env: &Value) -> Result<Vec<(OsString, OsString)>> {
    let keys_fn = interp.get_attr(env, "keys")?;
    let keys_obj = interp.call_function_expanded(keys_fn, &[])?;
    let keys = interp.collect_iterable(&keys_obj)?;
    let getitem_fn = interp.get_attr(env, "__getitem__")?;
    let mut raw_pairs: Vec<(Value, Value)> = Vec::with_capacity(keys.len());
    for k in keys {
        let v = interp.call_function_expanded(
            getitem_fn.clone(),
            &[ExpandedCallArg {
                name: None,
                value: k.clone(),
            }],
        )?;
        raw_pairs.push((k, v));
    }

    let mut pairs = Vec::with_capacity(raw_pairs.len());
    for (k_val, v_val) in raw_pairs {
        let k_pv = gp::fspath_resolve(interp, &k_val)?;
        let v_pv = gp::fspath_resolve(interp, &v_val)?;
        let k_pb = k_pv.to_path_buf()?;
        let v_pb = v_pv.to_path_buf()?;
        let k_os = k_pb.into_os_string();
        let v_os = v_pb.into_os_string();
        if k_os.is_empty() || k_os.to_string_lossy().contains('=') {
            return Err(PyError::named(
                "ValueError",
                "illegal environment variable name".to_string(),
            ));
        }
        pairs.push((k_os, v_os));
    }
    Ok(pairs)
}

#[cfg(windows)]
fn os_str_to_wide_nul(s: &std::ffi::OsStr) -> Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<u16> = s.encode_wide().collect();
    if wide.contains(&0) {
        return Err(PyError::named(
            "ValueError",
            "embedded null character".to_string(),
        ));
    }
    wide.push(0);
    Ok(wide)
}

#[cfg(windows)]
fn build_wide_cmdline(argv: &[OsString]) -> Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut cmdline: Vec<u16> = Vec::new();
    for (i, arg) in argv.iter().enumerate() {
        if i > 0 {
            cmdline.push(u16::from(b' '));
        }
        for unit in arg.encode_wide() {
            if unit == 0 {
                return Err(PyError::named(
                    "ValueError",
                    "embedded null character".to_string(),
                ));
            }
            cmdline.push(unit);
        }
    }
    cmdline.push(0);
    Ok(cmdline)
}

#[cfg(windows)]
fn build_wide_env_block(pairs: &[(OsString, OsString)]) -> Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    // Win32 `CreateProcessW(CREATE_UNICODE_ENVIRONMENT)` requires entries sorted
    // case-insensitively by name, each NUL-terminated, with a trailing NUL.
    let mut sorted: Vec<(&OsString, &OsString)> = pairs.iter().map(|(k, v)| (k, v)).collect();
    sorted.sort_by(|(a, _), (b, _)| {
        a.to_string_lossy()
            .to_uppercase()
            .cmp(&b.to_string_lossy().to_uppercase())
    });
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in sorted {
        for unit in k.encode_wide() {
            if unit == 0 {
                return Err(PyError::named(
                    "ValueError",
                    "embedded null character".to_string(),
                ));
            }
            block.push(unit);
        }
        block.push(u16::from(b'='));
        for unit in v.encode_wide() {
            if unit == 0 {
                return Err(PyError::named(
                    "ValueError",
                    "embedded null character".to_string(),
                ));
            }
            block.push(unit);
        }
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// Spawn a Windows process via Win32 `CreateProcessW` (immune to UCRT's
/// `_wspawnve` / `_wexecve` environment-block crash on hosts without `=C:`
/// hidden drive variables, and thread-safe).
#[cfg(windows)]
fn create_process_windows(
    path: &std::path::Path,
    argv: &[OsString],
    env: Option<&[(OsString, OsString)]>,
    detached: bool,
) -> Result<windows_sys::Win32::Foundation::HANDLE> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let path_disp = path.to_string_lossy();
    if path.as_os_str().is_empty() {
        return Err(crt_errno_to_py(22, Some(&path_disp)));
    }
    let wide_path = os_str_to_wide_nul(path.as_os_str())?;
    let mut cmdline = build_wide_cmdline(argv)?;
    let env_block = match env {
        Some(pairs) => Some(build_wide_env_block(pairs)?),
        None => None,
    };

    let mut flags: u32 = 0;
    if env_block.is_some() {
        flags |= CREATE_UNICODE_ENVIRONMENT;
    }
    if detached {
        flags |= DETACHED_PROCESS;
    }

    flush_std_streams();
    // SAFETY: `si` and `pi` are zero-initialized; all wide buffers are
    // NUL-terminated (and `cmdline` is mutable as required by `CreateProcessW`).
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let env_ptr = env_block
            .as_ref()
            .map_or(std::ptr::null(), |b| b.as_ptr().cast::<std::ffi::c_void>());
        let ok = CreateProcessW(
            wide_path.as_ptr(),
            cmdline.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // inherit handles (including stdio)
            flags,
            env_ptr,
            std::ptr::null(),
            &si,
            &mut pi,
        );
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            return Err(PyError::from_io_error(&err, Some(&path_disp)));
        }
        CloseHandle(pi.hThread);
        Ok(pi.hProcess)
    }
}

#[cfg(unix)]
fn os_str_to_cstring(s: &std::ffi::OsStr) -> Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(s.as_bytes())
        .map_err(|_| PyError::named("ValueError", "embedded null byte".to_string()))
}

#[cfg(unix)]
fn build_c_argv(argv: &[OsString]) -> Result<Vec<std::ffi::CString>> {
    argv.iter().map(|a| os_str_to_cstring(a)).collect()
}

#[cfg(unix)]
fn build_c_envp(pairs: &[(OsString, OsString)]) -> Result<Vec<std::ffi::CString>> {
    use std::os::unix::ffi::OsStrExt;
    let mut out = Vec::with_capacity(pairs.len());
    for (k, v) in pairs {
        let mut bytes = Vec::with_capacity(k.as_bytes().len() + 1 + v.as_bytes().len());
        bytes.extend_from_slice(k.as_bytes());
        bytes.push(b'=');
        bytes.extend_from_slice(v.as_bytes());
        let c = std::ffi::CString::new(bytes)
            .map_err(|_| PyError::named("ValueError", "embedded null byte".to_string()))?;
        out.push(c);
    }
    Ok(out)
}

fn path_has_dirname(path: &std::path::Path) -> bool {
    let s = path.to_string_lossy();
    #[cfg(windows)]
    {
        let (head, _) = crate::builtin_modules::ntpath::ops::nt_split_str(&s);
        !head.is_empty()
    }
    #[cfg(not(windows))]
    {
        let (head, _) = crate::builtin_modules::posixpath::ops::posix_split_str(&s);
        !head.is_empty()
    }
}

fn resolve_exec_candidates(
    interp: &mut Interpreter,
    file_path: PathBuf,
    env: Option<&Value>,
) -> Result<Vec<PathBuf>> {
    if path_has_dirname(&file_path) {
        return Ok(vec![file_path]);
    }
    let path_list_val = environment::get_exec_path(interp, env)?;
    let dirs = interp.collect_iterable(&path_list_val)?;
    let mut out = Vec::with_capacity(dirs.len());
    for dir_val in dirs {
        let dir_pv = gp::fspath_resolve(interp, &dir_val)?;
        let dir_pb = dir_pv.to_path_buf()?;
        out.push(dir_pb.join(&file_path));
    }
    Ok(out)
}

fn exec_raw(
    path: &std::path::Path,
    argv: &[OsString],
    env: Option<&[(OsString, OsString)]>,
) -> Result<Value> {
    let path_disp = path.to_string_lossy();
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        let _ = path_disp;
        let handle = create_process_windows(path, argv, env, false)?;
        // SAFETY: `handle` is an open process handle returned by `CreateProcessW`.
        unsafe { CloseHandle(handle) };
        std::process::exit(0);
    }
    #[cfg(unix)]
    {
        let c_path = os_str_to_cstring(path.as_os_str())?;
        let c_argv = build_c_argv(argv)?;
        let mut argv_ptrs: Vec<*const std::ffi::c_char> =
            c_argv.iter().map(|s| s.as_ptr()).collect();
        argv_ptrs.push(std::ptr::null());
        flush_std_streams();
        if let Some(pairs) = env {
            let c_envp = build_c_envp(pairs)?;
            let mut envp_ptrs: Vec<*const std::ffi::c_char> =
                c_envp.iter().map(|s| s.as_ptr()).collect();
            envp_ptrs.push(std::ptr::null());
            // SAFETY: all CStrings are NUL-terminated and outlive the call.
            unsafe { libc::execve(c_path.as_ptr(), argv_ptrs.as_ptr(), envp_ptrs.as_ptr()) };
        } else {
            // SAFETY: all CStrings are NUL-terminated and outlive the call.
            unsafe { libc::execv(c_path.as_ptr(), argv_ptrs.as_ptr()) };
        }
        Err(PyError::from_io_error(
            &std::io::Error::last_os_error(),
            Some(&path_disp),
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, argv, env, path_disp);
        Err(PyError::named(
            "NotImplementedError",
            "os.execv is not supported on this platform".to_string(),
        ))
    }
}

pub(super) fn execv(interp: &mut Interpreter, path: &Value, argv: &Value) -> Result<Value> {
    let pv = gp::fspath_resolve(interp, path)?;
    let pb = pv.to_path_buf()?;
    let args = extract_argv_list(interp, argv, "execv")?;
    interp.emit_audit_event_with("os.exec", |_| {
        Ok([
            Value::string(pb.to_string_lossy().as_ref()),
            argv.clone(),
            Value::none(),
        ])
    })?;
    exec_raw(&pb, &args, None)
}

pub(super) fn execve(
    interp: &mut Interpreter,
    path: &Value,
    argv: &Value,
    env: &Value,
) -> Result<Value> {
    let pv = gp::fspath_resolve(interp, path)?;
    let pb = pv.to_path_buf()?;
    let args = extract_argv_list(interp, argv, "execve")?;
    let pairs = extract_env_pairs(interp, env)?;
    interp.emit_audit_event_with("os.exec", |_| {
        Ok([
            Value::string(pb.to_string_lossy().as_ref()),
            argv.clone(),
            env.clone(),
        ])
    })?;
    exec_raw(&pb, &args, Some(&pairs))
}

pub(super) fn execl(interp: &mut Interpreter, file: &Value, args: &[Value]) -> Result<Value> {
    let pv = gp::fspath_resolve(interp, file)?;
    let pb = pv.to_path_buf()?;
    let argv = extract_argv_slice(interp, args, "execv")?;
    interp.emit_audit_event_with("os.exec", |_| {
        Ok([
            Value::string(pb.to_string_lossy().as_ref()),
            Value::tuple(args.to_vec()),
            Value::none(),
        ])
    })?;
    exec_raw(&pb, &argv, None)
}

pub(super) fn execle(interp: &mut Interpreter, file: &Value, args: &[Value]) -> Result<Value> {
    let Some((env, rest)) = args.split_last() else {
        return Err(PyError::named(
            "IndexError",
            "tuple index out of range".to_string(),
        ));
    };
    let pv = gp::fspath_resolve(interp, file)?;
    let pb = pv.to_path_buf()?;
    let argv = extract_argv_slice(interp, rest, "execve")?;
    let pairs = extract_env_pairs(interp, env)?;
    interp.emit_audit_event_with("os.exec", |_| {
        Ok([
            Value::string(pb.to_string_lossy().as_ref()),
            Value::tuple(rest.to_vec()),
            env.clone(),
        ])
    })?;
    exec_raw(&pb, &argv, Some(&pairs))
}

fn execvpe_impl(
    interp: &mut Interpreter,
    file: &Value,
    argv: &[OsString],
    env: Option<&Value>,
) -> Result<Value> {
    let pv = gp::fspath_resolve(interp, file)?;
    let pb = pv.to_path_buf()?;
    let env_pairs = match env {
        Some(e) => Some(extract_env_pairs(interp, e)?),
        None => None,
    };
    let candidates = resolve_exec_candidates(interp, pb.clone(), env)?;
    let mut saved_exc: Option<PyError> = None;
    let mut last_exc: Option<PyError> = None;
    for candidate in candidates {
        interp.emit_audit_event_with("os.exec", |_| {
            Ok([
                Value::string(candidate.to_string_lossy().as_ref()),
                Value::list(
                    argv.iter()
                        .map(|a| Value::string(a.to_string_lossy().as_ref()))
                        .collect(),
                ),
                env.cloned().unwrap_or_else(Value::none),
            ])
        })?;
        match exec_raw(&candidate, argv, env_pairs.as_deref()) {
            Ok(v) => return Ok(v),
            Err(err) => {
                let is_not_found = err.class_name_is("FileNotFoundError")
                    || err.class_name_is("NotADirectoryError");
                if is_not_found {
                    last_exc = Some(err);
                } else if err.class_name_is("OSError") {
                    if saved_exc.is_none() {
                        saved_exc = Some(err);
                    } else {
                        last_exc = Some(err);
                    }
                } else {
                    return Err(err);
                }
            }
        }
    }
    if let Some(err) = saved_exc.or(last_exc) {
        Err(err)
    } else {
        let disp = pb.to_string_lossy();
        Err(PyError::new(PyErrorKind::OsError {
            class_name: "FileNotFoundError",
            errno: 2,
            strerror: "No such file or directory".to_string(),
            filename: Some(disp.into_owned()),
            filename2: None,
            winerror: None,
        }))
    }
}

pub(super) fn execvp(interp: &mut Interpreter, file: &Value, args: &Value) -> Result<Value> {
    let argv = extract_argv_list(interp, args, "execv")?;
    execvpe_impl(interp, file, &argv, None)
}

pub(super) fn execvpe(
    interp: &mut Interpreter,
    file: &Value,
    args: &Value,
    env: &Value,
) -> Result<Value> {
    let argv = extract_argv_list(interp, args, "execve")?;
    execvpe_impl(interp, file, &argv, Some(env))
}

pub(super) fn execlp(interp: &mut Interpreter, file: &Value, args: &[Value]) -> Result<Value> {
    let argv = extract_argv_slice(interp, args, "execv")?;
    execvpe_impl(interp, file, &argv, None)
}

pub(super) fn execlpe(interp: &mut Interpreter, file: &Value, args: &[Value]) -> Result<Value> {
    let Some((env, rest)) = args.split_last() else {
        return Err(PyError::named(
            "IndexError",
            "tuple index out of range".to_string(),
        ));
    };
    let argv = extract_argv_slice(interp, rest, "execve")?;
    execvpe_impl(interp, file, &argv, Some(env))
}

#[cfg(windows)]
fn spawn_windows_raw(
    mode: i64,
    path: &std::path::Path,
    argv: &[OsString],
    env: Option<&[(OsString, OsString)]>,
) -> Result<Value> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_FAILED};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, INFINITE, WaitForSingleObject,
    };
    if !matches!(mode, P_WAIT | P_NOWAIT | P_OVERLAY | P_NOWAITO | P_DETACH) {
        return Err(crt_errno_to_py(22, None));
    }
    let handle = create_process_windows(path, argv, env, mode == P_DETACH)?;
    match mode {
        P_WAIT => {
            // SAFETY: `handle` is an open process handle returned by `CreateProcessW`.
            unsafe {
                let wait_res = WaitForSingleObject(handle, INFINITE);
                if wait_res == WAIT_FAILED {
                    let err = std::io::Error::last_os_error();
                    CloseHandle(handle);
                    return Err(PyError::from_io_error(&err, None));
                }
                let mut exit_code: u32 = 0;
                let ok = GetExitCodeProcess(handle, &mut exit_code);
                let err = std::io::Error::last_os_error();
                CloseHandle(handle);
                if ok == 0 {
                    return Err(PyError::from_io_error(&err, None));
                }
                Ok(Value::int(exit_code as i32 as i64))
            }
        }
        P_NOWAIT | P_NOWAITO => Ok(Value::int(handle as isize as i64)),
        P_DETACH => {
            // SAFETY: `handle` is owned by this function.
            unsafe { CloseHandle(handle) };
            Ok(Value::int(0))
        }
        P_OVERLAY => {
            // SAFETY: `handle` is owned by this function.
            unsafe { CloseHandle(handle) };
            std::process::exit(0);
        }
        _ => unreachable!(),
    }
}

#[cfg(unix)]
fn spawn_unix_raw(
    mode: i64,
    candidates: &[PathBuf],
    argv: &[OsString],
    env: Option<&[(OsString, OsString)]>,
) -> Result<Value> {
    let c_paths: Vec<std::ffi::CString> = candidates
        .iter()
        .map(|p| os_str_to_cstring(p.as_os_str()))
        .collect::<Result<Vec<_>>>()?;
    let c_argv = build_c_argv(argv)?;
    let mut argv_ptrs: Vec<*const std::ffi::c_char> = c_argv.iter().map(|s| s.as_ptr()).collect();
    argv_ptrs.push(std::ptr::null());
    let c_envp = match env {
        Some(pairs) => Some(build_c_envp(pairs)?),
        None => None,
    };
    let envp_ptrs: Option<Vec<*const std::ffi::c_char>> = c_envp.as_ref().map(|vec| {
        let mut ptrs: Vec<*const std::ffi::c_char> = vec.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        ptrs
    });

    flush_std_streams();
    // SAFETY: `fork()` creates a child process; the child executes only
    // async-signal-safe `execv`/`execve` and `_exit(127)` using pre-built buffers.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(PyError::from_io_error(
            &std::io::Error::last_os_error(),
            None,
        ));
    }
    if pid == 0 {
        for c_path in &c_paths {
            if let Some(ref eptrs) = envp_ptrs {
                unsafe { libc::execve(c_path.as_ptr(), argv_ptrs.as_ptr(), eptrs.as_ptr()) };
            } else {
                unsafe { libc::execv(c_path.as_ptr(), argv_ptrs.as_ptr()) };
            }
        }
        unsafe { libc::_exit(127) };
    }
    if mode == P_NOWAIT {
        return Ok(Value::int(pid as i64));
    }
    loop {
        let mut status: libc::c_int = 0;
        // SAFETY: `status` is a valid out-pointer.
        let r = unsafe { libc::waitpid(pid, &mut status, 0) };
        if r < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(PyError::from_io_error(&err, None));
        }
        if libc::WIFSTOPPED(status) {
            continue;
        }
        return waitstatus_to_exitcode(status as i64);
    }
}

#[cfg(unix)]
fn spawn_unix_child_exit_127(mode: i64) -> Result<Value> {
    if mode == P_NOWAIT {
        flush_std_streams();
        // SAFETY: `fork()` creates a child that immediately calls `_exit(127)`.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return Err(PyError::from_io_error(
                &std::io::Error::last_os_error(),
                None,
            ));
        }
        if pid == 0 {
            unsafe { libc::_exit(127) };
        }
        return Ok(Value::int(pid as i64));
    }
    Ok(Value::int(127))
}

#[cfg(unix)]
fn validate_unix_spawn_args(interp: &mut Interpreter, argv: &Value) -> Result<Vec<Value>> {
    let items: Vec<Value> = match argv.kind() {
        ValueKind::List(l) => l.clone(),
        ValueKind::Tuple(t) => t.to_vec(),
        _ => {
            return Err(PyError::named(
                "TypeError",
                "argv must be a tuple or a list".to_string(),
            ));
        }
    };
    validate_unix_spawn_slice(interp, &items)?;
    Ok(items)
}

#[cfg(unix)]
fn validate_unix_spawn_slice(interp: &mut Interpreter, items: &[Value]) -> Result<()> {
    if items.is_empty() || !interp.truthy_value(&items[0])? {
        return Err(PyError::named(
            "ValueError",
            "argv first element cannot be empty".to_string(),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn spawn_unix_exec(
    interp: &mut Interpreter,
    mode: i64,
    file: &Value,
    items: &[Value],
    env: Option<&Value>,
    search_path: bool,
) -> Result<Value> {
    // Match CPython's `Lib/os.py::_spawnvef`: after validating `args` is a
    // non-empty tuple/list with a truthy first element, any subsequent error
    // occurs inside the forked child and exits with code 127.
    let Ok(pv) = gp::fspath_resolve(interp, file) else {
        return spawn_unix_child_exit_127(mode);
    };
    let Ok(pb) = pv.to_path_buf() else {
        return spawn_unix_child_exit_127(mode);
    };
    let Ok(argv) = extract_argv_slice(interp, items, "spawnv") else {
        return spawn_unix_child_exit_127(mode);
    };
    let pairs = match env {
        Some(e) => match extract_env_pairs(interp, e) {
            Ok(p) => Some(p),
            Err(_) => return spawn_unix_child_exit_127(mode),
        },
        None => None,
    };
    let candidates = if search_path {
        match resolve_exec_candidates(interp, pb, env) {
            Ok(c) => c,
            Err(_) => return spawn_unix_child_exit_127(mode),
        }
    } else {
        vec![pb]
    };
    spawn_unix_raw(mode, &candidates, &argv, pairs.as_deref())
}

pub(super) fn spawnv(
    interp: &mut Interpreter,
    mode: i64,
    path: &Value,
    argv: &Value,
) -> Result<Value> {
    #[cfg(windows)]
    {
        let pv = gp::fspath_resolve(interp, path)?;
        let pb = pv.to_path_buf()?;
        let args = extract_argv_list(interp, argv, "spawnv")?;
        interp.emit_audit_event_with("os.spawn", |_| {
            Ok([
                Value::int(mode),
                Value::string(pb.to_string_lossy().as_ref()),
                argv.clone(),
                Value::none(),
            ])
        })?;
        spawn_windows_raw(mode, &pb, &args, None)
    }
    #[cfg(unix)]
    {
        let items = validate_unix_spawn_args(interp, argv)?;
        spawn_unix_exec(interp, mode, path, &items, None, false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (interp, mode, path, argv);
        Err(PyError::named(
            "NotImplementedError",
            "os.spawnv is not supported on this platform".to_string(),
        ))
    }
}

pub(super) fn spawnve(
    interp: &mut Interpreter,
    mode: i64,
    path: &Value,
    argv: &Value,
    env: &Value,
) -> Result<Value> {
    #[cfg(windows)]
    {
        let pv = gp::fspath_resolve(interp, path)?;
        let pb = pv.to_path_buf()?;
        let args = extract_argv_list(interp, argv, "spawnve")?;
        let pairs = extract_env_pairs(interp, env)?;
        interp.emit_audit_event_with("os.spawn", |_| {
            Ok([
                Value::int(mode),
                Value::string(pb.to_string_lossy().as_ref()),
                argv.clone(),
                env.clone(),
            ])
        })?;
        spawn_windows_raw(mode, &pb, &args, Some(&pairs))
    }
    #[cfg(unix)]
    {
        let items = validate_unix_spawn_args(interp, argv)?;
        spawn_unix_exec(interp, mode, path, &items, Some(env), false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (interp, mode, path, argv, env);
        Err(PyError::named(
            "NotImplementedError",
            "os.spawnve is not supported on this platform".to_string(),
        ))
    }
}

pub(super) fn spawnl(
    interp: &mut Interpreter,
    mode: i64,
    file: &Value,
    args: &[Value],
) -> Result<Value> {
    #[cfg(windows)]
    {
        let pv = gp::fspath_resolve(interp, file)?;
        let pb = pv.to_path_buf()?;
        let argv = extract_argv_slice(interp, args, "spawnv")?;
        interp.emit_audit_event_with("os.spawn", |_| {
            Ok([
                Value::int(mode),
                Value::string(pb.to_string_lossy().as_ref()),
                Value::tuple(args.to_vec()),
                Value::none(),
            ])
        })?;
        spawn_windows_raw(mode, &pb, &argv, None)
    }
    #[cfg(unix)]
    {
        validate_unix_spawn_slice(interp, args)?;
        spawn_unix_exec(interp, mode, file, args, None, false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (interp, mode, file, args);
        Err(PyError::named(
            "NotImplementedError",
            "os.spawnl is not supported on this platform".to_string(),
        ))
    }
}

pub(super) fn spawnle(
    interp: &mut Interpreter,
    mode: i64,
    file: &Value,
    args: &[Value],
) -> Result<Value> {
    let Some((env, rest)) = args.split_last() else {
        return Err(PyError::named(
            "IndexError",
            "tuple index out of range".to_string(),
        ));
    };
    #[cfg(windows)]
    {
        let pv = gp::fspath_resolve(interp, file)?;
        let pb = pv.to_path_buf()?;
        let argv = extract_argv_slice(interp, rest, "spawnve")?;
        let pairs = extract_env_pairs(interp, env)?;
        interp.emit_audit_event_with("os.spawn", |_| {
            Ok([
                Value::int(mode),
                Value::string(pb.to_string_lossy().as_ref()),
                Value::tuple(rest.to_vec()),
                env.clone(),
            ])
        })?;
        spawn_windows_raw(mode, &pb, &argv, Some(&pairs))
    }
    #[cfg(unix)]
    {
        validate_unix_spawn_slice(interp, rest)?;
        spawn_unix_exec(interp, mode, file, rest, Some(env), false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (interp, mode, file, env, rest);
        Err(PyError::named(
            "NotImplementedError",
            "os.spawnle is not supported on this platform".to_string(),
        ))
    }
}

#[cfg(unix)]
pub(super) fn spawnvp(
    interp: &mut Interpreter,
    mode: i64,
    file: &Value,
    args: &Value,
) -> Result<Value> {
    let items = validate_unix_spawn_args(interp, args)?;
    spawn_unix_exec(interp, mode, file, &items, None, true)
}

#[cfg(unix)]
pub(super) fn spawnvpe(
    interp: &mut Interpreter,
    mode: i64,
    file: &Value,
    args: &Value,
    env: &Value,
) -> Result<Value> {
    let items = validate_unix_spawn_args(interp, args)?;
    spawn_unix_exec(interp, mode, file, &items, Some(env), true)
}

#[cfg(unix)]
pub(super) fn spawnlp(
    interp: &mut Interpreter,
    mode: i64,
    file: &Value,
    args: &[Value],
) -> Result<Value> {
    validate_unix_spawn_slice(interp, args)?;
    spawn_unix_exec(interp, mode, file, args, None, true)
}

#[cfg(unix)]
pub(super) fn spawnlpe(
    interp: &mut Interpreter,
    mode: i64,
    file: &Value,
    args: &[Value],
) -> Result<Value> {
    let Some((env, rest)) = args.split_last() else {
        return Err(PyError::named(
            "IndexError",
            "tuple index out of range".to_string(),
        ));
    };
    validate_unix_spawn_slice(interp, rest)?;
    spawn_unix_exec(interp, mode, file, rest, Some(env), true)
}
