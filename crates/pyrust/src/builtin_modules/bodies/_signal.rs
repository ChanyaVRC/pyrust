// `_signal` module — native Rust port of CPython 3.12.3's
// `Modules/signalmodule.c` for PyRust (issues #3209, #3506).
//
// PyRust delivers no asynchronous OS signals to Python code, so this module
// keeps CPython's `Handlers[]` table in per-interpreter (`gil_local!`) state
// and models the Python-visible contract on it: `signal()` / `getsignal()`
// swap and read the table, `raise_signal()` runs the registered handler
// synchronously (the way `PyErr_CheckSignals` does right after `raise()`),
// and the signal tables, `NSIG`, `strsignal()` and `valid_signals()` match the
// host platform.  `default_int_handler` is installed for `SIGINT`, and
// `SIGPIPE` / `SIGXFSZ` start ignored on POSIX, like a fresh CPython process.
//
// Every function here works on plain `int`s.  The `Signals` / `Handlers`
// `IntEnum` layer of `Lib/signal.py` lives in `bodies/signal.rs`, which
// re-exports this module the way `from _signal import *` does.
//
// Reference: CPython 3.12 `Modules/signalmodule.c`

#[path = "signal/docs.rs"]
mod docs;

use std::cell::RefCell;
#[cfg(unix)]
use std::collections::BTreeSet;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, PyErrorKind, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

/// The docstring of a native `_signal` / `signal` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

// Per-interpreter state (`gil_local!`):
// (a) Why: `Handlers[]` of `signalmodule.c`, indexed by signal number — `int 0`
//     (`SIG_DFL`), `int 1` (`SIG_IGN`), a Python callable, or `None` for a
//     number the platform cannot install a handler for.
// (b) Rebuilt every time `_signal` is initialised; empty before that.
pyrust_core::gil_local! {
    static HANDLERS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    static WAKEUP: RefCell<WakeupState> = const { RefCell::new(WakeupState::new()) };
}

struct WakeupState {
    fd: i64,
    warn_on_full_buffer: bool,
    #[cfg(windows)]
    is_socket: bool,
}

impl WakeupState {
    const fn new() -> Self {
        Self {
            fd: -1,
            warn_on_full_buffer: true,
            #[cfg(windows)]
            is_socket: false,
        }
    }
}

#[cfg(windows)]
mod win_wakeup_ffi {
    pub(super) const SOL_SOCKET: i32 = 0xffff;
    pub(super) const SO_ERROR: i32 = 0x1007;
    pub(super) const WSAEWOULDBLOCK: i32 = 10035;

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        #[link_name = "getsockopt"]
        pub(super) fn ws_getsockopt(
            s: usize,
            level: i32,
            optname: i32,
            optval: *mut u8,
            optlen: *mut i32,
        ) -> i32;

        #[link_name = "send"]
        pub(super) fn ws_send(s: usize, buf: *const u8, len: i32, flags: i32) -> i32;

        #[link_name = "WSAGetLastError"]
        pub(super) fn wsa_get_last_error() -> i32;
    }
}

/// The signal mask of the (single) Python thread (`pthread_sigmask`).
#[cfg(unix)]
struct MaskState {
    /// Signals blocked by `pthread_sigmask`.
    blocked: BTreeSet<i64>,
    /// Blocked signals raised since, delivered once unblocked.
    pending: BTreeSet<i64>,
}

// Per-interpreter state (`gil_local!`): the mask is modelled in-process like
// the handler table, so a blocked `raise_signal()` is held back exactly as
// the kernel would hold the real signal.
#[cfg(unix)]
pyrust_core::gil_local! {
    static MASK: RefCell<MaskState> = const {
        RefCell::new(MaskState {
            blocked: BTreeSet::new(),
            pending: BTreeSet::new(),
        })
    };
}

const SIG_DFL: i64 = 0;
const SIG_IGN: i64 = 1;
const SIGINT: i64 = 2;

/// `Py_NSIG`.
pub(crate) const NSIG: i64 = {
    #[cfg(windows)]
    {
        23
    }
    #[cfg(target_os = "linux")]
    {
        65
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        32
    }
};

