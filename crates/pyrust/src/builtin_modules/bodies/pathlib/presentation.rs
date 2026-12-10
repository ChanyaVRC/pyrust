//! Python-facing display, comparison, hashing, and path-protocol operations.

use std::cmp::Ordering;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{Value, ValueKind};

use super::class_registry::{
    PathFlavor, expect_self, flavor_for_instance, get_path, is_path_instance,
};
use super::lexical::{expect_no_args, parse_path};

/// FNV-1a hash of a string; process-independent, unlike the seeded SipHash\n/// that PyKey::Str uses (path hashes are not tied to PYTHONHASHSEED).
fn fnv1a_hash(value: &str) -> i64 {
    let mut hash: u64 = 14695981039346656037;
    for byte in value.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash as i64
}

fn comparison_key(path: &str, flavor: PathFlavor) -> Vec<String> {
    let parsed = parse_path(path, flavor);
    let mut parts = Vec::with_capacity(parsed.tail.len() + 2);
    match flavor {
        PathFlavor::Posix => {
            parts.push(parsed.drive);
            parts.push(parsed.root);
            parts.extend(parsed.tail);
        }
        PathFlavor::Windows => {
            parts.push(parsed.drive.to_lowercase());
            parts.push(parsed.root.to_lowercase());
            parts.extend(parsed.tail.into_iter().map(|p| p.to_lowercase()));
        }
    }
    parts
}

pub(super) fn path_str(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let path = get_path(&inst, fn_name)?;
    Ok(Value::string(path))
}

/// `PurePath.__repr__`: `ClassName(<repr of as_posix()>)`.
pub(super) fn repr_text(
    inst: &std::rc::Rc<std::cell::RefCell<crate::value::PyInstance>>,
    fn_name: &str,
) -> Result<String> {
    let flavor = flavor_for_instance(inst);
    let path = get_path(inst, fn_name)?;
    // CPython uses `as_posix()` inside `PurePath.__repr__` (so Windows paths
    // render with forward slashes inside `PureWindowsPath('C:/a/b')`).
    let display = match flavor {
        PathFlavor::Posix => path,
        PathFlavor::Windows => path.replace('\\', "/"),
    };
    let class_name = inst.borrow().class.borrow().name.clone();
    // `repr_raw` on a plain `str` is the exact `str.__repr__`.
    Ok(format!(
        "{class_name}({})",
        Value::string(display).repr_raw()
    ))
}

pub(super) fn path_repr(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    Ok(Value::string(repr_text(&inst, fn_name)?))
}

pub(super) fn path_eq(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    if args.len() != 2 {
        return Ok(Value::not_implemented());
    }
    let inst = expect_self(args, fn_name)?;
    let lhs_flavor = flavor_for_instance(&inst);
    let lhs = get_path(&inst, fn_name)?;
    let (rhs_flavor, rhs) = match args[1].value.kind() {
        ValueKind::PyInstance(other) => {
            if !is_path_instance(other) {
                return Ok(Value::not_implemented());
            }
            let rf = flavor_for_instance(other);
            match get_path(&Rc::clone(other), fn_name) {
                Ok(path) => (rf, path),
                Err(_) => return Ok(Value::not_implemented()),
            }
        }
        _ => return Ok(Value::not_implemented()),
    };
    if lhs_flavor != rhs_flavor {
        return Ok(Value::bool_(false));
    }
    Ok(Value::bool_(
        comparison_key(&lhs, lhs_flavor) == comparison_key(&rhs, rhs_flavor),
    ))
}

