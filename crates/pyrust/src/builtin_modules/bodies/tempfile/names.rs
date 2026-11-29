//! Names and directories: `_infer_return_type`, `_sanitize_params`,
//! `_RandomNameSequence`, `_candidate_tempdir_list`, `_get_default_tempdir`,
//! `_get_candidate_names`, `gettempprefix[b]` and `gettempdir[b]`.

use std::io::Write;

use crate::builtin_modules::json::args::{self, Sig};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::create::{self, Created};
use super::support::{
    ENOENT, OutputType, call, global, isinstance, method, method_kw, os_attr, os_call, os_error,
    os_path_call, set_attr, set_global, sig, type_error, varargs, windows,
};

/// `_RandomNameSequence.characters`.
pub(super) const CHARACTERS: &str = "abcdefghijklmnopqrstuvwxyz0123456789_";

const SIG_SANITIZE: Sig = sig("_sanitize_params", &["prefix", "suffix", "dir"], 0, &[]);
const SIG_NO_ARGS: [Sig; 7] = [
    sig("_candidate_tempdir_list", &[], 0, &[]),
    sig("_get_default_tempdir", &[], 0, &[]),
    sig("_get_candidate_names", &[], 0, &[]),
    sig("gettempprefix", &[], 0, &[]),
    sig("gettempprefixb", &[], 0, &[]),
    sig("_gettempdir", &[], 0, &[]),
    sig("gettempdir", &[], 0, &[]),
];
const SIG_GETTEMPDIRB: Sig = sig("gettempdirb", &[], 0, &[]);
const SIG_RNS_ITER: Sig = sig("_RandomNameSequence.__iter__", &["self"], 0, &[]);
const SIG_RNS_NEXT: Sig = sig("_RandomNameSequence.__next__", &["self"], 0, &[]);

pub(super) const F_CANDIDATE_TEMPDIR_LIST: usize = 0;
pub(super) const F_GET_DEFAULT_TEMPDIR: usize = 1;
pub(super) const F_GET_CANDIDATE_NAMES: usize = 2;
pub(super) const F_GETTEMPPREFIX: usize = 3;
pub(super) const F_GETTEMPPREFIXB: usize = 4;
pub(super) const F_GETTEMPDIR_PRIVATE: usize = 5;
pub(super) const F_GETTEMPDIR: usize = 6;

/// Bind a function of the source that takes no arguments.
pub(super) fn no_args(index: usize, args: &[ExpandedCallArg]) -> Result<()> {
    args::bind(&SIG_NO_ARGS[index], args).map(|_| ())
}

pub(super) fn no_args_gettempdirb(args: &[ExpandedCallArg]) -> Result<()> {
    args::bind(&SIG_GETTEMPDIRB, args).map(|_| ())
}

// ---------------------------------------------------------------------------
// _infer_return_type / _sanitize_params
// ---------------------------------------------------------------------------

/// `isinstance(arg, bytes)`, and `str` otherwise (the source's `else`).
fn is_bytes(interp: &mut Interpreter, arg: &Value) -> Result<bool> {
    match arg.kind() {
        ValueKind::Bytes(_) => Ok(true),
        ValueKind::Str(_) => Ok(false),
        _ => {
            let bytes = OutputType::Bytes.class()?;
            isinstance(interp, arg, &bytes)
        }
    }
}

/// `_infer_return_type(*args)`.
pub(super) fn infer_return_type(interp: &mut Interpreter, items: &[Value]) -> Result<OutputType> {
    let mut return_type: Option<OutputType> = None;
    for arg in items {
        if arg.is_none() {
            continue;
        }
        let mut arg = arg.clone();
        if !matches!(arg.kind(), ValueKind::Str(_) | ValueKind::Bytes(_)) {
            let path_like = os_attr(interp, "PathLike")?;
            if isinstance(interp, &arg, &path_like)? {
                arg = os_call(interp, "fspath", &[arg])?;
            }
        }
        let found = if is_bytes(interp, &arg)? {
            OutputType::Bytes
        } else {
            OutputType::Str
        };
        if return_type.is_some_and(|seen| seen != found) {
            return Err(type_error(
                "Can't mix bytes and non-bytes in path components.",
            ));
        }
        return_type = Some(found);
    }
    match return_type {
        Some(found) => Ok(found),
        None => {
            let tempdir = global("tempdir")?;
            if tempdir.is_none() || matches!(tempdir.kind(), ValueKind::Str(_)) {
                // tempfile APIs return a str by default.
                Ok(OutputType::Str)
            } else {
                let str_class = OutputType::Str.class()?;
                if isinstance(interp, &tempdir, &str_class)? {
                    Ok(OutputType::Str)
                } else {
                    // we could check for bytes but it'll fail later on anyway
                    Ok(OutputType::Bytes)
                }
            }
        }
    }
}