// CPython's `_signal` registers the Windows constants in this order.
#[cfg(windows)]
pub(crate) fn platform_signal_table() -> &'static [(&'static str, i64)] {
    &[
        ("SIGINT", 2),
        ("SIGBREAK", 21),
        ("SIGILL", 4),
        ("SIGABRT", 22),
        ("SIGFPE", 8),
        ("SIGSEGV", 11),
        ("SIGTERM", 15),
        ("CTRL_C_EVENT", 0),
        ("CTRL_BREAK_EVENT", 1),
    ]
}

#[cfg(target_os = "linux")]
pub(crate) fn platform_signal_table() -> &'static [(&'static str, i64)] {
    &[
        ("SIGHUP", libc::SIGHUP as i64),
        ("SIGINT", libc::SIGINT as i64),
        ("SIGQUIT", libc::SIGQUIT as i64),
        ("SIGILL", libc::SIGILL as i64),
        ("SIGTRAP", libc::SIGTRAP as i64),
        ("SIGABRT", libc::SIGABRT as i64),
        ("SIGIOT", libc::SIGABRT as i64),
        ("SIGBUS", libc::SIGBUS as i64),
        ("SIGFPE", libc::SIGFPE as i64),
        ("SIGKILL", libc::SIGKILL as i64),
        ("SIGUSR1", libc::SIGUSR1 as i64),
        ("SIGSEGV", libc::SIGSEGV as i64),
        ("SIGUSR2", libc::SIGUSR2 as i64),
        ("SIGPIPE", libc::SIGPIPE as i64),
        ("SIGALRM", libc::SIGALRM as i64),
        ("SIGTERM", libc::SIGTERM as i64),
        ("SIGSTKFLT", libc::SIGSTKFLT as i64),
        ("SIGCHLD", libc::SIGCHLD as i64),
        ("SIGCLD", libc::SIGCHLD as i64),
        ("SIGCONT", libc::SIGCONT as i64),
        ("SIGSTOP", libc::SIGSTOP as i64),
        ("SIGTSTP", libc::SIGTSTP as i64),
        ("SIGTTIN", libc::SIGTTIN as i64),
        ("SIGTTOU", libc::SIGTTOU as i64),
        ("SIGURG", libc::SIGURG as i64),
        ("SIGXCPU", libc::SIGXCPU as i64),
        ("SIGXFSZ", libc::SIGXFSZ as i64),
        ("SIGVTALRM", libc::SIGVTALRM as i64),
        ("SIGPROF", libc::SIGPROF as i64),
        ("SIGWINCH", libc::SIGWINCH as i64),
        ("SIGIO", libc::SIGIO as i64),
        ("SIGPOLL", libc::SIGIO as i64),
        ("SIGPWR", libc::SIGPWR as i64),
        ("SIGSYS", libc::SIGSYS as i64),
        ("SIGRTMIN", 34),
        ("SIGRTMAX", 64),
    ]
}

