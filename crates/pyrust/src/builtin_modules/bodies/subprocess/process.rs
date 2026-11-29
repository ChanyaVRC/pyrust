//! The child process: spawning it through `std::process::Command` (the
//! `_execute_child` step of `Lib/subprocess.py`), and the thread-safe wait /
//! poll / signal primitives that `Popen` runs with the GIL released.
//!
//! Everything here is plain Rust data (no `Value`), so it is sound to use
//! while other Python threads run.

use std::ffi::OsString;
use std::io;
#[cfg(unix)]
use std::process::ExitStatus;
use std::process::{Child, ChildStdin, Command, Stdio};
#[cfg(unix)]
use std::sync::{Mutex, TryLockError};
#[cfg(unix)]
use std::time::{Duration, Instant};

use crate::error::{PyError, Result};

use super::pipes::ReadPipeHandle;
use super::support::ebadf;
#[cfg(windows)]
use super::support::os_error;

/// What one of `stdin` / `stdout` / `stderr` was set to.
pub(super) enum StdioSpec {
    /// `None`: inherit the parent's stream.
    Inherit,
    /// `PIPE`.
    Pipe,
    /// `DEVNULL`.
    DevNull,
    /// `STDOUT` (as `stderr`).
    Stdout,
    /// A file descriptor (an `int` or `obj.fileno()`).
    Fd(i64),
}

/// The POSIX-only process attributes of `_fork_exec`.
#[cfg(unix)]
pub(super) struct PosixOptions {
    pub(super) pass_fds: Vec<libc::c_int>,
    pub(super) start_new_session: bool,
    /// `-1` for none.
    pub(super) process_group: libc::pid_t,
    pub(super) gid: Option<libc::gid_t>,
    pub(super) gids: Option<Vec<libc::gid_t>>,
    pub(super) uid: Option<libc::uid_t>,
    /// `-1` for none.
    pub(super) umask: i32,
}

/// Everything `_execute_child` hands to the OS.
pub(super) struct SpawnSpec {
    /// The program to run (`executable`, or `args[0]`).
    pub(super) program: OsString,
    /// POSIX: `argv[0]` when it differs from `program`.
    #[cfg(unix)]
    pub(super) arg0: Option<OsString>,
    /// POSIX: `argv[1:]`.
    #[cfg(unix)]
    pub(super) args: Vec<OsString>,
    /// Windows: the command line after the program name, verbatim.
    #[cfg(windows)]
    pub(super) raw_tail: Option<String>,
    /// Windows: `creationflags`.
    #[cfg(windows)]
    pub(super) creationflags: u32,
    #[cfg(unix)]
    pub(super) posix: PosixOptions,
    pub(super) cwd: Option<OsString>,
    pub(super) env: Option<Vec<(OsString, OsString)>>,
    pub(super) stdin: StdioSpec,
    pub(super) stdout: StdioSpec,
    pub(super) stderr: StdioSpec,
    /// The `filename` of a POSIX exec failure (`orig_executable`).
    #[cfg(unix)]
    pub(super) error_filename: String,
}

/// A started child and the parent's ends of its pipes.
pub(super) struct Spawned {
    pub(super) proc: ProcHandle,
    pub(super) stdin: Option<ChildStdin>,
    pub(super) stdout: Option<ReadPipeHandle>,
    pub(super) stderr: Option<ReadPipeHandle>,
}

/// A `Command` ready to spawn, built (with the GIL held) from a spec.
pub(super) struct Prepared {
    command: Command,
    merged_reader: Option<ReadPipeHandle>,
    #[cfg(unix)]
    error_filename: String,
    #[cfg(unix)]
    cwd: Option<OsString>,
}

/// Duplicate the parent's file descriptor `fd` for the child.
fn dup_fd(fd: i64) -> Result<Stdio> {
    if fd < 0 {
        return Err(ebadf());
    }
    match crate::builtin_modules::os::clone_fd(fd) {
        Ok(file) => Ok(Stdio::from(file)),
        Err(err) => {
            #[cfg(windows)]
            {
                use std::os::windows::io::AsHandle;
                let owned = match fd {
                    0 => Some(io::stdin().as_handle().try_clone_to_owned()),
                    1 => Some(io::stdout().as_handle().try_clone_to_owned()),
                    2 => Some(io::stderr().as_handle().try_clone_to_owned()),
                    _ => None,
                };
                if let Some(Ok(handle)) = owned {
                    return Ok(Stdio::from(handle));
                }
            }
            if err.raw_os_error() == Some(9) || err.kind() == io::ErrorKind::InvalidInput {
                return Err(ebadf());
            }
            Err(PyError::from_io_error(&err, None))
        }
    }
}

