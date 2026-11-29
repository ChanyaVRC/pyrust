//! CPython `initialize_locals` argument binding for the `def`s of
//! `Lib/subprocess.py`.
//!
//! They are plain Python functions in CPython, so their `TypeError`s use the
//! interpreter's wording and check order: keyword arguments first
//! (positional-only names, unknown names, duplicates), then too many
//! positional arguments, then missing positional arguments.

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

use super::support::type_error;

/// The signature of one Python `def`.
pub(super) struct Sig {
    /// `co_qualname` (`"Popen.communicate"`).
    pub(super) qualname: &'static str,
    /// Positional parameters, `self` / `cls` included.
    pub(super) params: &'static [&'static str],
    /// How many trailing `params` have defaults.
    pub(super) defaults: usize,
    /// `*args` present.
    pub(super) var_pos: bool,
    /// Keyword-only parameters; every one in `subprocess` has a default.
    pub(super) kwonly: &'static [&'static str],
    /// `**kwargs` present.
    pub(super) var_kw: bool,
}

/// `def qualname(params...)` with `defaults` trailing defaults.
pub(super) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        var_pos: false,
        kwonly: &[],
        var_kw: false,
    }
}

/// `def qualname(params..., *, kwonly...)`.
pub(super) const fn sig_kw(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    kwonly: &'static [&'static str],
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        var_pos: false,
        kwonly,
        var_kw: false,
    }
}