#[cfg(target_os = "macos")]
pub(crate) fn platform_signal_table() -> &'static [(&'static str, i64)] {
    &[
        ("SIGHUP", libc::SIGHUP as i64),
        ("SIGINT", libc::SIGINT as i64),
        ("SIGQUIT", libc::SIGQUIT as i64),
        ("SIGILL", libc::SIGILL as i64),
        ("SIGTRAP", libc::SIGTRAP as i64),
        ("SIGABRT", libc::SIGABRT as i64),
        ("SIGIOT", libc::SIGABRT as i64),
        ("SIGEMT", libc::SIGEMT as i64),
        ("SIGFPE", libc::SIGFPE as i64),
        ("SIGKILL", libc::SIGKILL as i64),
        ("SIGBUS", libc::SIGBUS as i64),
        ("SIGSEGV", libc::SIGSEGV as i64),
        ("SIGSYS", libc::SIGSYS as i64),
        ("SIGPIPE", libc::SIGPIPE as i64),
        ("SIGALRM", libc::SIGALRM as i64),
        ("SIGTERM", libc::SIGTERM as i64),
        ("SIGURG", libc::SIGURG as i64),
        ("SIGSTOP", libc::SIGSTOP as i64),
        ("SIGTSTP", libc::SIGTSTP as i64),
        ("SIGCONT", libc::SIGCONT as i64),
        ("SIGCHLD", libc::SIGCHLD as i64),
        ("SIGTTIN", libc::SIGTTIN as i64),
        ("SIGTTOU", libc::SIGTTOU as i64),
        ("SIGIO", libc::SIGIO as i64),
        ("SIGXCPU", libc::SIGXCPU as i64),
        ("SIGXFSZ", libc::SIGXFSZ as i64),
        ("SIGVTALRM", libc::SIGVTALRM as i64),
        ("SIGPROF", libc::SIGPROF as i64),
        ("SIGWINCH", libc::SIGWINCH as i64),
        ("SIGINFO", libc::SIGINFO as i64),
        ("SIGUSR1", libc::SIGUSR1 as i64),
        ("SIGUSR2", libc::SIGUSR2 as i64),
    ]
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub(crate) fn platform_signal_table() -> &'static [(&'static str, i64)] {
    &[
        ("SIGHUP", libc::SIGHUP as i64),
        ("SIGINT", libc::SIGINT as i64),
        ("SIGQUIT", libc::SIGQUIT as i64),
        ("SIGILL", libc::SIGILL as i64),
        ("SIGABRT", libc::SIGABRT as i64),
        ("SIGFPE", libc::SIGFPE as i64),
        ("SIGKILL", libc::SIGKILL as i64),
        ("SIGSEGV", libc::SIGSEGV as i64),
        ("SIGPIPE", libc::SIGPIPE as i64),
        ("SIGALRM", libc::SIGALRM as i64),
        ("SIGTERM", libc::SIGTERM as i64),
        ("SIGUSR1", libc::SIGUSR1 as i64),
        ("SIGUSR2", libc::SIGUSR2 as i64),
        ("SIGCHLD", libc::SIGCHLD as i64),
        ("SIGCONT", libc::SIGCONT as i64),
        ("SIGSTOP", libc::SIGSTOP as i64),
    ]
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn platform_signal_table() -> &'static [(&'static str, i64)] {
    &[
        ("SIGINT", 2),
        ("SIGILL", 4),
        ("SIGABRT", 6),
        ("SIGFPE", 8),
        ("SIGSEGV", 11),
        ("SIGTERM", 15),
    ]
}

/// The signal numbers `valid_signals()` reports (and `signal()` accepts).
fn valid_signal_ints() -> Vec<i64> {
    #[cfg(windows)]
    {
        vec![2, 4, 8, 11, 15, 21, 22]
    }
    #[cfg(target_os = "linux")]
    {
        // glibc reserves signals 32 and 33 for NPTL; valid signals are
        // 1..=31 and SIGRTMIN(34)..=SIGRTMAX(64), matching CPython 3.12's
        // `sigfillset()` enumeration on Linux.
        let mut out: Vec<i64> = (1..=31).collect();
        out.extend(34..=64);
        out
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        (1..NSIG).collect()
    }
    #[cfg(not(any(unix, windows)))]
    {
        vec![2, 4, 6, 8, 11, 15]
    }
}

/// Signals whose disposition cannot be changed (`SIGKILL`, `SIGSTOP`).
#[cfg(unix)]
fn is_uncatchable(sig: i64) -> bool {
    sig == libc::SIGKILL as i64 || sig == libc::SIGSTOP as i64
}

