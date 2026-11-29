//! Atomic creation: `_os.open(file, flags, 0o600)` / `_os.mkdir(file, 0o700)`
//! done natively, `_mkstemp_inner`, `mkstemp`, `mkdtemp`, `mktemp` and
//! `_exists`.

use std::path::Path;

use crate::builtin_modules::json::args::{self, Sig};
use crate::builtin_modules::os::{O_CREAT, O_EXCL, O_RDWR, O_TRUNC, O_WRONLY};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::names::{candidate_path, next_name, sanitize_params};
use super::support::{
    EEXIST, OutputType, global, os_call, os_error, os_path_call, path_display, sig, truthy,
    try_except, windows,
};

/// `os.O_TEMPORARY` (MSVC `_O_TEMPORARY`): delete the file when its last
/// handle closes.  The runtime's `os` does not export it, so the module
/// carries the CRT value for the flag set `NamedTemporaryFile` builds.
#[cfg(windows)]
pub(super) const O_TEMPORARY: i64 = 0x0040;

const SIG_MKSTEMP_INNER: Sig = sig(
    "_mkstemp_inner",
    &["dir", "pre", "suf", "flags", "output_type"],
    0,
    &[],
);
const SIG_MKSTEMP: Sig = sig("mkstemp", &["suffix", "prefix", "dir", "text"], 4, &[]);
const SIG_MKDTEMP: Sig = sig("mkdtemp", &["suffix", "prefix", "dir"], 3, &[]);
const SIG_MKTEMP: Sig = sig("mktemp", &["suffix", "prefix", "dir"], 3, &[]);
const SIG_EXISTS: Sig = sig("_exists", &["fn"], 0, &[]);

/// The outcome of one exclusive-creation attempt, sorted the way the
/// source's `except` clauses sort the `OSError` it may raise.
pub(super) enum Created<T> {
    File(T),
    /// `FileExistsError`: try the next name.
    Exists,
    /// `PermissionError`: on Windows also what a directory of the same name
    /// gives.
    Denied(std::io::Error),
    Failed(std::io::Error),
}

fn classify<T>(result: std::io::Result<T>) -> Created<T> {
    match result {
        Ok(value) => Created::File(value),
        Err(err) => match err.kind() {
            std::io::ErrorKind::AlreadyExists => Created::Exists,
            std::io::ErrorKind::PermissionDenied => Created::Denied(err),
            _ => Created::Failed(err),
        },
    }
}

/// `_os.open(path, flags, 0o600)` for the flag sets this module builds
/// (`O_RDWR | O_CREAT | O_EXCL`, plus `O_NOFOLLOW` / `O_BINARY` /
/// `O_TEMPORARY` where the platform has them).
pub(super) fn open_flags(path: &Path, flags: i64) -> Created<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    if flags & O_RDWR != 0 {
        opts.read(true).write(true);
    } else if flags & O_WRONLY != 0 {
        opts.write(true);
    } else {
        opts.read(true);
    }
    if flags & O_CREAT != 0 {
        if flags & O_EXCL != 0 {
            opts.create_new(true);
        } else {
            opts.create(true).truncate(flags & O_TRUNC != 0);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags((flags as libc::c_int) & libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        if flags & O_TEMPORARY != 0 {
            // `_O_TEMPORARY` is `FILE_FLAG_DELETE_ON_CLOSE`; std's default
            // share mode already includes `FILE_SHARE_DELETE`.
            opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE);
        }
    }
    classify(opts.open(path))
}

/// `_os.mkdir(path, 0o700)`.
fn mkdir_private(path: &Path) -> Created<()> {
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    classify(builder.create(path))
}

/// `_os.path.isdir(dir) and _os.access(dir, _os.W_OK)`: the source's test
/// for a `PermissionError` that a same-named directory caused on Windows.
pub(super) fn is_writable_dir(interp: &mut Interpreter, dir: &Value) -> Result<bool> {
    let is_dir = os_path_call(interp, "isdir", std::slice::from_ref(dir))?;
    if !truthy(interp, &is_dir)? {
        return Ok(false);
    }
    let w_ok = os_call(interp, "access", &[dir.clone(), Value::int(2)])?;
    truthy(interp, &w_ok)
}

/// `sys.audit(event, path)`.
fn audit(interp: &mut Interpreter, event: &str, path: &Value) -> Result<()> {
    let sys = global("_sys")?;
    if let Some(hook) = super::support::getattr_opt(interp, &sys, "audit")? {
        super::support::call(interp, hook, &[Value::string(event), path.clone()])?;
    }
    Ok(())
}

fn tmp_max() -> Result<usize> {
    let value = global("TMP_MAX")?;
    Ok(value
        .as_int()
        .map_or(0, |n| usize::try_from(n).unwrap_or(0)))
}

/// `_get_candidate_names()` through the module global, which callers (and
/// CPython's own tests) may patch.
fn candidate_names(interp: &mut Interpreter) -> Result<Value> {
    let function = global("_get_candidate_names")?;
    super::support::call(interp, function, &[])
}

