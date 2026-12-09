// `spwd` module — 100% native-Rust CPython 3.12.3 implementation (PEP 594, #4000).
//
// Emits CPython 3.12.3's `DeprecationWarning` on import:
//   "'spwd' is deprecated and slated for removal in Python 3.13"
//
// Reads `/etc/shadow` natively in Rust without referencing Linux-only `libc::spwd`
// symbols, so Linux x86_64/aarch64 and macOS x86_64/aarch64 wheels compile cleanly.
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs`.
// Reference: <https://docs.python.org/3.12/library/spwd.html>

use std::cell::RefCell;
use std::io::ErrorKind;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::PyStr;
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyModule, Value};

const SPWD_DOC: &str = "This module provides access to the Unix shadow password database.\n\
It is available on various Unix versions.\n\
\n\
Shadow password database entries are reported as 9-tuples of type struct_spwd,\n\
containing the following items from the password database (see `<shadow.h>'):\n\
sp_namp, sp_pwdp, sp_lstchg, sp_min, sp_max, sp_warn, sp_inact, sp_expire, sp_flag.\n\
The sp_namp and sp_pwdp are strings, the rest are integers.\n\
An exception is raised if the entry asked for cannot be found.\n\
You have to be root to be able to use this module.";

const STRUCT_SPWD_DOC: &str = "spwd.struct_spwd: Results from getsp*() routines.\n\n\
This object may be accessed either as a 9-tuple of\n\
  (sp_namp,sp_pwdp,sp_lstchg,sp_min,sp_max,sp_warn,sp_inact,sp_expire,sp_flag)\n\
or via the object attributes as named in the above tuple.";

pyrust_struct_seq! {
    pub(crate) struct_spwd in "spwd" {
        fields: [
            sp_namp,
            sp_pwdp,
            sp_lstchg,
            sp_min,
            sp_max,
            sp_warn,
            sp_inact,
            sp_expire,
            sp_flag,
        ],
        extra_fields: [sp_nam, sp_pwd],
    }
}

struct ShadowEntry<'a> {
    sp_namp: &'a str,
    sp_pwdp: &'a str,
    sp_lstchg: i64,
    sp_min: i64,
    sp_max: i64,
    sp_warn: i64,
    sp_inact: i64,
    sp_expire: i64,
    sp_flag: i64,
}

fn parse_shadow_int(field: &str) -> i64 {
    let trimmed = field.trim();
    if trimmed.is_empty() {
        return -1;
    }
    trimmed
        .parse::<i64>()
        .or_else(|_| trimmed.parse::<u64>().map(|v| v as i64))
        .unwrap_or(-1)
}

fn parse_shadow_line(line: &str) -> Option<ShadowEntry<'_>> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let mut parts = trimmed.split(':');
    let sp_namp = parts.next()?;
    let sp_pwdp = parts.next()?;
    let sp_lstchg = parse_shadow_int(parts.next()?);
    let sp_min = parse_shadow_int(parts.next()?);
    let sp_max = parse_shadow_int(parts.next()?);
    let sp_warn = parse_shadow_int(parts.next()?);
    let sp_inact = parse_shadow_int(parts.next()?);
    let sp_expire = parse_shadow_int(parts.next()?);
    let sp_flag = parse_shadow_int(parts.next().unwrap_or(""));
    Some(ShadowEntry {
        sp_namp,
        sp_pwdp,
        sp_lstchg,
        sp_min,
        sp_max,
        sp_warn,
        sp_inact,
        sp_expire,
        sp_flag,
    })
}

fn entry_to_value(entry: &ShadowEntry<'_>) -> Value {
    let namp = Value::string(entry.sp_namp);
    let pwdp = Value::string(entry.sp_pwdp);
    struct_spwd::make_with_extra(
        vec![
            namp.clone(),
            pwdp.clone(),
            Value::int(entry.sp_lstchg),
            Value::int(entry.sp_min),
            Value::int(entry.sp_max),
            Value::int(entry.sp_warn),
            Value::int(entry.sp_inact),
            Value::int(entry.sp_expire),
            Value::int(entry.sp_flag),
        ],
        vec![namp, pwdp],
    )
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded = Vec::with_capacity(pos.len() + kw.len());
    for v in pos {
        expanded.push(ExpandedCallArg {
            name: None,
            value: v.clone(),
        });
    }
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    _module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Emit PEP 594 DeprecationWarning matching CPython 3.12.3
    let warnings_mod = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep_warn = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call_kw(
        interp,
        warn_fn,
        &[
            Value::string("'spwd' is deprecated and slated for removal in Python 3.13"),
            dep_warn,
        ],
        &[("stacklevel", Value::int(1))],
    )?;

    struct_spwd::class_rc()
        .borrow_mut()
        .attrs
        .insert("__doc__".to_string(), Value::string(STRUCT_SPWD_DOC));
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(SPWD_DOC),
        "struct_spwd" => struct_spwd::class(),
    }

    /// Return the shadow password database entry for the given user name.
    fn getspnam(#[positional_only] arg: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        if arg.as_bytes().contains(&0) {
            return Err(PyError::named(
                "ValueError",
                "embedded null byte".to_string(),
            ));
        }
        match std::fs::read_to_string("/etc/shadow") {
            Ok(content) => {
                for line in content.lines() {
                    if let Some(entry) = parse_shadow_line(line)
                        && entry.sp_namp == arg.as_ref()
                    {
                        return Ok(entry_to_value(&entry));
                    }
                }
                Err(PyError::key_error(Value::string(
                    "getspnam(): name not found",
                )))
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Err(PyError::key_error(
                Value::string("getspnam(): name not found"),
            )),
            Err(err) => Err(PyError::from_io_error(&err, None)),
        }
    }

    /// Return a list of all available shadow password database entries, in arbitrary order.
    fn getspall() -> Result<Value> {
        let _ = _interp;
        let Ok(content) = std::fs::read_to_string("/etc/shadow") else {
            return Ok(Value::list(Vec::new()));
        };
        let entries: Vec<Value> = content
            .lines()
            .filter_map(parse_shadow_line)
            .map(|e| entry_to_value(&e))
            .collect();
        Ok(Value::list(entries))
    }
}
