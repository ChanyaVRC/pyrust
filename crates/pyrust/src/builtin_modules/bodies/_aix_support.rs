// `_aix_support` — 100% native-Rust port of CPython 3.12.3's
// `Lib/_aix_support.py` (issue #3983).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyBool, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::{PyModule, Value};

const MODULE_DOC: &str = "Shared AIX support functions.";

fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg)
}

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    method: &str,
    args: &[Value],
) -> Result<Value> {
    let m = interp.get_attr(obj, method)?;
    call_pos(interp, m, args)
}

fn get_self_mod(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("_aix_support")
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let sys_mod = interp.load_module("sys")?;
    let sysconfig_mod = interp.load_module("sysconfig")?;

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("sys".to_string(), sys_mod);
    m.insert_attr("sysconfig".to_string(), sysconfig_mod);
    Ok(())
}

pyrust_module! {
    /// Output from successful command execution or None
    fn _read_cmd_output(
        commandstring: PyStr<'_>,
        #[default(false.into())] capture_stderr: PyBool,
    ) -> Result<Value> {
        let os_mod = _interp.load_module("os")?;
        let getpid = _interp.get_attr(&os_mod, "getpid")?;
        let pid = call_pos(_interp, getpid, &[])?;
        let pid_str = _interp.render_value_as_str(&pid)?;
        let fname = format!("/tmp/_aix_support.{pid_str}");
        let fp = call_pos(
            _interp,
            Value::builtin_function("open"),
            &[Value::string(fname), Value::string("w+b")],
        )?;

        let result = (|| -> Result<Value> {
            let fp_name_val = _interp.get_attr(&fp, "name")?;
            let fp_name = _interp.render_value_as_str(&fp_name_val)?;
            let cmd = if capture_stderr.0 {
                format!("{} >'{}' 2>&1", commandstring.0, fp_name)
            } else {
                format!("{} 2>/dev/null >'{}'", commandstring.0, fp_name)
            };
            let system_fn = _interp.get_attr(&os_mod, "system")?;
            let status = call_pos(_interp, system_fn, &[Value::string(cmd)])?;
            if !_interp.truthy_value(&status)? {
                call_method(_interp, &fp, "read", &[])
            } else {
                Ok(Value::none())
            }
        })();

        let _ = call_method(_interp, &fp, "close", &[]);
        result
    }

    fn _aix_tag(vrtl: PyValueRef<'_>, bd: PyValue) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let sys_mod = _interp.get_attr(&self_mod, "sys")?;
        let maxsize = _interp.get_attr(&sys_mod, "maxsize")?;
        let is_32 = _interp.values_richcompare_eq(&maxsize, &Value::int((1i64 << 31) - 1))?;
        let sz = if is_32 { 32i64 } else { 64i64 };

        let is_zero = _interp.values_richcompare_eq(&bd.0, &Value::int(0))?;
        let bd_val = if is_zero { Value::int(9988) } else { bd.0 };

        let v0 = call_method(_interp, vrtl.0, "__getitem__", &[Value::int(0)])?;
        let v1 = call_method(_interp, vrtl.0, "__getitem__", &[Value::int(1)])?;
        let v2 = call_method(_interp, vrtl.0, "__getitem__", &[Value::int(2)])?;

        let fmt = Value::string("aix-{:1x}{:1d}{:02d}-{:04d}-{}");
        call_method(_interp, &fmt, "format", &[v0, v1, v2, bd_val, Value::int(sz)])
    }

    fn _aix_vrtl(vrmf: PyStr<'_>) -> Result<Value> {
        let parts: Vec<&str> = vrmf.0.split('.').take(3).collect();
        if parts.len() < 3 {
            return Err(PyError::named(
                "ValueError",
                format!(
                    "not enough values to unpack (expected 3, got {})",
                    parts.len()
                ),
            ));
        }
        let v_last = parts[0]
            .chars()
            .next_back()
            .ok_or_else(|| PyError::named("IndexError", "string index out of range"))?;
        let v_str = v_last.to_string();
        let int_fn = Value::builtin_function("int");
        let v_int = call_pos(_interp, int_fn.clone(), &[Value::string(v_str)])?;
        let r_int = call_pos(_interp, int_fn.clone(), &[Value::string(parts[1])])?;
        let tl_int = call_pos(_interp, int_fn, &[Value::string(parts[2])])?;
        Ok(Value::list(vec![v_int, r_int, tl_int]))
    }

    /// Return a Tuple[str, int] e.g., ['7.1.4.34', 1806]
    /// The fileset bos.rte represents the current AIX run-time level. It's VRMF and
    /// builddate reflect the current ABI levels of the runtime environment.
    /// If no builddate is found give a value that will satisfy pep425 related queries
    fn _aix_bos_rte() -> Result<Value> {
        let out_bytes = match _interp.load_module("subprocess") {
            Ok(sub_mod) => {
                let check_output = _interp.get_attr(&sub_mod, "check_output")?;
                let cmd = Value::list(vec![
                    Value::string("/usr/bin/lslpp"),
                    Value::string("-Lqc"),
                    Value::string("bos.rte"),
                ]);
                call_pos(_interp, check_output, &[cmd])?
            }
            Err(e) if e.class_name_is("ImportError") => {
                let self_mod = get_self_mod(_interp)?;
                let read_cmd = _interp.get_attr(&self_mod, "_read_cmd_output")?;
                call_pos(
                    _interp,
                    read_cmd,
                    &[Value::string("/usr/bin/lslpp -Lqc bos.rte")],
                )?
            }
            Err(e) => return Err(e),
        };

        let decoded = call_method(_interp, &out_bytes, "decode", &[Value::string("utf-8")])?;
        let s = decoded
            .as_str()
            .ok_or_else(|| type_error("expected str from decode"))?;
        let parts: Vec<&str> = s.trim().split(':').collect();
        let last = parts.last().copied().unwrap_or("");
        let bd = if !last.is_empty() {
            call_pos(_interp, Value::builtin_function("int"), &[Value::string(last)])?
        } else {
            Value::int(9988)
        };
        let vrmf = parts
            .get(2)
            .ok_or_else(|| PyError::named("IndexError", "list index out of range"))?;
        Ok(Value::tuple(vec![Value::string(*vrmf), bd]))
    }

    /// Return the AIX platform tag for the running system.
    fn aix_platform() -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let bos_rte = _interp.get_attr(&self_mod, "_aix_bos_rte")?;
        let pair = call_pos(_interp, bos_rte, &[])?;
        let items = _interp.collect_iterable(&pair)?;
        if items.len() != 2 {
            return Err(PyError::named(
                "ValueError",
                format!("expected 2 values from _aix_bos_rte, got {}", items.len()),
            ));
        }
        let vrtl_fn = _interp.get_attr(&self_mod, "_aix_vrtl")?;
        let vrtl = call_pos(_interp, vrtl_fn, std::slice::from_ref(&items[0]))?;
        let tag_fn = _interp.get_attr(&self_mod, "_aix_tag")?;
        call_pos(_interp, tag_fn, &[vrtl, items[1].clone()])
    }

    fn _aix_bgt() -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let sysconfig_mod = _interp.get_attr(&self_mod, "sysconfig")?;
        let get_cv = _interp.get_attr(&sysconfig_mod, "get_config_var")?;
        let gnu_type = call_pos(_interp, get_cv, &[Value::string("BUILD_GNU_TYPE")])?;
        if !_interp.truthy_value(&gnu_type)? {
            return Err(PyError::named("ValueError", "BUILD_GNU_TYPE is not defined"));
        }
        let vrtl_fn = _interp.get_attr(&self_mod, "_aix_vrtl")?;
        call_kw(_interp, vrtl_fn, &[], &[("vrmf", gnu_type)])
    }

    /// Return the platform_tag of the system Python was built on.
    fn aix_buildtag() -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let sysconfig_mod = _interp.get_attr(&self_mod, "sysconfig")?;
        let get_cv = _interp.get_attr(&sysconfig_mod, "get_config_var")?;
        let build_date_raw = call_pos(_interp, get_cv, &[Value::string("AIX_BUILDDATE")])?;
        let build_date = match call_pos(
            _interp,
            Value::builtin_function("int"),
            std::slice::from_ref(&build_date_raw),
        ) {
            Ok(v) => v,
            Err(e) if e.class_name_is("ValueError") || e.class_name_is("TypeError") => {
                let r = render_value_repr(_interp, &build_date_raw)?;
                return Err(PyError::named(
                    "ValueError",
                    format!("AIX_BUILDDATE is not defined or invalid: {r}"),
                ));
            }
            Err(e) => return Err(e),
        };
        let bgt_fn = _interp.get_attr(&self_mod, "_aix_bgt")?;
        let bgt = call_pos(_interp, bgt_fn, &[])?;
        let tag_fn = _interp.get_attr(&self_mod, "_aix_tag")?;
        call_pos(_interp, tag_fn, &[bgt, build_date])
    }
}