/// A duplicate of the parent's stdout (`stderr=STDOUT` with `stdout=None`).
fn dup_stdout() -> Stdio {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsFd;
        if let Ok(owned) = io::stdout().as_fd().try_clone_to_owned() {
            return Stdio::from(owned);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        if let Ok(owned) = io::stdout().as_handle().try_clone_to_owned() {
            return Stdio::from(owned);
        }
    }
    Stdio::inherit()
}

fn stdio_for(spec: &StdioSpec) -> Result<Stdio> {
    match spec {
        StdioSpec::Inherit => Ok(Stdio::inherit()),
        StdioSpec::Pipe => Ok(Stdio::piped()),
        StdioSpec::DevNull => Ok(Stdio::null()),
        StdioSpec::Fd(fd) => dup_fd(*fd),
        StdioSpec::Stdout => Err(ebadf()),
    }
}

fn io_to_py(err: io::Error) -> PyError {
    PyError::from_io_error(&err, None)
}

/// Build the `Command` for `spec`: program, arguments, directory,
/// environment and standard streams.
pub(super) fn prepare(spec: SpawnSpec) -> Result<Prepared> {
    let mut command = Command::new(&spec.program);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if let Some(arg0) = &spec.arg0 {
            command.arg0(arg0);
        }
        command.args(&spec.args);
        install_posix_options(&mut command, spec.posix);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Some(tail) = &spec.raw_tail
            && !tail.is_empty()
        {
            command.raw_arg(tail);
        }
        if spec.creationflags != 0 {
            command.creation_flags(spec.creationflags);
        }
    }

    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    if let Some(env) = &spec.env {
        command.env_clear();
        for (key, value) in env {
            command.env(key, value);
        }
    }

    command.stdin(stdio_for(&spec.stdin)?);
    let mut merged_reader = None;
    if matches!(spec.stderr, StdioSpec::Stdout) {
        match &spec.stdout {
            StdioSpec::Pipe => {
                let (reader, writer) = io::pipe().map_err(io_to_py)?;
                let writer2 = writer.try_clone().map_err(io_to_py)?;
                command.stdout(Stdio::from(writer));
                command.stderr(Stdio::from(writer2));
                merged_reader = Some(ReadPipeHandle::Pipe(reader));
            }
            StdioSpec::DevNull => {
                command.stdout(Stdio::null());
                command.stderr(Stdio::null());
            }
            StdioSpec::Fd(fd) => {
                command.stdout(dup_fd(*fd)?);
                command.stderr(dup_fd(*fd)?);
            }
            StdioSpec::Inherit => {
                command.stdout(Stdio::inherit());
                command.stderr(dup_stdout());
            }
            StdioSpec::Stdout => return Err(ebadf()),
        }
    } else {
        command.stdout(stdio_for(&spec.stdout)?);
        command.stderr(stdio_for(&spec.stderr)?);
    }

    Ok(Prepared {
        command,
        merged_reader,
        #[cfg(unix)]
        error_filename: spec.error_filename,
        #[cfg(unix)]
        cwd: spec.cwd,
    })
}

/// The `preexec` steps of `_posixsubprocess.fork_exec`, in its order:
/// `umask`, `setsid`, `setpgid`, `setgroups`, `setregid`, `setreuid`, then
/// making `pass_fds` inheritable.  Installed only when one is requested, so
/// the default spawn keeps `posix_spawn`'s fast path.
#[cfg(unix)]
fn install_posix_options(command: &mut std::process::Command, opts: PosixOptions) {
    use std::os::unix::process::CommandExt;
    let needed = !opts.pass_fds.is_empty()
        || opts.start_new_session
        || opts.process_group >= 0
        || opts.gid.is_some()
        || opts.gids.is_some()
        || opts.uid.is_some()
        || opts.umask >= 0;
    if !needed {
        return;
    }
    let PosixOptions {
        pass_fds,
        start_new_session,
        process_group,
        gid,
        gids,
        uid,
        umask,
    } = opts;
    let hook = move || -> io::Result<()> {
        let fail = || Err(io::Error::last_os_error());
        // SAFETY: this runs in the forked child before `exec` and only makes
        // async-signal-safe system calls on data allocated before the fork.
        unsafe {
            if umask >= 0 {
                libc::umask(umask as libc::mode_t);
            }
            if start_new_session && libc::setsid() < 0 {
                return fail();
            }
            if process_group >= 0 && libc::setpgid(0, process_group) < 0 {
                return fail();
            }
            if let Some(gids) = &gids {
                #[allow(clippy::unnecessary_cast)] // `size_t` on Linux, `c_int` elsewhere
                let count = gids.len() as _;
                if libc::setgroups(count, gids.as_ptr()) < 0 {
                    return fail();
                }
            }
            if let Some(gid) = gid
                && libc::setregid(gid, gid) < 0
            {
                return fail();
            }
            if let Some(uid) = uid
                && libc::setreuid(uid, uid) < 0
            {
                return fail();
            }
            for &fd in &pass_fds {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
                }
            }
        }
        Ok(())
    };
    // SAFETY: `hook` is async-signal-safe (see above).
    unsafe {
        command.pre_exec(hook);
    }
}