pub(super) fn infer_return_type_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let items = varargs("_infer_return_type", args)?;
    infer_return_type(interp, &items)?.class()
}

/// The parameters `_sanitize_params` returns.
pub(super) struct Sanitized {
    pub(super) prefix: Value,
    pub(super) suffix: Value,
    pub(super) dir: Value,
    pub(super) output: OutputType,
}

/// `_sanitize_params(prefix, suffix, dir)`.
pub(super) fn sanitize_params(
    interp: &mut Interpreter,
    prefix: Value,
    suffix: Value,
    dir: Value,
) -> Result<Sanitized> {
    let output = infer_return_type(interp, &[prefix.clone(), suffix.clone(), dir.clone()])?;
    let suffix = if suffix.is_none() {
        output.empty()
    } else {
        suffix
    };
    let prefix = if prefix.is_none() {
        let template = global("template")?;
        match output {
            OutputType::Str => template,
            OutputType::Bytes => os_call(interp, "fsencode", &[template])?,
        }
    } else {
        prefix
    };
    let dir = if dir.is_none() {
        match output {
            OutputType::Str => gettempdir(interp)?,
            OutputType::Bytes => gettempdirb(interp)?,
        }
    } else {
        dir
    };
    Ok(Sanitized {
        prefix,
        suffix,
        dir,
        output,
    })
}

pub(super) fn sanitize_params_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = args::bind(&SIG_SANITIZE, args)?;
    let prefix = b.take_or_none(0);
    let suffix = b.take_or_none(1);
    let dir = b.take_or_none(2);
    let s = sanitize_params(interp, prefix, suffix, dir)?;
    Ok(Value::tuple(vec![
        s.prefix,
        s.suffix,
        s.dir,
        s.output.class()?,
    ]))
}

// ---------------------------------------------------------------------------
// _RandomNameSequence
// ---------------------------------------------------------------------------

/// `_RandomNameSequence.rng` (a property).
pub(super) fn rng(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let cur_pid = os_call(interp, "getpid", &[])?;
    let rng_pid =
        super::support::getattr_opt(interp, this, "_rng_pid")?.unwrap_or_else(Value::none);
    if !super::support::equal(interp, &cur_pid, &rng_pid)? {
        let random = global("_Random")?;
        let generator = call(interp, random, &[])?;
        set_attr(interp, this, "_rng", generator)?;
        set_attr(interp, this, "_rng_pid", cur_pid)?;
    }
    interp.get_attr(this, "_rng")
}

pub(super) fn rns_iter(args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_RNS_ITER, args)?;
    Ok(b.take_or_none(0))
}

/// `_RandomNameSequence.__next__`: `''.join(self.rng.choices(self.characters, k=8))`.
pub(super) fn rns_next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = args::bind(&SIG_RNS_NEXT, args)?;
    let this = b.take_or_none(0);
    let generator = interp.get_attr(&this, "rng")?;
    let characters = interp.get_attr(&this, "characters")?;
    let chosen = method_kw(
        interp,
        &generator,
        "choices",
        &[characters],
        &[("k", Value::int(8))],
    )?;
    method(interp, &Value::string(""), "join", &[chosen])
}

// ---------------------------------------------------------------------------
// Temporary directory discovery
// ---------------------------------------------------------------------------

/// `_candidate_tempdir_list()`.
pub(super) fn candidate_tempdir_list(interp: &mut Interpreter) -> Result<Value> {
    let mut dirlist = Vec::new();

    // First, try the environment.
    for envname in ["TMPDIR", "TEMP", "TMP"] {
        let dirname = os_call(interp, "getenv", &[Value::string(envname)])?;
        if super::support::truthy(interp, &dirname)? {
            dirlist.push(dirname);
        }
    }

    // Failing that, try OS-specific locations.
    if windows() {
        dirlist.push(os_path_call(
            interp,
            "expanduser",
            &[Value::string(r"~\AppData\Local\Temp")],
        )?);
        dirlist.push(os_path_call(
            interp,
            "expandvars",
            &[Value::string(r"%SYSTEMROOT%\Temp")],
        )?);
        for dir in [r"c:\temp", r"c:\tmp", r"\temp", r"\tmp"] {
            dirlist.push(Value::string(dir));
        }
    } else {
        for dir in ["/tmp", "/var/tmp", "/usr/tmp"] {
            dirlist.push(Value::string(dir));
        }
    }

    // As a last resort, the current directory.
    match super::support::try_except(interp, &["AttributeError", "OSError"], |interp| {
        os_call(interp, "getcwd", &[])
    })? {
        Ok(cwd) => dirlist.push(cwd),
        Err(_) => dirlist.push(os_attr(interp, "curdir")?),
    }

    Ok(Value::list(dirlist))
}