fn platform_strsignal(sig: i64) -> Option<String> {
    #[cfg(unix)]
    {
        use std::ffi::CStr;
        // SAFETY: `sig` has already been range-checked (`1 <= sig < NSIG`);
        // `libc::strsignal` returns a valid NUL-terminated C string or NULL.
        let ptr = unsafe { libc::strsignal(sig as libc::c_int) };
        if ptr.is_null() {
            None
        } else {
            Some(
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned(),
            )
        }
    }
    #[cfg(windows)]
    {
        // Exact CPython 3.12.3 Windows mapping (`Modules/signalmodule.c`).
        match sig {
            2 => Some("Interrupt".to_string()),
            4 => Some("Illegal instruction".to_string()),
            8 => Some("Floating point exception".to_string()),
            11 => Some("Segmentation fault".to_string()),
            15 => Some("Terminated".to_string()),
            22 => Some("Aborted".to_string()),
            _ => None,
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        match sig {
            2 => Some("Interrupt".to_string()),
            4 => Some("Illegal instruction".to_string()),
            6 => Some("Aborted".to_string()),
            8 => Some("Floating-point exception".to_string()),
            11 => Some("Segmentation fault".to_string()),
            15 => Some("Terminated".to_string()),
            _ => None,
        }
    }
}

fn value_error(msg: &str) -> PyError {
    PyError::named("ValueError", msg.to_string())
}

fn type_error(msg: String) -> PyError {
    PyError::named("TypeError", msg)
}

/// `OSError(EINVAL, "Invalid argument")` (`PyErr_SetFromErrno(EINVAL)`).
fn einval_error() -> PyError {
    PyError::new(PyErrorKind::OsError {
        class_name: "OSError",
        errno: 22,
        strerror: "Invalid argument".to_string(),
        filename: None,
        filename2: None,
        winerror: None,
    })
}

/// Argument Clinic's `int` converter for a signal number.
fn signum_arg(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    const OVERFLOW: &str = "Python int too large to convert to C int";
    let n = interp.value_to_isize(value, OVERFLOW)?;
    if n > i64::from(i32::MAX) || n < i64::from(i32::MIN) {
        return Err(PyError::named("OverflowError", OVERFLOW.to_string()));
    }
    Ok(n)
}

/// `_PyArg_NoKeywords` + `_PyArg_CheckPositional(name, nargs, n, n)`.
fn positional_args(args: &[ExpandedCallArg], name: &str, n: usize) -> Result<Vec<Value>> {
    // `FN_NAME` is the registry name (`_signal.signal`); CPython words the
    // errors with the bare function name.
    let name = name.rsplit('.').next().unwrap_or(name);
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "_signal.{name}() takes no keyword arguments"
        )));
    }
    if args.len() != n {
        return Err(type_error(format!(
            "{name} expected {n} argument{}, got {}",
            if n == 1 { "" } else { "s" },
            args.len()
        )));
    }
    Ok(args.iter().map(|a| a.value.clone()).collect())
}

fn call_builtin(interp: &mut Interpreter, name: &str, args: Vec<Value>) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let func = interp.get_attr(&builtins, name)?;
    let expanded: Vec<ExpandedCallArg> = args
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(func, &expanded)
}

/// `signal.SIG_DFL` / `SIG_IGN` as stored in or passed to the handler table.
fn handler_int(value: &Value) -> Option<i64> {
    match value.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        _ => None,
    }
}

/// `_signal.signal(signalnum, handler, /)`.
pub(crate) fn signal_impl(
    interp: &mut Interpreter,
    signalnum: &Value,
    handler: Value,
) -> Result<Value> {
    let sig = signum_arg(interp, signalnum)?;
    #[cfg(windows)]
    {
        // `Modules/signalmodule.c` validates against the CRT's signal set.
        if !valid_signal_ints().contains(&sig) {
            return Err(value_error("invalid signal value"));
        }
    }
    if !(1..NSIG).contains(&sig) {
        return Err(value_error("signal number out of range"));
    }
    let callable = call_builtin(interp, "callable", vec![handler.clone()])?;
    let is_callable = matches!(callable.kind(), ValueKind::Bool(true));
    if !is_callable && !matches!(handler_int(&handler), Some(SIG_DFL | SIG_IGN)) {
        return Err(type_error(
            "signal handler must be signal.SIG_IGN, signal.SIG_DFL, or a callable object"
                .to_string(),
        ));
    }
    #[cfg(unix)]
    {
        if is_uncatchable(sig) || !valid_signal_ints().contains(&sig) {
            return Err(einval_error());
        }
    }
    Ok(HANDLERS.with(|table| {
        let mut table = table.borrow_mut();
        std::mem::replace(&mut table[sig as usize], handler)
    }))
}

/// `_signal.getsignal(signalnum, /)`.
pub(crate) fn getsignal_impl(interp: &mut Interpreter, signalnum: &Value) -> Result<Value> {
    let sig = signum_arg(interp, signalnum)?;
    if !(1..NSIG).contains(&sig) {
        return Err(value_error("signal number out of range"));
    }
    Ok(HANDLERS.with(|table| table.borrow()[sig as usize].clone()))
}

/// `_signal.valid_signals()` as a list of ints.
pub(crate) fn valid_signal_values() -> Vec<Value> {
    valid_signal_ints().into_iter().map(Value::int).collect()
}