/// Start the child.  Runs without touching Python objects, so callers
/// release the GIL around it.
pub(super) fn spawn(prepared: &mut Prepared) -> io::Result<Child> {
    prepared.command.spawn()
}

/// Wrap a started child and the parent's ends of its pipes.
pub(super) fn finish(prepared: Prepared, mut child: Child) -> Spawned {
    let stdin = child.stdin.take();
    let stdout = prepared
        .merged_reader
        .or_else(|| child.stdout.take().map(ReadPipeHandle::Stdout));
    let stderr = child.stderr.take().map(ReadPipeHandle::Stderr);
    Spawned {
        proc: ProcHandle::new(child),
        stdin,
        stdout,
        stderr,
    }
}

/// The `OSError` of a failed spawn, as CPython reports it.
pub(super) fn spawn_error(prepared: &Prepared, err: &io::Error) -> PyError {
    #[cfg(unix)]
    {
        let filename = match &prepared.cwd {
            Some(cwd) if !std::path::Path::new(cwd).exists() => cwd.to_string_lossy().into_owned(),
            _ => prepared.error_filename.clone(),
        };
        PyError::from_io_error(err, Some(&filename))
    }
    #[cfg(windows)]
    {
        let _ = prepared;
        windows_os_error(err)
    }
}

/// `OSError` from a Win32 error code, with CPython's `winerror` -> `errno`
/// mapping (`[WinError 2]` is `FileNotFoundError` with `errno` 2).
#[cfg(windows)]
pub(super) fn windows_os_error(err: &io::Error) -> PyError {
    let Some(winerror) = err.raw_os_error() else {
        // `Command` resolves the program itself and reports a missing one
        // without an OS error code.
        if err.kind() == io::ErrorKind::NotFound {
            return os_error(
                "FileNotFoundError",
                2,
                "The system cannot find the file specified",
                None,
            );
        }
        return PyError::from_io_error(err, None);
    };
    // `winerror_to_errno()` of `PC/errmap.h` for the codes `CreateProcess`
    // reports, with the `OSError` subclass of the resulting errno.
    let (class_name, errno) = match winerror {
        2 | 3 | 15 | 53 | 161 | 206 => ("FileNotFoundError", 2),
        5 | 19 | 32 | 33 => ("PermissionError", 13),
        267 => ("NotADirectoryError", 20),
        188..=202 => ("OSError", 8),
        _ => ("OSError", 22),
    };
    let full = io::Error::from_raw_os_error(winerror).to_string();
    let message = match full.rfind(" (os error ") {
        Some(pos) => &full[..pos],
        None => &full[..],
    };
    os_error(
        class_name,
        errno,
        message.trim_end_matches('.').trim_end(),
        None,
    )
}

/// `Popen.returncode` of an exit status: the exit code, or `-signal`.
#[cfg(unix)]
fn returncode_of(status: ExitStatus) -> i64 {
    use std::os::unix::process::ExitStatusExt;
    if let Some(code) = status.code() {
        return i64::from(code);
    }
    if let Some(sig) = status.signal() {
        return -i64::from(sig);
    }
    if let Some(sig) = status.stopped_signal() {
        return -i64::from(sig);
    }
    0
}

/// The result of a non-blocking `_internal_poll()`.
pub(super) enum Poll {
    /// Still running.
    Running,
    /// Exited with this `returncode`.
    Exited(i64),
    /// Another thread is waiting for the child (POSIX `_waitpid_lock`).
    Busy,
    /// `waitpid()` failed with this error.
    #[cfg(unix)]
    Failed(io::Error),
}

/// The child process, shared by every thread using its `Popen`.
pub(super) struct ProcHandle {
    pid: u32,
    #[cfg(unix)]
    child: Mutex<Child>,
    #[cfg(windows)]
    child: Child,
}