/// `_get_default_tempdir()`: the first candidate directory a randomly named
/// file can be created, written and removed in.
pub(super) fn get_default_tempdir(interp: &mut Interpreter) -> Result<Value> {
    let class = global("_RandomNameSequence")?;
    let namer = call(interp, class, &[])?;
    let candidates = global("_candidate_tempdir_list")?;
    let dirlist = call(interp, candidates, &[])?;
    let flags = global("_bin_openflags")?;
    let flags = flags.as_int().unwrap_or(0);
    let curdir = os_attr(interp, "curdir")?;

    for dir in interp.collect_iterable(&dirlist)? {
        let dir = if super::support::equal(interp, &dir, &curdir)? {
            dir
        } else {
            os_path_call(interp, "abspath", &[dir])?
        };
        // Try only a few names per directory.
        for _ in 0..100 {
            let name = super::support::builtin(interp, "next", std::slice::from_ref(&namer))?;
            let filename = os_path_call(interp, "join", &[dir.clone(), name])?;
            let path = super::support::fs_path(interp, &filename)?;
            match create::open_flags(&path, flags) {
                Created::File(mut file) => {
                    let written = file.write_all(b"blat");
                    drop(file);
                    let removed = std::fs::remove_file(&path);
                    if written.is_err() || removed.is_err() {
                        break; // no point trying more names in this directory
                    }
                    return Ok(dir);
                }
                Created::Exists => {}
                Created::Denied(_) => {
                    // This exception is thrown when a directory with the chosen
                    // name already exists on windows.
                    if windows() && create::is_writable_dir(interp, &dir)? {
                        continue;
                    }
                    break; // no point trying more names in this directory
                }
                Created::Failed(_) => break, // no point trying more names in this directory
            }
        }
    }
    let shown = super::support::repr_of(interp, &dirlist)?;
    Err(os_error(
        "FileNotFoundError",
        ENOENT,
        format!("No usable temporary directory found in {shown}"),
    ))
}

/// `_get_candidate_names()`: the shared `_name_sequence`, created on first
/// use.
pub(super) fn get_candidate_names(interp: &mut Interpreter) -> Result<Value> {
    let current = global("_name_sequence")?;
    if !current.is_none() {
        return Ok(current);
    }
    let class = global("_RandomNameSequence")?;
    let sequence = call(interp, class, &[])?;
    set_global(interp, "_name_sequence", sequence.clone())?;
    Ok(sequence)
}

/// `next(names)`, mapped through `_os.fsencode` for a `bytes` output type
/// (the source's `names = map(_os.fsencode, names)`).
pub(super) fn next_name(
    interp: &mut Interpreter,
    names: &Value,
    output: OutputType,
) -> Result<Value> {
    let name = super::support::builtin(interp, "next", std::slice::from_ref(names))?;
    match output {
        OutputType::Str => Ok(name),
        OutputType::Bytes => os_call(interp, "fsencode", &[name]),
    }
}

/// `_os.path.join(dir, pre + name + suf)`.
pub(super) fn candidate_path(
    interp: &mut Interpreter,
    dir: &Value,
    pre: &Value,
    name: &Value,
    suf: &Value,
) -> Result<Value> {
    let stem = super::support::add(interp, pre, name)?;
    let leaf = super::support::add(interp, &stem, suf)?;
    os_path_call(interp, "join", &[dir.clone(), leaf])
}

// ---------------------------------------------------------------------------
// User visible names and directories
// ---------------------------------------------------------------------------

/// `gettempprefix()`.
pub(super) fn gettempprefix(interp: &mut Interpreter) -> Result<Value> {
    let template = global("template")?;
    os_call(interp, "fsdecode", &[template])
}

/// `gettempprefixb()`.
pub(super) fn gettempprefixb(interp: &mut Interpreter) -> Result<Value> {
    let template = global("template")?;
    os_call(interp, "fsencode", &[template])
}

/// `_gettempdir()`: `tempdir`, computed and stored on first use.
pub(super) fn gettempdir_private(interp: &mut Interpreter) -> Result<Value> {
    let current = global("tempdir")?;
    if !current.is_none() {
        return Ok(current);
    }
    let found = get_default_tempdir(interp)?;
    set_global(interp, "tempdir", found.clone())?;
    Ok(found)
}

/// `gettempdir()`.
pub(super) fn gettempdir(interp: &mut Interpreter) -> Result<Value> {
    let dir = gettempdir_private(interp)?;
    os_call(interp, "fsdecode", &[dir])
}

/// `gettempdirb()`.
pub(super) fn gettempdirb(interp: &mut Interpreter) -> Result<Value> {
    let dir = gettempdir_private(interp)?;
    os_call(interp, "fsencode", &[dir])
}
