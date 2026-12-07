// `zoneinfo._tzpath` — 100% native-Rust port of CPython 3.12.3's
// `Lib/zoneinfo/_tzpath.py` (issue #3975).

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyInt, PyStr, PyValue};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn get_invalid_paths_message_impl(interp: &mut Interpreter, tzpaths: &Value) -> Result<Value> {
    let items = interp.collect_iterable(tzpaths)?;
    let parts: Vec<String> = items
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let joined = parts.join("\n    ");
    Ok(Value::string(format!(
        "Invalid paths specified in PYTHONTZPATH environment variable. \
         Paths should be absolute but found the following relative paths:\n    {joined}"
    )))
}

fn validate_tzfile_path_impl(path: &str) -> Result<Value> {
    if path.is_empty()
        || Path::new(path).is_absolute()
        || path.starts_with('/')
        || path.starts_with('\\')
    {
        return Err(PyError::named(
            "ValueError",
            format!("ZoneInfo keys may not be absolute paths, got: {path}"),
        ));
    }
    for comp in path.split(['/', '\\']) {
        if comp == ".." {
            return Err(PyError::named(
                "ValueError",
                format!("ZoneInfo keys must refer to subdirectories of TZPATH, got: {path}"),
            ));
        }
    }
    Ok(Value::none())
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let os_mod = interp.load_module("os")?;
    let sysconfig_mod = interp.load_module("sysconfig")?;
    let zi_mod = interp.load_module("zoneinfo")?;

    let invalid_warn = interp.get_attr(&zi_mod, "InvalidTZPathWarning")?;
    let reset_fn = interp.get_attr(&zi_mod, "reset_tzpath")?;
    let avail_fn = interp.get_attr(&zi_mod, "available_timezones")?;
    let tzpath_val = interp.get_attr(&zi_mod, "TZPATH")?;

    let mut m = module.borrow_mut();
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("sysconfig".to_string(), sysconfig_mod);
    m.insert_attr("InvalidTZPathWarning".to_string(), invalid_warn);
    m.insert_attr("reset_tzpath".to_string(), reset_fn);
    m.insert_attr("available_timezones".to_string(), avail_fn);
    m.insert_attr("TZPATH".to_string(), tzpath_val);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("zoneinfo"),
    }

    fn _reset_tzpath(
        #[default(OptionalArg::Omitted)] to: OptValueRef<'_>,
        #[default(4i64.into())] _stacklevel: PyInt<'_>,
    ) -> Result<Value> {
        let zi_mod = _interp.load_module("zoneinfo")?;
        let reset_fn = _interp.get_attr(&zi_mod, "reset_tzpath")?;
        let res = match to.as_value() {
            Some(v) => call_pos(_interp, reset_fn, std::slice::from_ref(v))?,
            None => call_pos(_interp, reset_fn, &[])?,
        };
        let new_tzpath = _interp.get_attr(&zi_mod, "TZPATH")?;
        if let Ok(sub_mod) = _interp.load_module("zoneinfo._tzpath") {
            let _ = _interp.assign_attr(sub_mod, "TZPATH", new_tzpath);
        }
        Ok(res)
    }

    fn _get_invalid_paths_message(tzpaths: PyValue) -> Result<Value> {
        get_invalid_paths_message_impl(_interp, &tzpaths.0)
    }

    fn _parse_python_tzpath(
        env_var: PyStr<'_>,
        #[default(4i64.into())] stacklevel: PyInt<'_>,
    ) -> Result<Value> {
        if env_var.0.is_empty() {
            return Ok(Value::tuple(Vec::new()));
        }
        let sep = if cfg!(windows) { ';' } else { ':' };
        let mut valid: Vec<Value> = Vec::new();
        let mut invalid: Vec<Value> = Vec::new();
        for entry in env_var.0.split(sep) {
            if entry.is_empty() {
                continue;
            }
            if Path::new(entry).is_absolute() {
                valid.push(Value::string(entry));
            } else {
                invalid.push(Value::string(entry));
            }
        }
        if !invalid.is_empty() {
            let msg = get_invalid_paths_message_impl(_interp, &Value::list(invalid))?;
            let warnings_mod = _interp.load_module("warnings")?;
            let warn_fn = _interp.get_attr(&warnings_mod, "warn")?;
            let zi_mod = _interp.load_module("zoneinfo")?;
            let warn_cls = _interp.get_attr(&zi_mod, "InvalidTZPathWarning")?;
            let args = vec![
                ExpandedCallArg { name: None, value: msg },
                ExpandedCallArg { name: None, value: warn_cls },
                ExpandedCallArg {
                    name: Some("stacklevel".to_string()),
                    value: Value::int(stacklevel.as_i64().unwrap_or(4)),
                },
            ];
            let _ = _interp.call_function_expanded(warn_fn, &args);
        }
        Ok(Value::tuple(valid))
    }

    fn _validate_tzfile_path(
        path: PyStr<'_>,
        #[default("_".into())] _base: PyStr<'_>,
    ) -> Result<Value> {
        validate_tzfile_path_impl(&path.0)
    }

    fn find_tzfile(key: PyStr<'_>) -> Result<Value> {
        validate_tzfile_path_impl(&key.0)?;
        let zi_mod = _interp.load_module("zoneinfo")?;
        let tzpath = _interp.get_attr(&zi_mod, "TZPATH")?;
        let roots = _interp.collect_iterable(&tzpath)?;
        for root_val in roots {
            let Some(root_str) = root_val.as_str() else {
                continue;
            };
            let candidate = Path::new(root_str).join(&*key.0);
            if candidate.is_file() {
                return Ok(Value::string(candidate.to_string_lossy()));
            }
        }
        Ok(Value::none())
    }
}