/// What `raise(sig)` does for a signal whose disposition is `SIG_DFL`.
fn default_action(sig: i64) -> Result<Value> {
    #[cfg(unix)]
    {
        // The process never replaced the OS disposition, so the real default
        // action (terminate, or ignore for `SIGCHLD` and friends) applies.
        // SAFETY: `raise` takes any signal number and has no memory effects.
        if unsafe { libc::raise(sig as libc::c_int) } != 0 {
            return Err(PyError::from_io_error(
                &std::io::Error::last_os_error(),
                None,
            ));
        }
        Ok(Value::none())
    }
    #[cfg(not(unix))]
    {
        // The Windows CRT terminates the process on the default action.
        if sig == 22 {
            std::process::abort();
        }
        std::process::exit(3);
    }
}

/// `_signal.raise_signal(signalnum, /)`.
fn raise_signal_impl(interp: &mut Interpreter, signalnum: &Value) -> Result<Value> {
    let sig = signum_arg(interp, signalnum)?;
    #[cfg(unix)]
    {
        if sig == 0 {
            // The null signal only checks that the process exists.
            return Ok(Value::none());
        }
    }
    if !valid_signal_ints().contains(&sig) {
        return Err(einval_error());
    }
    #[cfg(unix)]
    {
        let ignored =
            HANDLERS.with(|table| handler_int(&table.borrow()[sig as usize])) == Some(SIG_IGN);
        let blocked = MASK.with(|mask| mask.borrow().blocked.contains(&sig));
        if blocked {
            // A blocked signal stays pending until it is unblocked (an
            // ignored one is discarded).
            if !ignored {
                MASK.with(|mask| mask.borrow_mut().pending.insert(sig));
            }
            return Ok(Value::none());
        }
    }
    deliver(interp, sig)
}

