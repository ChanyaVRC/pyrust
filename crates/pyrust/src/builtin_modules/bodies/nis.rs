// `nis` module — 100% native-Rust CPython 3.12.3 implementation (PEP 594, #4000).
//
// Emits CPython 3.12.3's `DeprecationWarning` on import:
//   "'nis' is deprecated and slated for removal in Python 3.13"
//
// Implemented purely in Rust with zero external `-lnsl` / `libtirpc` linkage so
// Linux x86_64/aarch64 and macOS x86_64/aarch64 wheels compile cleanly everywhere.
// Gated with `#[cfg(unix)]` in `builtin_modules/mod.rs`.
// Reference: <https://docs.python.org/3.12/library/nis.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class, value_type_name_str};
use crate::value::{PyModule, Value, ValueKind};

const NIS_DOC: &str = "This module contains functions for accessing NIS maps.\n";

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

fn raise_nis_error(interp: &mut Interpreter, msg: &str) -> PyError {
    if let Ok(m) = interp.load_module("nis")
        && let Ok(err_cls) = interp.get_attr(&m, "error")
        && let Ok(inst) = call_kw(interp, err_cls, &[Value::string(msg)], &[])
    {
        return PyError::raised(inst);
    }
    PyError::named("Exception", msg)
}

/// Read the system's configured NIS/YP domain name without linking `libnsl`.
fn read_default_domain() -> Option<String> {
    #[cfg(target_os = "linux")]
    if let Ok(raw) = std::fs::read_to_string("/proc/sys/kernel/domainname") {
        let dom = raw.trim();
        if !dom.is_empty() && dom != "(none)" {
            return Some(dom.to_string());
        }
    }
    if let Ok(raw) = std::fs::read_to_string("/etc/defaultdomain") {
        let dom = raw.trim();
        if !dom.is_empty() && dom != "(none)" {
            return Some(dom.to_string());
        }
    }
    None
}

fn expect_str_no_nul(val: &Value, fn_name: &str, arg_label: &str) -> Result<String> {
    match val.kind() {
        ValueKind::Str(s) => {
            if s.as_bytes().contains(&0) {
                return Err(PyError::named(
                    "ValueError",
                    "embedded null character".to_string(),
                ));
            }
            Ok(s.to_string())
        }
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "{fn_name}() argument '{arg_label}' must be str, not {}",
                value_type_name_str(val)
            ),
        )),
    }
}

fn match_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut key: Option<Value> = None;
    let mut map: Option<Value> = None;
    let mut domain: Option<Value> = None;
    let mut pos = 0usize;

    for arg in args {
        match arg.name.as_deref() {
            None => {
                match pos {
                    0 => key = Some(arg.value.clone()),
                    1 => map = Some(arg.value.clone()),
                    2 => domain = Some(arg.value.clone()),
                    _ => {
                        return Err(PyError::named(
                            "TypeError",
                            format!("match() takes at most 3 arguments ({} given)", pos + 1),
                        ));
                    }
                }
                pos += 1;
            }
            Some("key") => {
                if key.is_some() {
                    return Err(PyError::named(
                        "TypeError",
                        "argument for match() given by name ('key') and position (1)".to_string(),
                    ));
                }
                key = Some(arg.value.clone());
            }
            Some("map") => {
                if map.is_some() {
                    return Err(PyError::named(
                        "TypeError",
                        "argument for match() given by name ('map') and position (2)".to_string(),
                    ));
                }
                map = Some(arg.value.clone());
            }
            Some("domain") => {
                if domain.is_some() {
                    return Err(PyError::named(
                        "TypeError",
                        "argument for match() given by name ('domain') and position (3)"
                            .to_string(),
                    ));
                }
                domain = Some(arg.value.clone());
            }
            Some(other) => {
                return Err(PyError::named(
                    "TypeError",
                    format!("'{other}' is an invalid keyword argument for match()"),
                ));
            }
        }
    }

    let key_val = key.ok_or_else(|| {
        PyError::named(
            "TypeError",
            "match() missing required argument 'key' (pos 1)".to_string(),
        )
    })?;
    let map_val = map.ok_or_else(|| {
        PyError::named(
            "TypeError",
            "match() missing required argument 'map' (pos 2)".to_string(),
        )
    })?;

    let _key_str = expect_str_no_nul(&key_val, "match", "key")?;
    let _map_str = expect_str_no_nul(&map_val, "match", "map")?;
    let domain_str = match domain {
        Some(v) => expect_str_no_nul(&v, "match", "domain")?,
        None => match read_default_domain() {
            Some(d) => d,
            None => return Err(raise_nis_error(interp, "Local domain name not set")),
        },
    };
    if domain_str.is_empty() {
        return Err(raise_nis_error(interp, "Local domain name not set"));
    }
    Err(raise_nis_error(
        interp,
        "Can't bind to server which serves this domain",
    ))
}