#[cfg(unix)]
impl ProcHandle {
    fn new(child: Child) -> Self {
        Self {
            pid: child.id(),
            child: Mutex::new(child),
        }
    }

    /// `waitpid(pid, WNOHANG)` under the `_waitpid_lock`.
    pub(super) fn poll(&self) -> Poll {
        let mut child = match self.child.try_lock() {
            Ok(child) => child,
            Err(TryLockError::WouldBlock) => return Poll::Busy,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        };
        match child.try_wait() {
            Ok(Some(status)) => Poll::Exited(returncode_of(status)),
            Ok(None) => Poll::Running,
            Err(err) => Poll::Failed(err),
        }
    }

    /// `_wait(timeout)`: `Ok(None)` when `timeout` seconds pass first.  A
    /// child that cannot be waited for (`ECHILD`) reports `0`.
    pub(super) fn wait(&self, timeout: Option<f64>) -> io::Result<Option<i64>> {
        let Some(timeout) = timeout else {
            let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
            return match child.wait() {
                Ok(status) => Ok(Some(returncode_of(status))),
                Err(err) if err.raw_os_error() == Some(libc::ECHILD) => Ok(Some(0)),
                Err(err) => Err(err),
            };
        };
        let deadline = deadline_after(timeout);
        // The busy loop of `Popen._wait`: 1 ms, doubling up to 50 ms.
        let mut delay = 0.0005_f64;
        loop {
            match self.poll() {
                Poll::Exited(rc) => return Ok(Some(rc)),
                Poll::Failed(err) if err.raw_os_error() == Some(libc::ECHILD) => {
                    return Ok(Some(0));
                }
                Poll::Failed(err) => return Err(err),
                Poll::Running | Poll::Busy => {}
            }
            let remaining = remaining_secs(deadline);
            if remaining <= 0.0 {
                return Ok(None);
            }
            delay = (delay * 2.0).min(remaining).min(0.05);
            std::thread::sleep(Duration::from_secs_f64(delay));
        }
    }
}

#[cfg(windows)]
impl ProcHandle {
    fn new(child: Child) -> Self {
        Self {
            pid: child.id(),
            child,
        }
    }

    fn raw(&self) -> windows_sys::Win32::Foundation::HANDLE {
        use std::os::windows::io::AsRawHandle;
        self.child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE
    }

    /// `GetExitCodeProcess(handle)` (an unsigned exit code).
    pub(super) fn exit_code(&self) -> io::Result<u32> {
        let mut code: u32 = 0;
        // SAFETY: the handle stays open while `self.child` lives.
        let ok = unsafe {
            windows_sys::Win32::System::Threading::GetExitCodeProcess(self.raw(), &mut code)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }

    /// `WaitForSingleObject(handle, millis)`: `Ok(None)` on `WAIT_TIMEOUT`.
    pub(super) fn wait_millis(&self, millis: u32) -> io::Result<Option<i64>> {
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        // SAFETY: the handle stays open while `self.child` lives.
        let result = unsafe {
            windows_sys::Win32::System::Threading::WaitForSingleObject(self.raw(), millis)
        };
        if result == WAIT_TIMEOUT {
            return Ok(None);
        }
        if result != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(i64::from(self.exit_code()?)))
    }

    /// `_internal_poll()`: `WaitForSingleObject(handle, 0)`.
    pub(super) fn poll(&self) -> Poll {
        match self.wait_millis(0) {
            Ok(Some(rc)) => Poll::Exited(rc),
            Ok(None) => Poll::Running,
            Err(_) => Poll::Busy,
        }
    }

    /// `TerminateProcess(handle, 1)`.
    pub(super) fn terminate(&self) -> io::Result<()> {
        // SAFETY: the handle stays open while `self.child` lives.
        let ok = unsafe { windows_sys::Win32::System::Threading::TerminateProcess(self.raw(), 1) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl ProcHandle {
    pub(super) fn pid(&self) -> u32 {
        self.pid
    }
}

#[cfg(unix)]
fn deadline_after(timeout: f64) -> Option<Instant> {
    if timeout.is_nan() || timeout <= 0.0 {
        return Some(Instant::now());
    }
    Duration::try_from_secs_f64(timeout)
        .ok()
        .and_then(|d| Instant::now().checked_add(d))
}

#[cfg(unix)]
fn remaining_secs(deadline: Option<Instant>) -> f64 {
    match deadline {
        None => f64::INFINITY,
        Some(deadline) => {
            let now = Instant::now();
            if now >= deadline {
                0.0
            } else {
                (deadline - now).as_secs_f64()
            }
        }
    }
}