fn path_cmp(args: &[ExpandedCallArg], fn_name: &str) -> Result<Option<Ordering>> {
    if args.len() != 2 {
        return Ok(None);
    }
    let inst = expect_self(args, fn_name)?;
    let lhs_flavor = flavor_for_instance(&inst);
    let lhs = get_path(&inst, fn_name)?;
    let (rhs_flavor, rhs) = match args[1].value.kind() {
        ValueKind::PyInstance(other) if is_path_instance(other) => {
            let rf = flavor_for_instance(other);
            match get_path(&Rc::clone(other), fn_name) {
                Ok(path) => (rf, path),
                Err(_) => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    if lhs_flavor != rhs_flavor {
        return Ok(None);
    }
    Ok(Some(
        comparison_key(&lhs, lhs_flavor).cmp(&comparison_key(&rhs, rhs_flavor)),
    ))
}

pub(super) fn path_lt(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    Ok(match path_cmp(args, fn_name)? {
        Some(ord) => Value::bool_(ord.is_lt()),
        None => Value::not_implemented(),
    })
}

pub(super) fn path_le(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    Ok(match path_cmp(args, fn_name)? {
        Some(ord) => Value::bool_(ord.is_le()),
        None => Value::not_implemented(),
    })
}

pub(super) fn path_gt(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    Ok(match path_cmp(args, fn_name)? {
        Some(ord) => Value::bool_(ord.is_gt()),
        None => Value::not_implemented(),
    })
}

pub(super) fn path_ge(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    Ok(match path_cmp(args, fn_name)? {
        Some(ord) => Value::bool_(ord.is_ge()),
        None => Value::not_implemented(),
    })
}

pub(super) fn path_hash(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let flavor = flavor_for_instance(&inst);
    let path = get_path(&inst, fn_name)?;
    let key = match flavor {
        PathFlavor::Posix => format!("P:{path}"),
        PathFlavor::Windows => format!("W:{}", path.to_lowercase()),
    };
    Ok(Value::int(fnv1a_hash(&key)))
}

pub(super) fn path_fspath(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let inst = expect_self(args, fn_name)?;
    let path = get_path(&inst, fn_name)?;
    Ok(Value::string(path))
}

/// `os.fsencode(path)`: UTF-8 with `surrogatepass` on Windows and
/// `surrogateescape` elsewhere.
fn fsencode_path(path: &str) -> Result<Vec<u8>> {
    let errors = if cfg!(windows) {
        "surrogatepass"
    } else {
        "surrogateescape"
    };
    match pyrust_builtins::string::encode_str_to_bytes(path, "utf-8", errors)?.kind() {
        ValueKind::Bytes(bytes) => Ok(bytes.as_slice().to_vec()),
        _ => Err(PyError::runtime(
            "internal: fsencode did not produce bytes".to_string(),
        )),
    }
}

/// `PurePath.__bytes__()`: `os.fsencode(self)`.
pub(super) fn path_bytes(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    expect_no_args(args, "PurePath.__bytes__")?;
    let inst = expect_self(args, fn_name)?;
    Ok(Value::bytes(fsencode_path(&get_path(&inst, fn_name)?)?))
}

/// `urllib.parse.quote_from_bytes(data)` with the default `safe='/'`.
fn quote_path_bytes(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len());
    for &byte in data {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `PurePath.as_uri()`.
pub(super) fn path_as_uri(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    expect_no_args(args, "PurePath.as_uri")?;
    let inst = expect_self(args, fn_name)?;
    let flavor = flavor_for_instance(&inst);
    let path = get_path(&inst, fn_name)?;
    let parsed = parse_path(&path, flavor);
    if !parsed.is_absolute(flavor) {
        return Err(PyError::named(
            "ValueError",
            "relative path can't be expressed as a file URI".to_string(),
        ));
    }
    let (prefix, text) = if parsed.drive.starts_with("\\\\") {
        // A network drive: `file://host/share/a/b`.
        ("file:".to_string(), path.replace('\\', "/"))
    } else if !parsed.drive.is_empty() {
        // A local drive: `file:///c:/a/b`.
        (
            format!("file:///{}", parsed.drive),
            path.replace('\\', "/")[parsed.drive.len()..].to_string(),
        )
    } else {
        ("file://".to_string(), path)
    };
    let quoted = quote_path_bytes(&fsencode_path(&text)?);
    Ok(Value::string(format!("{prefix}{quoted}")))
}

/// `Path.__enter__()`: a deprecated no-op that returns `self`.
pub(super) fn path_enter(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    expect_no_args(args, "Path.__enter__")?;
    expect_self(args, fn_name)?;
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".to_string()))?;
    let message = "pathlib.Path.__enter__() is deprecated and scheduled for removal in \
                   Python 3.13; Path objects as a context manager is a no-op";
    // Native functions push no Python frame, so stacklevel=1 targets the
    // `with` statement that CPython's stacklevel=2 reports.
    let call_args = [
        ExpandedCallArg {
            name: None,
            value: Value::string(message),
        },
        ExpandedCallArg {
            name: None,
            value: category,
        },
        ExpandedCallArg {
            name: Some("stacklevel".to_string()),
            value: Value::int(1),
        },
    ];
    interp.call_function_expanded(warn, &call_args)?;
    Ok(args[0].value.clone())
}

/// `Path.__exit__(self, t, v, tb)`: a no-op.
pub(super) fn path_exit(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    expect_self(args, fn_name)?;
    if let Some(keyword) = args.iter().skip(1).find_map(|arg| arg.name.as_deref()) {
        return Err(PyError::named(
            "TypeError",
            format!("Path.__exit__() got an unexpected keyword argument '{keyword}'"),
        ));
    }
    const PARAMS: [&str; 3] = ["'t'", "'v'", "'tb'"];
    let given = args.len() - 1;
    if given < 3 {
        let missing = &PARAMS[given..];
        let list = match missing {
            [only] => (*only).to_string(),
            [first, last] => format!("{first} and {last}"),
            _ => format!("{}, {}, and {}", missing[0], missing[1], missing[2]),
        };
        let noun = if missing.len() == 1 {
            "argument"
        } else {
            "arguments"
        };
        return Err(PyError::named(
            "TypeError",
            format!(
                "Path.__exit__() missing {} required positional {noun}: {list}",
                missing.len()
            ),
        ));
    }
    if given > 3 {
        return Err(PyError::named(
            "TypeError",
            format!(
                "Path.__exit__() takes 4 positional arguments but {} were given",
                args.len()
            ),
        ));
    }
    Ok(Value::none())
}