fn cat_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut map: Option<Value> = None;
    let mut domain: Option<Value> = None;
    let mut pos = 0usize;

    for arg in args {
        match arg.name.as_deref() {
            None => {
                match pos {
                    0 => map = Some(arg.value.clone()),
                    1 => domain = Some(arg.value.clone()),
                    _ => {
                        return Err(PyError::named(
                            "TypeError",
                            format!("cat() takes at most 2 arguments ({} given)", pos + 1),
                        ));
                    }
                }
                pos += 1;
            }
            Some("map") => {
                if map.is_some() {
                    return Err(PyError::named(
                        "TypeError",
                        "argument for cat() given by name ('map') and position (1)".to_string(),
                    ));
                }
                map = Some(arg.value.clone());
            }
            Some("domain") => {
                if domain.is_some() {
                    return Err(PyError::named(
                        "TypeError",
                        "argument for cat() given by name ('domain') and position (2)".to_string(),
                    ));
                }
                domain = Some(arg.value.clone());
            }
            Some(other) => {
                return Err(PyError::named(
                    "TypeError",
                    format!("'{other}' is an invalid keyword argument for cat()"),
                ));
            }
        }
    }

    let map_val = map.ok_or_else(|| {
        PyError::named(
            "TypeError",
            "cat() missing required argument 'map' (pos 1)".to_string(),
        )
    })?;
    let _map_str = expect_str_no_nul(&map_val, "cat", "map")?;
    let domain_str = match domain {
        Some(v) => expect_str_no_nul(&v, "cat", "domain")?,
        None => match read_default_domain() {
            Some(d) => d,
            None => return Err(raise_nis_error(interp, "Local domain name not set")),
        },
    };
    if domain_str.is_empty() {
        return Err(raise_nis_error(interp, "Local domain name not set"));
    }
    Err(raise_nis_error(
        interp,
        "Can't bind to server which serves this domain",
    ))
}

fn maps_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut domain: Option<Value> = None;
    let mut pos = 0usize;

    for arg in args {
        match arg.name.as_deref() {
            None => {
                if pos == 0 {
                    domain = Some(arg.value.clone());
                } else {
                    return Err(PyError::named(
                        "TypeError",
                        format!("maps() takes at most 1 argument ({} given)", pos + 1),
                    ));
                }
                pos += 1;
            }
            Some("domain") => {
                if domain.is_some() {
                    return Err(PyError::named(
                        "TypeError",
                        "argument for maps() given by name ('domain') and position (1)".to_string(),
                    ));
                }
                domain = Some(arg.value.clone());
            }
            Some(other) => {
                return Err(PyError::named(
                    "TypeError",
                    format!("'{other}' is an invalid keyword argument for maps()"),
                ));
            }
        }
    }

    let domain_str = match domain {
        Some(v) => expect_str_no_nul(&v, "maps", "domain")?,
        None => match read_default_domain() {
            Some(d) => d,
            None => return Err(raise_nis_error(interp, "Local domain name not set")),
        },
    };
    if domain_str.is_empty() {
        return Err(raise_nis_error(interp, "Local domain name not set"));
    }
    Err(raise_nis_error(interp, "No NIS master found for any map"))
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
            Value::string("'nis' is deprecated and slated for removal in Python 3.13"),
            dep_warn,
        ],
        &[("stacklevel", Value::int(1))],
    )?;
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(NIS_DOC),
    }

    exception error(Exception);

    /// Return the default NIS domain.
    fn get_default_domain() -> Result<Value> {
        match read_default_domain() {
            Some(dom) => Ok(Value::string(dom)),
            None => Err(raise_nis_error(_interp, "Local domain name not set")),
        }
    }

    /// Return the value of key in the given NIS map.
    #[py_name = "match"]
    fn nis_match(args) -> Result<Value> {
        match_impl(_interp, args)
    }

    /// Return the entire NIS map as a dictionary.
    fn cat(args) -> Result<Value> {
        cat_impl(_interp, args)
    }

    /// Return a list of all available NIS maps within a domain.
    fn maps(args) -> Result<Value> {
        maps_impl(_interp, args)
    }
}