/// `_mkstemp_inner(dir, pre, suf, flags, output_type)`: `(fd, file)`.
pub(super) fn mkstemp_inner(
    interp: &mut Interpreter,
    dir: &Value,
    pre: &Value,
    suf: &Value,
    flags: i64,
    output: OutputType,
) -> Result<(i64, Value)> {
    let dir = os_path_call(interp, "abspath", std::slice::from_ref(dir))?;
    let names = candidate_names(interp)?;

    for _ in 0..tmp_max()? {
        let name = next_name(interp, &names, output)?;
        let file = candidate_path(interp, &dir, pre, &name, suf)?;
        audit(interp, "tempfile.mkstemp", &file)?;
        let path = super::support::fs_path(interp, &file)?;
        match open_flags(&path, flags) {
            Created::File(handle) => {
                let fd = crate::builtin_modules::os::register_fd(handle);
                return Ok((fd, file));
            }
            Created::Exists => {} // try again
            Created::Denied(err) => {
                // This exception is thrown when a directory with the chosen
                // name already exists on windows.
                if windows() && is_writable_dir(interp, &dir)? {
                    continue;
                }
                return Err(PyError::from_io_error(&err, Some(&path_display(&file))));
            }
            Created::Failed(err) => {
                return Err(PyError::from_io_error(&err, Some(&path_display(&file))));
            }
        }
    }
    Err(os_error(
        "FileExistsError",
        EEXIST,
        "No usable temporary file name found",
    ))
}

fn int_flags(value: &Value) -> Result<i64> {
    value.as_int().ok_or_else(|| {
        super::support::type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            crate::interpreter::value_type_name_str(value)
        ))
    })
}

pub(super) fn mkstemp_inner_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_MKSTEMP_INNER, args)?;
    let dir = b.take_or_none(0);
    let pre = b.take_or_none(1);
    let suf = b.take_or_none(2);
    let flags = int_flags(&b.take_or_none(3))?;
    let output = OutputType::of_class(&b.take_or_none(4))?;
    let (fd, file) = mkstemp_inner(interp, &dir, &pre, &suf, flags, output)?;
    Ok(Value::tuple(vec![Value::int(fd), file]))
}

/// The module global holding an open-flags set (`_bin_openflags`).
pub(super) fn global_flags(name: &str) -> Result<i64> {
    int_flags(&global(name)?)
}

/// `mkstemp(suffix=None, prefix=None, dir=None, text=False)`.
pub(super) fn mkstemp(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_MKSTEMP, args)?;
    let suffix = b.take_or_none(0);
    let prefix = b.take_or_none(1);
    let dir = b.take_or_none(2);
    let text = b.take_or(3, || Value::bool_(false));
    let s = sanitize_params(interp, prefix, suffix, dir)?;
    let flags = if truthy(interp, &text)? {
        global_flags("_text_openflags")?
    } else {
        global_flags("_bin_openflags")?
    };
    let (fd, file) = mkstemp_inner(interp, &s.dir, &s.prefix, &s.suffix, flags, s.output)?;
    Ok(Value::tuple(vec![Value::int(fd), file]))
}

/// `mkdtemp(suffix=None, prefix=None, dir=None)`.
pub(super) fn mkdtemp_values(
    interp: &mut Interpreter,
    suffix: Value,
    prefix: Value,
    dir: Value,
) -> Result<Value> {
    let s = sanitize_params(interp, prefix, suffix, dir)?;
    let names = candidate_names(interp)?;

    for _ in 0..tmp_max()? {
        let name = next_name(interp, &names, s.output)?;
        let file = candidate_path(interp, &s.dir, &s.prefix, &name, &s.suffix)?;
        audit(interp, "tempfile.mkdtemp", &file)?;
        let path = super::support::fs_path(interp, &file)?;
        match mkdir_private(&path) {
            Created::File(()) => return os_path_call(interp, "abspath", &[file]),
            Created::Exists => {} // try again
            Created::Denied(err) => {
                // This exception is thrown when a directory with the chosen
                // name already exists on windows.
                if windows() && is_writable_dir(interp, &s.dir)? {
                    continue;
                }
                return Err(PyError::from_io_error(&err, Some(&path_display(&file))));
            }
            Created::Failed(err) => {
                return Err(PyError::from_io_error(&err, Some(&path_display(&file))));
            }
        }
    }
    Err(os_error(
        "FileExistsError",
        EEXIST,
        "No usable temporary directory name found",
    ))
}

pub(super) fn mkdtemp(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_MKDTEMP, args)?;
    let suffix = b.take_or_none(0);
    let prefix = b.take_or_none(1);
    let dir = b.take_or_none(2);
    mkdtemp_values(interp, suffix, prefix, dir)
}

/// `_exists(fn)`.
pub(super) fn exists(interp: &mut Interpreter, path: &Value) -> Result<bool> {
    let probe = try_except(interp, &["OSError"], |interp| {
        os_call(interp, "lstat", std::slice::from_ref(path))
    })?;
    Ok(probe.is_ok())
}

pub(super) fn exists_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_EXISTS, args)?;
    let path = b.take_or_none(0);
    Ok(Value::bool_(exists(interp, &path)?))
}

/// `mktemp(suffix="", prefix=template, dir=None)`.  The `prefix` default is
/// the value `template` had when the module was defined, `"tmp"`.
pub(super) fn mktemp(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_MKTEMP, args)?;
    let suffix = b.take_or(0, || Value::string(""));
    let prefix = b.take_or(1, || Value::string("tmp"));
    let mut dir = b.take_or_none(2);

    if dir.is_none() {
        dir = super::names::gettempdir(interp)?;
    }

    let names = candidate_names(interp)?;
    for _ in 0..tmp_max()? {
        let name = next_name(interp, &names, OutputType::Str)?;
        let file = candidate_path(interp, &dir, &prefix, &name, &suffix)?;
        let exists_fn = global("_exists")?;
        let found = super::support::call(interp, exists_fn, std::slice::from_ref(&file))?;
        if !truthy(interp, &found)? {
            return Ok(file);
        }
    }
    Err(os_error(
        "FileExistsError",
        EEXIST,
        "No usable temporary filename found",
    ))
}
