// `_posixsubprocess` module — 100% native Rust implementation of Python 3.12.3's
// POSIX `fork_exec` primitive (issue #3982).
//
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs` (raises
// `ModuleNotFoundError` on Windows, matching CPython 3.12.3).
// Reference: CPython 3.12.3 `Modules/_posixsubprocess.c`.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyIndex, PyPath, PyValue};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

/// All validated, pre-allocated arguments prepared in the parent process so the
/// child process performs no heap allocations between `fork()` and `exec*()`.
struct ForkExecPlan {
    _argv_storage: Vec<CString>,
    argv_ptrs: Vec<*const libc::c_char>,
    exec_storage: Vec<CString>,
    _env_storage: Option<Vec<CString>>,
    env_ptrs: Option<Vec<*const libc::c_char>>,
    cwd: Option<CString>,
    close_fds: bool,
    fds_to_keep: Vec<libc::c_int>,
    p2cread: libc::c_int,
    p2cwrite: libc::c_int,
    c2pread: libc::c_int,
    c2pwrite: libc::c_int,
    errread: libc::c_int,
    errwrite: libc::c_int,
    errpipe_read: libc::c_int,
    errpipe_write: libc::c_int,
    restore_signals: bool,
    call_setsid: bool,
    pgid_to_set: libc::pid_t,
    gid: Option<libc::gid_t>,
    extra_groups: Option<Vec<libc::gid_t>>,
    uid: Option<libc::uid_t>,
    child_umask: libc::c_int,
    preexec_fn: Option<Value>,
}

fn value_to_cstring(interp: &mut Interpreter, val: &Value, param: &str) -> Result<CString> {
    let path = <PyPath as FromValue>::try_from_value_with_interp(
        interp,
        val,
        "_posixsubprocess.fork_exec",
        param,
    )?;
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| PyError::named("ValueError", "embedded null byte"))
}

fn extract_cstring_seq(interp: &mut Interpreter, seq: &Value, param: &str) -> Result<Vec<CString>> {
    let items = interp.collect_iterable(seq)?;
    let mut out = Vec::with_capacity(items.len());
    for item in &items {
        out.push(value_to_cstring(interp, item, param)?);
    }
    Ok(out)
}

fn extract_c_int(val: &PyIndex, param: &str) -> Result<libc::c_int> {
    let n = val.expect_i64("_posixsubprocess.fork_exec", param)?;
    libc::c_int::try_from(n)
        .map_err(|_| PyError::named("OverflowError", "Python int too large to convert to C int"))
}

fn extract_optional_id<T: TryFrom<i64>>(
    interp: &mut Interpreter,
    val: &Value,
    param: &str,
) -> Result<Option<T>> {
    if val.is_none() {
        return Ok(None);
    }
    let idx = <PyIndex as FromValue>::try_from_value_with_interp(
        interp,
        val,
        "_posixsubprocess.fork_exec",
        param,
    )?;
    let n = idx.expect_i64("_posixsubprocess.fork_exec", param)?;
    if n < 0 {
        return Err(PyError::named(
            "OverflowError",
            format!("{param} cannot be negative"),
        ));
    }
    let id = T::try_from(n)
        .map_err(|_| PyError::named("OverflowError", format!("{param} out of range")))?;
    Ok(Some(id))
}

fn extract_pid_t(val: &PyIndex, param: &str) -> Result<libc::pid_t> {
    let n = val.expect_i64("_posixsubprocess.fork_exec", param)?;
    libc::pid_t::try_from(n)
        .map_err(|_| PyError::named("OverflowError", "Python int too large to convert to C int"))
}

fn extract_fds_to_keep(val: &Value) -> Result<Vec<libc::c_int>> {
    let ValueKind::Tuple(items) = val.kind() else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "fork_exec() argument 4 must be tuple, not {}",
                value_type_name_str(val)
            ),
        ));
    };
    let mut out = Vec::with_capacity(items.len());
    let mut prev: Option<libc::c_int> = None;
    for item in items.iter() {
        let fd_i64 = match item.kind() {
            ValueKind::Int(n) => n,
            ValueKind::Bool(b) => i64::from(b),
            _ => {
                return Err(PyError::named("ValueError", "bad value(s) in fds_to_keep"));
            }
        };
        let Ok(fd) = libc::c_int::try_from(fd_i64) else {
            return Err(PyError::named("ValueError", "bad value(s) in fds_to_keep"));
        };
        if fd < 0 {
            return Err(PyError::named("ValueError", "bad value(s) in fds_to_keep"));
        }
        if let Some(p) = prev
            && fd < p
        {
            return Err(PyError::named("ValueError", "fds_to_keep must be sorted"));
        }
        prev = Some(fd);
        out.push(fd);
    }
    Ok(out)
}

/// Write raw bytes to `fd` retrying on `EINTR` without any heap allocation.
fn write_all_raw(fd: libc::c_int, mut data: &[u8]) {
    while !data.is_empty() {
        // SAFETY: `data` points to valid readable bytes of length `data.len()`.
        let n = unsafe { libc::write(fd, data.as_ptr().cast::<libc::c_void>(), data.len()) };
        if n > 0 {
            data = &data[n as usize..];
        } else if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        } else {
            break;
        }
    }
}

/// Write `"{exc_name}:{hex_errno}:{msg}"` to `errpipe_write` using only a stack
/// buffer (matching CPython `subprocess.py` errpipe wire protocol).
fn write_errpipe(errpipe_write: libc::c_int, exc_name: &[u8], errno_val: i32, msg: &[u8]) {
    let mut buf = [0u8; 512];
    let mut pos = 0usize;
    let mut push = |bytes: &[u8]| {
        let avail = buf.len().saturating_sub(pos);
        let take = bytes.len().min(avail);
        buf[pos..pos + take].copy_from_slice(&bytes[..take]);
        pos += take;
    };
    push(exc_name);
    push(b":");
    if errno_val != 0 {
        let mut hex_digits = [0u8; 16];
        let mut v = errno_val as u32;
        let mut hlen = 0usize;
        const HEX: &[u8; 16] = b"0123456789abcdef";
        while v > 0 {
            hex_digits[hlen] = HEX[(v & 0xF) as usize];
            v >>= 4;
            hlen += 1;
        }
        hex_digits[..hlen].reverse();
        push(&hex_digits[..hlen]);
    } else {
        push(b"0");
    }
    push(b":");
    push(msg);
    write_all_raw(errpipe_write, &buf[..pos]);
}

fn set_cloexec(fd: libc::c_int, cloexec: bool) -> libc::c_int {
    // SAFETY: `fcntl(F_GETFD)` / `fcntl(F_SETFD)` on a file descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return -1;
    }
    let new_flags = if cloexec {
        flags | libc::FD_CLOEXEC
    } else {
        flags & !libc::FD_CLOEXEC
    };
    if new_flags == flags {
        return 0;
    }
    // SAFETY: `F_SETFD` accepts a `c_int` flag bitmask.
    unsafe { libc::fcntl(fd, libc::F_SETFD, new_flags) }
}

fn close_open_fds_brute(start_fd: libc::c_int, fds_to_keep: &[libc::c_int]) {
    // SAFETY: `sysconf(_SC_OPEN_MAX)` is async-signal-safe.
    let open_max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    let limit = if open_max > 0 {
        (open_max as usize).min(65536) as libc::c_int
    } else {
        1024
    };
    let mut keep_idx = 0usize;
    let mut fd = start_fd;
    while fd < limit {
        while keep_idx < fds_to_keep.len() && fds_to_keep[keep_idx] < fd {
            keep_idx += 1;
        }
        if keep_idx < fds_to_keep.len() && fds_to_keep[keep_idx] == fd {
            fd += 1;
            continue;
        }
        // SAFETY: closing unused fds in the child before exec; EBADF is ignored.
        unsafe {
            libc::close(fd);
        }
        fd += 1;
    }
}

fn close_fds_except(fds_to_keep: &[libc::c_int]) {
    #[cfg(target_os = "linux")]
    {
        let mut start: libc::c_uint = 3;
        let zero_flags: libc::c_uint = 0;
        let mut ok = true;
        for &keep in fds_to_keep {
            if keep < 3 {
                continue;
            }
            let keep_u = keep as libc::c_uint;
            if keep_u > start {
                // SAFETY: `SYS_close_range(first, last, flags)` is an async-signal-safe
                // Linux 5.9+ syscall; falls back if ENOSYS/EINVAL.
                let rc =
                    unsafe { libc::syscall(libc::SYS_close_range, start, keep_u - 1, zero_flags) };
                if rc != 0 {
                    ok = false;
                    break;
                }
            }
            start = keep_u.saturating_add(1);
        }
        if ok && start < libc::c_uint::MAX {
            // SAFETY: close all fds from `start` through `c_uint::MAX`.
            let rc = unsafe {
                libc::syscall(libc::SYS_close_range, start, libc::c_uint::MAX, zero_flags)
            };
            if rc == 0 {
                return;
            }
        }
    }
    close_open_fds_brute(3, fds_to_keep);
}

fn restore_default_signals() {
    for sig in [libc::SIGPIPE, libc::SIGXFSZ, libc::SIGXCPU] {
        // SAFETY: resetting ignored signals to `SIG_DFL` in the forked child.
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
        }
    }
}

fn dup2_inheritable(src: libc::c_int, dst: libc::c_int) -> libc::c_int {
    if src == -1 {
        return 0;
    }
    if src == dst {
        return set_cloexec(dst, false);
    }
    // SAFETY: `dup2` duplicates `src` onto `dst` and clears `FD_CLOEXEC` on `dst`.
    unsafe { libc::dup2(src, dst) }
}

fn child_exec(interp: &mut Interpreter, plan: &ForkExecPlan) -> ! {
    // Keep `errpipe_write` CLOEXEC so a successful `exec*` automatically closes it.
    let _ = set_cloexec(plan.errpipe_write, true);

    // Close parent's pipe ends.
    for fd in [plan.p2cwrite, plan.c2pread, plan.errread, plan.errpipe_read] {
        if fd != -1 {
            // SAFETY: closing unused parent pipe ends in the child.
            unsafe {
                libc::close(fd);
            }
        }
    }

    let p2cread = plan.p2cread;
    let mut c2pwrite = plan.c2pwrite;
    let mut errwrite = plan.errwrite;

    // Avoid clobbering `c2pwrite` / `errwrite` when redirecting stdio fds 0/1/2.
    if c2pwrite == 0 {
        // SAFETY: duplicating fd 0 to a free fd >= 1.
        c2pwrite = unsafe { libc::dup(c2pwrite) };
        if c2pwrite < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            write_errpipe(plan.errpipe_write, b"OSError", e, b"noexec");
            unsafe { libc::_exit(255) };
        }
    }
    while errwrite == 0 || errwrite == 1 {
        // SAFETY: duplicating low fd out of stdio range.
        errwrite = unsafe { libc::dup(errwrite) };
        if errwrite < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            write_errpipe(plan.errpipe_write, b"OSError", e, b"noexec");
            unsafe { libc::_exit(255) };
        }
    }

    for (src, dst) in [(p2cread, 0), (c2pwrite, 1), (errwrite, 2)] {
        if dup2_inheritable(src, dst) < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            write_errpipe(plan.errpipe_write, b"OSError", e, b"noexec");
            unsafe { libc::_exit(255) };
        }
    }

    // Close original pipe fds > 2 if they aren't explicitly kept.
    let should_keep = |fd: libc::c_int| plan.fds_to_keep.binary_search(&fd).is_ok();
    if p2cread > 2 && !should_keep(p2cread) {
        unsafe { libc::close(p2cread) };
    }
    if c2pwrite > 2 && c2pwrite != p2cread && !should_keep(c2pwrite) {
        unsafe { libc::close(c2pwrite) };
    }
    if errwrite > 2 && errwrite != p2cread && errwrite != c2pwrite && !should_keep(errwrite) {
        unsafe { libc::close(errwrite) };
    }

    // Make every explicitly passed fd (other than errpipe_write) inheritable.
    for &fd in &plan.fds_to_keep {
        if fd != plan.errpipe_write {
            let _ = set_cloexec(fd, false);
        }
    }

    if let Some(ref c_cwd) = plan.cwd {
        // SAFETY: `c_cwd` is a valid NUL-terminated C string.
        if unsafe { libc::chdir(c_cwd.as_ptr()) } < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            write_errpipe(plan.errpipe_write, b"OSError", e, b"noexec:chdir");
            unsafe { libc::_exit(255) };
        }
    }

    if plan.child_umask >= 0 {
        // SAFETY: `umask` is async-signal-safe.
        unsafe {
            libc::umask(plan.child_umask as libc::mode_t);
        }
    }

    if plan.restore_signals {
        restore_default_signals();
    }

    if plan.call_setsid {
        // SAFETY: `setsid` is async-signal-safe.
        if unsafe { libc::setsid() } < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            write_errpipe(plan.errpipe_write, b"OSError", e, b"noexec");
            unsafe { libc::_exit(255) };
        }
    }

    if plan.pgid_to_set >= 0 {
        // SAFETY: `setpgid` is async-signal-safe.
        if unsafe { libc::setpgid(0, plan.pgid_to_set) } < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            write_errpipe(plan.errpipe_write, b"OSError", e, b"noexec");
            unsafe { libc::_exit(255) };
        }
    }

    if let Some(ref groups) = plan.extra_groups {
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        ))]
        let rc = unsafe { libc::setgroups(groups.len() as libc::c_int, groups.as_ptr()) };
        #[cfg(not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        )))]
        let rc = unsafe { libc::setgroups(groups.len(), groups.as_ptr()) };
        if rc < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            write_errpipe(plan.errpipe_write, b"OSError", e, b"noexec");
            unsafe { libc::_exit(255) };
        }
    }

    if let Some(gid) = plan.gid {
        // SAFETY: `setregid` is async-signal-safe.
        if unsafe { libc::setregid(gid, gid) } < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            write_errpipe(plan.errpipe_write, b"OSError", e, b"noexec");
            unsafe { libc::_exit(255) };
        }
    }

    if let Some(uid) = plan.uid {
        // SAFETY: `setreuid` is async-signal-safe.
        if unsafe { libc::setreuid(uid, uid) } < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            write_errpipe(plan.errpipe_write, b"OSError", e, b"noexec");
            unsafe { libc::_exit(255) };
        }
    }

    if plan.close_fds {
        close_fds_except(&plan.fds_to_keep);
    }

    if let Some(ref preexec) = plan.preexec_fn
        && let Err(_err) = interp.call_function_expanded(preexec.clone(), &[])
    {
        write_errpipe(
            plan.errpipe_write,
            b"SubprocessError",
            0,
            b"Exception occurred in preexec_fn.",
        );
        unsafe { libc::_exit(255) };
    }

    let mut saved_errno: i32 = libc::ENOENT;
    for exec_cstr in &plan.exec_storage {
        // SAFETY: `exec_cstr`, `argv_ptrs`, and optional `env_ptrs` are valid
        // NUL-terminated arrays prepared before `fork()`.
        if let Some(ref envp) = plan.env_ptrs {
            unsafe {
                libc::execve(exec_cstr.as_ptr(), plan.argv_ptrs.as_ptr(), envp.as_ptr());
            }
        } else {
            unsafe {
                libc::execv(exec_cstr.as_ptr(), plan.argv_ptrs.as_ptr());
            }
        }
        let err = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::ENOENT);
        if err != libc::ENOENT && err != libc::ENOTDIR && saved_errno == libc::ENOENT {
            saved_errno = err;
        } else if saved_errno == libc::ENOENT {
            saved_errno = err;
        }
    }

    write_errpipe(plan.errpipe_write, b"OSError", saved_errno, b"noexec");
    // SAFETY: terminate child without running parent atexit/Drop handlers.
    unsafe {
        libc::_exit(255);
    }
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("A POSIX helper for the subprocess module."),
    }

    /// Spawn a fresh child process on POSIX via fork()+exec*(), matching
    /// CPython 3.12.3's 23-argument `_posixsubprocess.fork_exec` signature.
    fn fork_exec(
        #[positional_only] args: PyValue,
        #[positional_only] executable_list: PyValue,
        #[positional_only] close_fds: PyValue,
        #[positional_only] pass_fds: PyValue,
        #[positional_only] cwd: PyValue,
        #[positional_only] env: PyValue,
        #[positional_only] p2cread: PyIndex,
        #[positional_only] p2cwrite: PyIndex,
        #[positional_only] c2pread: PyIndex,
        #[positional_only] c2pwrite: PyIndex,
        #[positional_only] errread: PyIndex,
        #[positional_only] errwrite: PyIndex,
        #[positional_only] errpipe_read: PyIndex,
        #[positional_only] errpipe_write: PyIndex,
        #[positional_only] restore_signals: PyValue,
        #[positional_only] call_setsid: PyValue,
        #[positional_only] pgid_to_set: PyIndex,
        #[positional_only] gid: PyValue,
        #[positional_only] extra_groups: PyValue,
        #[positional_only] uid: PyValue,
        #[positional_only] child_umask: PyIndex,
        #[positional_only] preexec_fn: PyValue,
        #[positional_only] allow_vfork: PyValue,
    ) -> Result<Value> {
        let _ = allow_vfork;
        let close_fds_bool = _interp.truthy_value(&close_fds.0)?;
        let restore_signals_bool = _interp.truthy_value(&restore_signals.0)?;
        let call_setsid_bool = _interp.truthy_value(&call_setsid.0)?;

        let fds_to_keep = extract_fds_to_keep(&pass_fds.0)?;

        let errpipe_read_fd = extract_c_int(&errpipe_read, "errpipe_read")?;
        let errpipe_write_fd = extract_c_int(&errpipe_write, "errpipe_write")?;
        if errpipe_write_fd < 0 {
            return Err(PyError::named("ValueError", "errpipe_write must be >= 0"));
        }

        let exec_storage = extract_cstring_seq(_interp, &executable_list.0, "executable_list")?;
        let argv_storage = if args.0.is_none() {
            Vec::new()
        } else {
            extract_cstring_seq(_interp, &args.0, "args")?
        };
        let mut argv_ptrs: Vec<*const libc::c_char> =
            argv_storage.iter().map(|s| s.as_ptr()).collect();
        argv_ptrs.push(std::ptr::null());

        let cwd_cstr = if cwd.0.is_none() {
            None
        } else {
            Some(value_to_cstring(_interp, &cwd.0, "cwd")?)
        };

        let env_storage = if env.0.is_none() {
            None
        } else {
            Some(extract_cstring_seq(_interp, &env.0, "env")?)
        };
        let env_ptrs = env_storage.as_ref().map(|vec| {
            let mut ptrs: Vec<*const libc::c_char> = vec.iter().map(|s| s.as_ptr()).collect();
            ptrs.push(std::ptr::null());
            ptrs
        });

        let gid_opt = extract_optional_id::<libc::gid_t>(_interp, &gid.0, "gid")?;
        let uid_opt = extract_optional_id::<libc::uid_t>(_interp, &uid.0, "uid")?;
        let extra_groups_opt = if extra_groups.0.is_none() {
            None
        } else {
            let items = _interp.collect_iterable(&extra_groups.0)?;
            let mut gids = Vec::with_capacity(items.len());
            for item in &items {
                let id = extract_optional_id::<libc::gid_t>(_interp, item, "extra_groups")?
                    .ok_or_else(|| PyError::named("TypeError", "extra_groups entries must be int"))?;
                gids.push(id);
            }
            Some(gids)
        };

        let preexec_opt = if preexec_fn.0.is_none() {
            None
        } else {
            Some(preexec_fn.0)
        };

        // Ensure errpipe_write stays sorted in `fds_to_keep` so `close_fds` never closes it.
        let mut kept = fds_to_keep;
        if let Err(pos) = kept.binary_search(&errpipe_write_fd) {
            kept.insert(pos, errpipe_write_fd);
        }

        let plan = ForkExecPlan {
            _argv_storage: argv_storage,
            argv_ptrs,
            exec_storage,
            _env_storage: env_storage,
            env_ptrs,
            cwd: cwd_cstr,
            close_fds: close_fds_bool,
            fds_to_keep: kept,
            p2cread: extract_c_int(&p2cread, "p2cread")?,
            p2cwrite: extract_c_int(&p2cwrite, "p2cwrite")?,
            c2pread: extract_c_int(&c2pread, "c2pread")?,
            c2pwrite: extract_c_int(&c2pwrite, "c2pwrite")?,
            errread: extract_c_int(&errread, "errread")?,
            errwrite: extract_c_int(&errwrite, "errwrite")?,
            errpipe_read: errpipe_read_fd,
            errpipe_write: errpipe_write_fd,
            restore_signals: restore_signals_bool,
            call_setsid: call_setsid_bool,
            pgid_to_set: extract_pid_t(&pgid_to_set, "pgid_to_set")?,
            gid: gid_opt,
            extra_groups: extra_groups_opt,
            uid: uid_opt,
            child_umask: extract_c_int(&child_umask, "child_umask")?,
            preexec_fn: preexec_opt,
        };

        // SAFETY: all data needed by the child is prepared in `plan` before `fork()`.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let err = std::io::Error::last_os_error();
            return Err(PyError::from_io_error(&err, None));
        }
        if pid == 0 {
            child_exec(_interp, &plan);
        }
        Ok(Value::int(i64::from(pid)))
    }
}