/// Write the 1-byte signal number to the registered wakeup fd/socket (if any).
fn write_wakeup_fd(sig: i64) {
    let (fd, warn, _is_socket) = WAKEUP.with(|w| {
        let w = w.borrow();
        #[cfg(windows)]
        let is_sock = w.is_socket;
        #[cfg(not(windows))]
        let is_sock = false;
        (w.fd, w.warn_on_full_buffer, is_sock)
    });
    if fd == -1 {
        return;
    }
    let byte = [sig as u8];
    #[cfg(unix)]
    {
        loop {
            // SAFETY: `byte` is a 1-byte readable buffer and `fd` was validated
            // as non-blocking by `set_wakeup_fd`.
            let rc = unsafe { libc::write(fd as libc::c_int, byte.as_ptr().cast(), 1) };
            if rc >= 0 {
                return;
            }
            let err = std::io::Error::last_os_error();
            let code = err.raw_os_error().unwrap_or(0);
            if code == libc::EINTR {
                continue;
            }
            if (code == libc::EAGAIN || code == libc::EWOULDBLOCK) && !warn {
                return;
            }
            if warn {
                eprintln!(
                    "Exception ignored when trying to write to the signal wakeup fd:\nOSError: {err}"
                );
            }
            return;
        }
    }
    #[cfg(windows)]
    {
        if _is_socket {
            // SAFETY: `byte` is a 1-byte readable buffer and `fd` was validated as a socket.
            let rc = unsafe { win_wakeup_ffi::ws_send(fd as usize, byte.as_ptr(), 1, 0) };
            if rc < 0 {
                // SAFETY: plain Winsock error query.
                let code = unsafe { win_wakeup_ffi::wsa_get_last_error() };
                if code == win_wakeup_ffi::WSAEWOULDBLOCK && !warn {
                    return;
                }
                if warn {
                    let err = std::io::Error::from_raw_os_error(code);
                    eprintln!(
                        "Exception ignored when trying to write to the signal wakeup fd:\nOSError: {err}"
                    );
                }
            }
        } else if let Some(handle) = crate::builtin_modules::os::fd_ops::lookup_win_handle(fd) {
            let mut written: u32 = 0;
            // SAFETY: `handle` is an open Win32 handle from `os::fd_ops` and `byte` is 1 byte.
            let ok = unsafe {
                windows_sys::Win32::Storage::FileSystem::WriteFile(
                    handle as windows_sys::Win32::Foundation::HANDLE,
                    byte.as_ptr(),
                    1,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 && warn {
                let err = std::io::Error::last_os_error();
                eprintln!(
                    "Exception ignored when trying to write to the signal wakeup fd:\nOSError: {err}"
                );
            }
        }
    }
}

/// Check that the caller is on the interpreter's main thread.
fn check_main_thread(interp: &mut Interpreter) -> Result<()> {
    let is_main = std::ptr::eq(
        pyrust_core::active_tls(),
        pyrust_core::home_tls_owner().as_ptr(),
    );
    if !is_main {
        return Err(value_error(
            "set_wakeup_fd only works in main thread of the main interpreter",
        ));
    }
    if let Ok(modules) = interp.import_module_registry()
        && let Some(threading_mod) = modules
            .as_dict()
            .and_then(|d| d.get(&crate::value::PyKey::str_from("threading")).cloned())
        && !threading_mod.is_none()
        && let Ok(current_fn) = interp.get_attr(&threading_mod, "current_thread")
        && let Ok(main_fn) = interp.get_attr(&threading_mod, "main_thread")
    {
        let current = interp.call_function_expanded(current_fn, &[])?;
        let main = interp.call_function_expanded(main_fn, &[])?;
        if !current.is_identical_to(&main) {
            return Err(value_error(
                "set_wakeup_fd only works in main thread of the main interpreter",
            ));
        }
    }
    Ok(())
}

/// `_signal.set_wakeup_fd(fd, /, *, warn_on_full_buffer=True)`.
fn set_wakeup_fd_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let pos: Vec<&Value> = args
        .iter()
        .filter(|a| a.name.is_none())
        .map(|a| &a.value)
        .collect();
    if pos.is_empty() {
        return Err(type_error(
            "set_wakeup_fd() takes exactly 1 positional argument (0 given)".to_string(),
        ));
    }
    if pos.len() > 1 {
        return Err(type_error(format!(
            "set_wakeup_fd() takes at most 1 positional argument ({} given)",
            pos.len()
        )));
    }
    let mut warn_val: Option<&Value> = None;
    for arg in args {
        if let Some(name) = arg.name.as_deref() {
            if name == "warn_on_full_buffer" {
                warn_val = Some(&arg.value);
            } else {
                return Err(type_error(format!(
                    "'{name}' is an invalid keyword argument for set_wakeup_fd()"
                )));
            }
        }
    }
    let fd_val = pos[0];
    let fd: i64 = {
        #[cfg(windows)]
        const OVERFLOW: &str = "int too big to convert";
        #[cfg(not(windows))]
        const OVERFLOW: &str = "Python int too large to convert to C long";
        let n = interp.value_to_isize(fd_val, OVERFLOW)?;
        #[cfg(unix)]
        if n > i64::from(i32::MAX) || n < i64::from(i32::MIN) {
            return Err(PyError::named("OverflowError", OVERFLOW.to_string()));
        }
        n
    };
    let warn_on_full_buffer = match warn_val {
        Some(v) => crate::builtin_modules::bz2::support::truthy(interp, v)?,
        None => true,
    };

    check_main_thread(interp)?;

    #[cfg(windows)]
    let mut is_socket = false;

    if fd != -1 {
        #[cfg(unix)]
        {
            // SAFETY: `fcntl(F_GETFL)` has no memory-safety preconditions.
            let flags = unsafe { libc::fcntl(fd as libc::c_int, libc::F_GETFL, 0) };
            if flags == -1 {
                return Err(PyError::from_io_error(
                    &std::io::Error::last_os_error(),
                    None,
                ));
            }
            if (flags & libc::O_NONBLOCK) == 0 {
                return Err(value_error(&format!(
                    "the fd {fd} must be in non-blocking mode"
                )));
            }
        }
        #[cfg(windows)]
        {
            let mut so_err: i32 = 0;
            let mut so_len: i32 = std::mem::size_of::<i32>() as i32;
            // SAFETY: `so_err` and `so_len` are valid writable stack variables.
            let rc = unsafe {
                win_wakeup_ffi::ws_getsockopt(
                    fd as usize,
                    win_wakeup_ffi::SOL_SOCKET,
                    win_wakeup_ffi::SO_ERROR,
                    (&mut so_err as *mut i32).cast::<u8>(),
                    &mut so_len,
                )
            };
            if rc == 0 {
                is_socket = true;
            } else if crate::builtin_modules::os::fd_ops::lookup_win_handle(fd).is_some() {
                is_socket = false;
            } else {
                return Err(PyError::from_io_error(
                    &crate::builtin_modules::os::fd_ops::ebadf_error(),
                    None,
                ));
            }
        }
    }

    let prev = WAKEUP.with(|w| {
        let mut w = w.borrow_mut();
        let old = w.fd;
        w.fd = fd;
        w.warn_on_full_buffer = warn_on_full_buffer;
        #[cfg(windows)]
        {
            w.is_socket = is_socket;
        }
        old
    });
    Ok(Value::int(prev))
}

/// Run the disposition of `sig`: the Python handler, nothing for `SIG_IGN`,
/// or the platform default action.
fn deliver(interp: &mut Interpreter, sig: i64) -> Result<Value> {
    let handler = HANDLERS.with(|table| table.borrow()[sig as usize].clone());
    match handler_int(&handler) {
        Some(SIG_IGN) => Ok(Value::none()),
        Some(_) => default_action(sig),
        None if handler.is_none() => Ok(Value::none()),
        None => {
            write_wakeup_fd(sig);
            let frame = interp.build_frame_object(0, pyrust_core::get_current_vm_line() as i64);
            let call_args = [
                ExpandedCallArg {
                    name: None,
                    value: Value::int(sig),
                },
                ExpandedCallArg {
                    name: None,
                    value: frame,
                },
            ];
            interp.call_function_expanded(handler, &call_args)?;
            Ok(Value::none())
        }
    }
}

/// `iterable_to_sigset`: the signal numbers of `mask`, each validated.
#[cfg(unix)]
fn sigset_arg(interp: &mut Interpreter, mask: &Value) -> Result<BTreeSet<i64>> {
    let mut out = BTreeSet::new();
    for item in interp.collect_iterable(mask)? {
        let sig = signum_arg(interp, &item)?;
        if !(1..NSIG).contains(&sig) {
            return Err(value_error(&format!(
                "signal number {sig} out of range [1; {}]",
                NSIG - 1
            )));
        }
        out.insert(sig);
    }
    Ok(out)
}

/// A set of signal numbers as a Python `set` of ints.
#[cfg(unix)]
fn sigset_value(interp: &mut Interpreter, sigs: &BTreeSet<i64>) -> Result<Value> {
    let items = sigs.iter().map(|&s| Value::int(s)).collect();
    call_builtin(interp, "set", vec![Value::list(items)])
}

/// `_signal.sigpending()`: the blocked signals raised so far.
#[cfg(unix)]
pub(crate) fn sigpending_impl(interp: &mut Interpreter) -> Result<Value> {
    let pending = MASK.with(|state| state.borrow().pending.clone());
    sigset_value(interp, &pending)
}

/// `_signal.pthread_sigmask(how, mask, /)`: returns the previous mask.
#[cfg(unix)]
pub(crate) fn pthread_sigmask_impl(
    interp: &mut Interpreter,
    how: &Value,
    mask: &Value,
) -> Result<Value> {
    let how = signum_arg(interp, how)?;
    let requested = sigset_arg(interp, mask)?;
    // The kernel never blocks these.
    let unblockable = |s: &i64| is_uncatchable(*s) || !valid_signal_ints().contains(s);
    let (old, unblocked) = MASK.with(|state| {
        let mut state = state.borrow_mut();
        let old = state.blocked.clone();
        let next: Option<BTreeSet<i64>> = match how {
            h if h == libc::SIG_BLOCK as i64 => Some(old.union(&requested).copied().collect()),
            h if h == libc::SIG_UNBLOCK as i64 => {
                Some(old.difference(&requested).copied().collect())
            }
            h if h == libc::SIG_SETMASK as i64 => Some(requested.clone()),
            _ => None,
        };
        let Some(mut next) = next else {
            return (old, None);
        };
        next.retain(|s| !unblockable(s));
        state.blocked = next;
        let ready: Vec<i64> = state
            .pending
            .iter()
            .copied()
            .filter(|s| !state.blocked.contains(s))
            .collect();
        for sig in &ready {
            state.pending.remove(sig);
        }
        (old, Some(ready))
    });
    let Some(ready) = unblocked else {
        return Err(einval_error());
    };
    // Unblocking a pending signal delivers it before the call returns.
    for sig in ready {
        deliver(interp, sig)?;
    }
    sigset_value(interp, &old)
}

/// Initialise the module: signal constants and a fresh `Handlers[]` table.
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    {
        let mut m = module.borrow_mut();
        m.insert_attr("NSIG".to_string(), Value::int(NSIG));
        for &(name, num) in platform_signal_table() {
            m.insert_attr(name.to_string(), Value::int(num));
        }
        m.insert_attr("SIG_DFL".to_string(), Value::int(SIG_DFL));
        m.insert_attr("SIG_IGN".to_string(), Value::int(SIG_IGN));
        #[cfg(unix)]
        {
            m.insert_attr("SIG_BLOCK".to_string(), Value::int(libc::SIG_BLOCK as i64));
            m.insert_attr(
                "SIG_UNBLOCK".to_string(),
                Value::int(libc::SIG_UNBLOCK as i64),
            );
            m.insert_attr(
                "SIG_SETMASK".to_string(),
                Value::int(libc::SIG_SETMASK as i64),
            );
        }
    }
    #[cfg(unix)]
    {
        MASK.with(|mask| {
            let mut mask = mask.borrow_mut();
            mask.blocked.clear();
            mask.pending.clear();
        });
    }
    let default_int_handler = module
        .borrow()
        .get_attr_value("default_int_handler")
        .unwrap_or_else(Value::none);
    let mut table = vec![Value::none(); NSIG as usize];
    for sig in valid_signal_ints() {
        table[sig as usize] = Value::int(SIG_DFL);
    }
    table[SIGINT as usize] = default_int_handler;
    #[cfg(unix)]
    {
        for sig in [libc::SIGPIPE as usize, libc::SIGXFSZ as usize] {
            if sig < table.len() && !table[sig].is_none() {
                table[sig] = Value::int(SIG_IGN);
            }
        }
    }
    HANDLERS.with(|handlers| *handlers.borrow_mut() = table);
    WAKEUP.with(|wakeup| *wakeup.borrow_mut() = WakeupState::new());
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
    }

    fn default_int_handler(args) -> Result<Value> {
        let _ = _interp;
        positional_args(args, FN_NAME, 2)?;
        Err(PyError::named("KeyboardInterrupt", ""))
    }

    fn signal(args) -> Result<Value> {
        let vals = positional_args(args, FN_NAME, 2)?;
        signal_impl(_interp, &vals[0], vals[1].clone())
    }

    fn raise_signal(args) -> Result<Value> {
        let vals = positional_args(args, FN_NAME, 1)?;
        raise_signal_impl(_interp, &vals[0])
    }

    fn strsignal(args) -> Result<Value> {
        let vals = positional_args(args, FN_NAME, 1)?;
        let sig = signum_arg(_interp, &vals[0])?;
        if !(1..NSIG).contains(&sig) {
            return Err(value_error("signal number out of range"));
        }
        Ok(match platform_strsignal(sig) {
            Some(text) => Value::string(text),
            None => Value::none(),
        })
    }

    fn getsignal(args) -> Result<Value> {
        let vals = positional_args(args, FN_NAME, 1)?;
        getsignal_impl(_interp, &vals[0])
    }

    fn set_wakeup_fd(args) -> Result<Value> {
        set_wakeup_fd_impl(_interp, args)
    }

    #[cfg(unix)]
    fn pthread_sigmask(args) -> Result<Value> {
        let vals = positional_args(args, FN_NAME, 2)?;
        pthread_sigmask_impl(_interp, &vals[0], &vals[1])
    }

    #[cfg(unix)]
    fn sigpending(args) -> Result<Value> {
        positional_args(args, FN_NAME, 0)?;
        sigpending_impl(_interp)
    }

    fn valid_signals(args) -> Result<Value> {
        if args.iter().any(|a| a.name.is_some()) {
            return Err(type_error(
                "_signal.valid_signals() takes no keyword arguments".to_string(),
            ));
        }
        if !args.is_empty() {
            return Err(type_error(format!(
                "_signal.valid_signals() takes no arguments ({} given)",
                args.len()
            )));
        }
        call_builtin(_interp, "set", vec![Value::list(valid_signal_values())])
    }
}