/// `def qualname(*popenargs, kwonly..., **kwargs)`.
pub(super) const fn sig_star(qualname: &'static str, kwonly: &'static [&'static str]) -> Sig {
    Sig {
        qualname,
        params: &[],
        defaults: 0,
        var_pos: true,
        kwonly,
        var_kw: true,
    }
}

/// Arguments bound to a [`Sig`].
pub(super) struct Bound {
    /// The positional slots followed by the keyword-only slots, `None` where
    /// the default applies.
    slots: Vec<Option<Value>>,
    /// Extra positional arguments collected by `*args`.
    pub(super) var_pos: Vec<Value>,
    /// Extra keyword arguments collected by `**kwargs`, in call order.
    pub(super) var_kw: Vec<(String, Value)>,
}

impl Bound {
    /// The bound value of slot `i`, or `None` when it was not passed.
    pub(super) fn take(&mut self, i: usize) -> Option<Value> {
        self.slots[i].take()
    }

    /// The bound value of slot `i`, or `dflt()` when it was not passed.
    pub(super) fn or(&mut self, i: usize, dflt: impl FnOnce() -> Value) -> Value {
        self.slots[i].take().unwrap_or_else(dflt)
    }

    /// The bound value of slot `i`, or Python `None`.
    pub(super) fn or_none(&mut self, i: usize) -> Value {
        self.or(i, Value::none)
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// `'a'`, `'a' and 'b'`, `'a', 'b', and 'c'` (CPython's `format_missing`).
fn format_names(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
    match quoted.len() {
        0 => String::new(),
        1 => quoted[0].clone(),
        2 => format!("{} and {}", quoted[0], quoted[1]),
        n => format!("{}, and {}", quoted[..n - 1].join(", "), quoted[n - 1]),
    }
}

/// Bind call arguments the way CPython binds a Python function's.
pub(super) fn bind(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    let n = sig.params.len();
    let mut slots: Vec<Option<Value>> = vec![None; n + sig.kwonly.len()];
    let mut var_pos = Vec::new();
    let mut given = 0usize;
    for arg in args.iter().filter(|a| a.name.is_none()) {
        if given < n {
            slots[given] = Some(arg.value.clone());
        } else if sig.var_pos {
            var_pos.push(arg.value.clone());
        }
        given += 1;
    }
    let mut var_kw = Vec::new();
    for arg in args {
        let Some(name) = arg.name.as_deref() else {
            continue;
        };
        let position = sig
            .params
            .iter()
            .chain(sig.kwonly.iter())
            .position(|param| *param == name);
        match position {
            Some(i) if slots[i].is_some() => {
                return Err(type_error(format!(
                    "{}() got multiple values for argument '{name}'",
                    sig.qualname
                )));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None if sig.var_kw => {
                if var_kw.iter().any(|(k, _): &(String, Value)| k == name) {
                    return Err(type_error(format!(
                        "{}() got multiple values for keyword argument '{name}'",
                        sig.qualname
                    )));
                }
                var_kw.push((name.to_string(), arg.value.clone()));
            }
            None => {
                return Err(type_error(format!(
                    "{}() got an unexpected keyword argument '{name}'",
                    sig.qualname
                )));
            }
        }
    }
    if given > n && !sig.var_pos {
        let kwonly_given = slots[n..].iter().filter(|s| s.is_some()).count();
        let (takes, plural_s) = if sig.defaults > 0 {
            (format!("from {} to {n}", n - sig.defaults), "s")
        } else {
            (n.to_string(), plural(n))
        };
        let kwonly_sig = if kwonly_given > 0 {
            format!(
                " positional argument{} (and {kwonly_given} keyword-only argument{})",
                plural(given),
                plural(kwonly_given)
            )
        } else {
            String::new()
        };
        return Err(type_error(format!(
            "{}() takes {takes} positional argument{plural_s} but {given}{kwonly_sig} {} given",
            sig.qualname,
            if given == 1 && kwonly_given == 0 {
                "was"
            } else {
                "were"
            }
        )));
    }
    let required = n - sig.defaults;
    let missing: Vec<&str> = (0..required)
        .filter(|&i| slots[i].is_none())
        .map(|i| sig.params[i])
        .collect();
    if !missing.is_empty() {
        return Err(type_error(format!(
            "{}() missing {} required positional argument{}: {}",
            sig.qualname,
            missing.len(),
            plural(missing.len()),
            format_names(&missing)
        )));
    }
    Ok(Bound {
        slots,
        var_pos,
        var_kw,
    })
}

// --- the `def`s of `Lib/subprocess.py` ---------------------------------------

pub(super) const CPE_INIT: Sig = sig(
    "CalledProcessError.__init__",
    &["self", "returncode", "cmd", "output", "stderr"],
    2,
);
pub(super) const CPE_STR: Sig = sig("CalledProcessError.__str__", &["self"], 0);
pub(super) const TE_INIT: Sig = sig(
    "TimeoutExpired.__init__",
    &["self", "cmd", "timeout", "output", "stderr"],
    2,
);
pub(super) const TE_STR: Sig = sig("TimeoutExpired.__str__", &["self"], 0);

#[cfg(windows)]
pub(super) const STARTUPINFO_INIT: Sig = sig_kw(
    "STARTUPINFO.__init__",
    &["self"],
    0,
    &[
        "dwFlags",
        "hStdInput",
        "hStdOutput",
        "hStdError",
        "wShowWindow",
        "lpAttributeList",
    ],
);
#[cfg(windows)]
pub(super) const STARTUPINFO_COPY: Sig = sig("STARTUPINFO.copy", &["self"], 0);
#[cfg(windows)]
pub(super) const HANDLE_CLOSE: Sig = sig("Handle.Close", &["self", "CloseHandle"], 1);
#[cfg(windows)]
pub(super) const HANDLE_DETACH: Sig = sig("Handle.Detach", &["self"], 0);
#[cfg(windows)]
pub(super) const HANDLE_REPR: Sig = sig("Handle.__repr__", &["self"], 0);

#[cfg(unix)]
pub(super) const CLEANUP: Sig = sig("_cleanup", &[], 0);
pub(super) const OPTIM_ARGS: Sig = sig("_optim_args_from_interpreter_flags", &[], 0);
pub(super) const ARGS_FROM_FLAGS: Sig = sig("_args_from_interpreter_flags", &[], 0);
pub(super) const TEXT_ENCODING: Sig = sig("_text_encoding", &[], 0);
pub(super) const CALL: Sig = sig_star("call", &["timeout"]);
pub(super) const CHECK_CALL: Sig = sig_star("check_call", &[]);
pub(super) const CHECK_OUTPUT: Sig = sig_star("check_output", &["timeout"]);
pub(super) const RUN: Sig = sig_star("run", &["input", "capture_output", "timeout", "check"]);
pub(super) const LIST2CMDLINE: Sig = sig("list2cmdline", &["seq"], 0);
pub(super) const GETSTATUSOUTPUT: Sig =
    sig_kw("getstatusoutput", &["cmd"], 0, &["encoding", "errors"]);
pub(super) const GETOUTPUT: Sig = sig_kw("getoutput", &["cmd"], 0, &["encoding", "errors"]);
pub(super) const USE_POSIX_SPAWN: Sig = sig("_use_posix_spawn", &[], 0);

pub(super) const CP_INIT: Sig = sig(
    "CompletedProcess.__init__",
    &["self", "args", "returncode", "stdout", "stderr"],
    2,
);
pub(super) const CP_REPR: Sig = sig("CompletedProcess.__repr__", &["self"], 0);
pub(super) const CP_CHECK_RETURNCODE: Sig = sig("CompletedProcess.check_returncode", &["self"], 0);

pub(super) const POPEN_INIT: Sig = sig_kw(
    "Popen.__init__",
    &[
        "self",
        "args",
        "bufsize",
        "executable",
        "stdin",
        "stdout",
        "stderr",
        "preexec_fn",
        "close_fds",
        "shell",
        "cwd",
        "env",
        "universal_newlines",
        "startupinfo",
        "creationflags",
        "restore_signals",
        "start_new_session",
        "pass_fds",
    ],
    16,
    &[
        "user",
        "group",
        "extra_groups",
        "encoding",
        "errors",
        "text",
        "umask",
        "pipesize",
        "process_group",
    ],
);
pub(super) const POPEN_REPR: Sig = sig("Popen.__repr__", &["self"], 0);
pub(super) const POPEN_TRANSLATE_NEWLINES: Sig = sig(
    "Popen._translate_newlines",
    &["self", "data", "encoding", "errors"],
    0,
);
pub(super) const POPEN_ENTER: Sig = sig("Popen.__enter__", &["self"], 0);
pub(super) const POPEN_EXIT: Sig = sig(
    "Popen.__exit__",
    &["self", "exc_type", "value", "traceback"],
    0,
);
pub(super) const POPEN_DEL: Sig = sig("Popen.__del__", &["self", "_maxsize", "_warn"], 2);
pub(super) const POPEN_STDIN_WRITE: Sig = sig("Popen._stdin_write", &["self", "input"], 0);
pub(super) const POPEN_COMMUNICATE: Sig =
    sig("Popen.communicate", &["self", "input", "timeout"], 2);
pub(super) const POPEN_POLL: Sig = sig("Popen.poll", &["self"], 0);
pub(super) const POPEN_REMAINING_TIME: Sig = sig("Popen._remaining_time", &["self", "endtime"], 0);
pub(super) const POPEN_CHECK_TIMEOUT: Sig = sig(
    "Popen._check_timeout",
    &[
        "self",
        "endtime",
        "orig_timeout",
        "stdout_seq",
        "stderr_seq",
        "skip_check_and_raise",
    ],
    1,
);
pub(super) const POPEN_WAIT: Sig = sig("Popen.wait", &["self", "timeout"], 1);
#[cfg(windows)]
pub(super) const POPEN_INTERNAL_POLL: Sig = sig(
    "Popen._internal_poll",
    &[
        "self",
        "_deadstate",
        "_WaitForSingleObject",
        "_WAIT_OBJECT_0",
        "_GetExitCodeProcess",
    ],
    4,
);
#[cfg(unix)]
pub(super) const POPEN_INTERNAL_POLL: Sig = sig(
    "Popen._internal_poll",
    &["self", "_deadstate", "_waitpid", "_WNOHANG", "_ECHILD"],
    4,
);
pub(super) const POPEN_WAIT_IMPL: Sig = sig("Popen._wait", &["self", "timeout"], 0);
pub(super) const POPEN_COMMUNICATE_IMPL: Sig = sig(
    "Popen._communicate",
    &["self", "input", "endtime", "orig_timeout"],
    0,
);
pub(super) const POPEN_SEND_SIGNAL: Sig = sig("Popen.send_signal", &["self", "sig"], 0);
pub(super) const POPEN_TERMINATE: Sig = sig("Popen.terminate", &["self"], 0);
#[cfg(unix)]
pub(super) const POPEN_KILL: Sig = sig("Popen.kill", &["self"], 0);
