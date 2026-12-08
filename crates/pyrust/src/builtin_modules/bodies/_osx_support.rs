// `_osx_support` — 100% native-Rust port of CPython 3.12.3's
// `Lib/_osx_support.py` (issue #3983).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyBool, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::{PyModule, Value};

const MODULE_DOC: &str = "Shared OS X support functions.";

const UNIVERSAL_CONFIG_VARS: &[&str] = &[
    "CFLAGS",
    "LDFLAGS",
    "CPPFLAGS",
    "BASECFLAGS",
    "BLDSHARED",
    "LDSHARED",
    "CC",
    "CXX",
    "PY_CFLAGS",
    "PY_LDFLAGS",
    "PY_CPPFLAGS",
    "PY_CORE_CFLAGS",
    "PY_CORE_LDFLAGS",
];

const COMPILER_CONFIG_VARS: &[&str] = &["BLDSHARED", "LDSHARED", "CC", "CXX"];

const INITPRE: &str = "_OSX_SUPPORT_INITIAL_";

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
    interp.load_module("_osx_support")
}

fn get_os_mod(interp: &mut Interpreter) -> Result<Value> {
    let self_mod = get_self_mod(interp)?;
    interp.get_attr(&self_mod, "os")
}

fn get_re_mod(interp: &mut Interpreter) -> Result<Value> {
    let self_mod = get_self_mod(interp)?;
    interp.get_attr(&self_mod, "re")
}

fn get_sys_mod(interp: &mut Interpreter) -> Result<Value> {
    let self_mod = get_self_mod(interp)?;
    interp.get_attr(&self_mod, "sys")
}

fn get_initpre(interp: &mut Interpreter) -> Result<String> {
    let self_mod = get_self_mod(interp)?;
    let val = interp.get_attr(&self_mod, "_INITPRE")?;
    Ok(val.as_str().unwrap_or(INITPRE).to_string())
}

fn get_str_tuple_attr(
    interp: &mut Interpreter,
    attr_name: &str,
    fallback: &[&str],
) -> Result<Vec<String>> {
    let self_mod = get_self_mod(interp)?;
    if let Ok(val) = interp.get_attr(&self_mod, attr_name) {
        let items = interp.collect_iterable(&val)?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let s = item
                .as_str()
                .ok_or_else(|| type_error("config var name must be str"))?;
            out.push(s.to_string());
        }
        return Ok(out);
    }
    Ok(fallback.iter().map(|s| (*s).to_string()).collect())
}

fn mapping_contains(interp: &mut Interpreter, mapping: &Value, key: &Value) -> Result<bool> {
    let res = call_method(interp, mapping, "__contains__", std::slice::from_ref(key))?;
    interp.truthy_value(&res)
}

fn mapping_getitem(interp: &mut Interpreter, mapping: &Value, key: &Value) -> Result<Value> {
    call_method(interp, mapping, "__getitem__", std::slice::from_ref(key))
}

fn mapping_setitem(
    interp: &mut Interpreter,
    mapping: &Value,
    key: Value,
    val: Value,
) -> Result<()> {
    call_method(interp, mapping, "__setitem__", &[key, val])?;
    Ok(())
}

fn mapping_delitem(interp: &mut Interpreter, mapping: &Value, key: &Value) -> Result<()> {
    call_method(interp, mapping, "__delitem__", std::slice::from_ref(key))?;
    Ok(())
}

fn mapping_get(
    interp: &mut Interpreter,
    mapping: &Value,
    key: &str,
    default: Value,
) -> Result<Value> {
    call_method(interp, mapping, "get", &[Value::string(key), default])
}

fn re_sub_str(
    interp: &mut Interpreter,
    pattern: &str,
    repl: &str,
    string: &str,
    ascii_flag: bool,
) -> Result<String> {
    let re_mod = get_re_mod(interp)?;
    let sub_fn = interp.get_attr(&re_mod, "sub")?;
    let res = if ascii_flag {
        let ascii = interp.get_attr(&re_mod, "ASCII")?;
        call_kw(
            interp,
            sub_fn,
            &[
                Value::string(pattern),
                Value::string(repl),
                Value::string(string),
            ],
            &[("flags", ascii)],
        )?
    } else {
        call_pos(
            interp,
            sub_fn,
            &[
                Value::string(pattern),
                Value::string(repl),
                Value::string(string),
            ],
        )?
    };
    Ok(res
        .as_str()
        .ok_or_else(|| type_error("re.sub returned non-str"))?
        .to_string())
}

fn re_search_val(interp: &mut Interpreter, pattern: &str, string: &str) -> Result<Value> {
    let re_mod = get_re_mod(interp)?;
    let search_fn = interp.get_attr(&re_mod, "search")?;
    call_pos(
        interp,
        search_fn,
        &[Value::string(pattern), Value::string(string)],
    )
}

fn re_findall_strs(interp: &mut Interpreter, pattern: &str, string: &str) -> Result<Vec<String>> {
    let re_mod = get_re_mod(interp)?;
    let findall_fn = interp.get_attr(&re_mod, "findall")?;
    let res = call_pos(
        interp,
        findall_fn,
        &[Value::string(pattern), Value::string(string)],
    )?;
    let items = interp.collect_iterable(&res)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| type_error("expected str match"))?;
        out.push(s.to_string());
    }
    Ok(out)
}

fn save_modified_via_module(
    interp: &mut Interpreter,
    config_vars: &Value,
    cv: &str,
    newvalue: &str,
) -> Result<()> {
    let self_mod = get_self_mod(interp)?;
    let save_fn = interp.get_attr(&self_mod, "_save_modified_value")?;
    call_pos(
        interp,
        save_fn,
        &[
            config_vars.clone(),
            Value::string(cv),
            Value::string(newvalue),
        ],
    )?;
    Ok(())
}

fn parse_version_tuple_2(ver: &str) -> Option<Vec<i64>> {
    ver.split('.')
        .take(2)
        .map(|part| part.trim().parse::<i64>().ok())
        .collect()
}

fn sys_maxsize_ge_2_32(interp: &mut Interpreter) -> Result<bool> {
    let sys_mod = get_sys_mod(interp)?;
    let maxsize = interp.get_attr(&sys_mod, "maxsize")?;
    let threshold = Value::int(1i64 << 32);
    let ge_res = call_method(interp, &maxsize, "__ge__", &[threshold])?;
    interp.truthy_value(&ge_res)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let os_mod = interp.load_module("os")?;
    let re_mod = interp.load_module("re")?;
    let sys_mod = interp.load_module("sys")?;

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("sys".to_string(), sys_mod);
    Ok(())
}

pyrust_module! {
    constants {
        "__all__" => Value::list(vec![
            Value::string("compiler_fixup"),
            Value::string("customize_config_vars"),
            Value::string("customize_compiler"),
            Value::string("get_platform_osx"),
        ]),
        "_UNIVERSAL_CONFIG_VARS" => Value::tuple(
            UNIVERSAL_CONFIG_VARS.iter().map(|s| Value::string(*s)).collect()
        ),
        "_COMPILER_CONFIG_VARS" => Value::tuple(
            COMPILER_CONFIG_VARS.iter().map(|s| Value::string(*s)).collect()
        ),
        "_INITPRE" => Value::string(INITPRE),
        "_SYSTEM_VERSION" => Value::none(),
        "_SYSTEM_VERSION_TUPLE" => Value::none(),
        "_cache_default_sysroot" => Value::none(),
    }

    /// Tries to find 'executable' in the directories listed in 'path'.
    ///
    /// A string listing directories separated by 'os.pathsep'; defaults to
    /// os.environ['PATH'].  Returns the complete filename or None if not found.
    fn _find_executable(
        executable: PyStr<'_>,
        #[default(None)] path: Option<PyValue>,
    ) -> Result<Value> {
        let os_mod = get_os_mod(_interp)?;
        let sys_mod = get_sys_mod(_interp)?;
        let os_path = _interp.get_attr(&os_mod, "path")?;

        let path_str = match path {
            Some(v) if !v.0.is_none() => v
                .0
                .as_str()
                .ok_or_else(|| type_error("path must be a str or None"))?
                .to_string(),
            _ => {
                let environ = _interp.get_attr(&os_mod, "environ")?;
                let p = mapping_getitem(_interp, &environ, &Value::string("PATH"))?;
                p.as_str()
                    .ok_or_else(|| type_error("PATH must be str"))?
                    .to_string()
            }
        };

        let pathsep_val = _interp.get_attr(&os_mod, "pathsep")?;
        let pathsep = pathsep_val.as_str().unwrap_or(if cfg!(windows) { ";" } else { ":" });
        let paths: Vec<&str> = path_str.split(pathsep).collect();

        let splitext_fn = _interp.get_attr(&os_path, "splitext")?;
        let split_res = call_pos(_interp, splitext_fn, &[Value::string(executable.0.as_ref())])?;
        let split_items = _interp.collect_iterable(&split_res)?;
        let ext = split_items
            .get(1)
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let platform_val = _interp.get_attr(&sys_mod, "platform")?;
        let mut exe = executable.0.to_string();
        if platform_val.as_str() == Some("win32") && ext != ".exe" {
            exe.push_str(".exe");
        }

        let isfile_fn = _interp.get_attr(&os_path, "isfile")?;
        let join_fn = _interp.get_attr(&os_path, "join")?;

        let exists_direct = call_pos(_interp, isfile_fn.clone(), &[Value::string(&exe)])?;
        if !_interp.truthy_value(&exists_direct)? {
            for p in paths {
                let f = call_pos(_interp, join_fn.clone(), &[Value::string(p), Value::string(&exe)])?;
                let exists = call_pos(_interp, isfile_fn.clone(), std::slice::from_ref(&f))?;
                if _interp.truthy_value(&exists)? {
                    return Ok(f);
                }
            }
            Ok(Value::none())
        } else {
            Ok(Value::string(exe))
        }
    }

    /// Output from successful command execution or None
    fn _read_output(
        commandstring: PyStr<'_>,
        #[default(false.into())] capture_stderr: PyBool,
    ) -> Result<Value> {
        let os_mod = get_os_mod(_interp)?;
        let fp = match _interp.load_module("tempfile") {
            Ok(tempfile_mod) => {
                let ntf = _interp.get_attr(&tempfile_mod, "NamedTemporaryFile")?;
                call_pos(_interp, ntf, &[])?
            }
            Err(e) if e.class_name_is("ImportError") => {
                let getpid = _interp.get_attr(&os_mod, "getpid")?;
                let pid = call_pos(_interp, getpid, &[])?;
                let pid_str = _interp.render_value_as_str(&pid)?;
                let fname = format!("/tmp/_osx_support.{pid_str}");
                call_pos(
                    _interp,
                    Value::builtin_function("open"),
                    &[Value::string(fname), Value::string("w+b")],
                )?
            }
            Err(e) => return Err(e),
        };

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
                let data = call_method(_interp, &fp, "read", &[])?;
                let decoded = call_method(_interp, &data, "decode", &[Value::string("utf-8")])?;
                let stripped = call_method(_interp, &decoded, "strip", &[])?;
                Ok(stripped)
            } else {
                Ok(Value::none())
            }
        })();

        let _ = call_method(_interp, &fp, "close", &[]);
        result
    }

    /// Find a build tool on current path or using xcrun
    fn _find_build_tool(toolname: PyStr<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let find_exe = _interp.get_attr(&self_mod, "_find_executable")?;
        let first = call_pos(_interp, find_exe, &[Value::string(toolname.0.as_ref())])?;
        if _interp.truthy_value(&first)? {
            return Ok(first);
        }
        let read_out = _interp.get_attr(&self_mod, "_read_output")?;
        let second = call_pos(
            _interp,
            read_out,
            &[Value::string(format!("/usr/bin/xcrun -find {}", toolname.0))],
        )?;
        if _interp.truthy_value(&second)? {
            return Ok(second);
        }
        Ok(Value::string(""))
    }

    /// Return the OS X system version as a string
    fn _get_system_version() -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let cur = _interp.get_attr(&self_mod, "_SYSTEM_VERSION")?;
        if !cur.is_none() {
            return Ok(cur);
        }

        let mut version = String::new();
        _interp.assign_attr(self_mod.clone(), "_SYSTEM_VERSION", Value::string(""))?;

        let open_res = call_kw(
            _interp,
            Value::builtin_function("open"),
            &[Value::string(
                "/System/Library/CoreServices/SystemVersion.plist",
            )],
            &[("encoding", Value::string("utf-8"))],
        );

        match open_res {
            Ok(f) => {
                let read_res = (|| -> Result<Option<String>> {
                    let text_val = call_method(_interp, &f, "read", &[])?;
                    let text = text_val.as_str().unwrap_or("");
                    let m = re_search_val(
                        _interp,
                        r"<key>ProductUserVisibleVersion</key>\s*<string>(.*?)</string>",
                        text,
                    )?;
                    if !m.is_none() {
                        let g1 = call_method(_interp, &m, "group", &[Value::int(1)])?;
                        if let Some(s) = g1.as_str() {
                            let parts: Vec<&str> = s.split('.').take(2).collect();
                            return Ok(Some(parts.join(".")));
                        }
                    }
                    Ok(None)
                })();
                let _ = call_method(_interp, &f, "close", &[]);
                if let Some(v) = read_res? {
                    version = v;
                }
            }
            Err(e) if e.class_name_is("OSError") || e.class_name_is("FileNotFoundError") || e.class_name_is("PermissionError") => {}
            Err(e) => return Err(e),
        }

        let out = Value::string(version);
        _interp.assign_attr(self_mod, "_SYSTEM_VERSION", out.clone())?;
        Ok(out)
    }

    /// Return the macOS system version as a tuple
    ///
    /// The return value is safe to use to compare
    /// two version numbers.
    fn _get_system_version_tuple() -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let cur = _interp.get_attr(&self_mod, "_SYSTEM_VERSION_TUPLE")?;
        if !cur.is_none() {
            return Ok(cur);
        }

        let get_ver = _interp.get_attr(&self_mod, "_get_system_version")?;
        let ver_val = call_pos(_interp, get_ver, &[])?;
        if _interp.truthy_value(&ver_val)? {
            let ver_str = ver_val.as_str().unwrap_or("");
            let mut elems = Vec::new();
            let mut ok = true;
            for part in ver_str.split('.') {
                match part.trim().parse::<i64>() {
                    Ok(n) => elems.push(Value::int(n)),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            let tup = if ok {
                Value::tuple(elems)
            } else {
                Value::tuple(Vec::new())
            };
            _interp.assign_attr(self_mod, "_SYSTEM_VERSION_TUPLE", tup.clone())?;
            return Ok(tup);
        }

        Ok(Value::none())
    }

    /// Remove original unmodified values for testing
    fn _remove_original_values(_config_vars: PyValueRef<'_>) -> Result<Value> {
        let initpre = get_initpre(_interp)?;
        let keys = _interp.collect_iterable(_config_vars.0)?;
        for k in keys {
            if let Some(s) = k.as_str()
                && s.starts_with(&initpre)
            {
                mapping_delitem(_interp, _config_vars.0, &k)?;
            }
        }
        Ok(Value::none())
    }

    /// Save modified and original unmodified value of configuration var
    fn _save_modified_value(
        _config_vars: PyValueRef<'_>,
        cv: PyStr<'_>,
        newvalue: PyValue,
    ) -> Result<Value> {
        let initpre = get_initpre(_interp)?;
        let oldvalue = mapping_get(_interp, _config_vars.0, &cv.0, Value::string(""))?;
        let init_key = Value::string(format!("{initpre}{}", cv.0));
        let neq = !_interp.values_richcompare_eq(&oldvalue, &newvalue.0)?;
        if neq && !mapping_contains(_interp, _config_vars.0, &init_key)? {
            mapping_setitem(_interp, _config_vars.0, init_key, oldvalue)?;
        }
        mapping_setitem(_interp, _config_vars.0, Value::string(cv.0.as_ref()), newvalue.0)?;
        Ok(Value::none())
    }

    /// Returns the root of the default SDK for this system, or '/'
    fn _default_sysroot(cc: PyStr<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let cached = _interp.get_attr(&self_mod, "_cache_default_sysroot")?;
        if !cached.is_none() {
            return Ok(cached);
        }

        let read_out = _interp.get_attr(&self_mod, "_read_output")?;
        let contents_val = call_pos(
            _interp,
            read_out,
            &[
                Value::string(format!("{} -c -E -v - </dev/null", cc.0)),
                Value::bool_(true),
            ],
        )?;
        let contents_lines = call_method(_interp, &contents_val, "splitlines", &[])?;
        let lines = _interp.collect_iterable(&contents_lines)?;

        let mut in_incdirs = false;
        let mut found: Option<String> = None;
        for line_val in lines {
            let line = line_val.as_str().unwrap_or("");
            if line.starts_with("#include <...>") {
                in_incdirs = true;
            } else if line.starts_with("End of search list") {
                in_incdirs = false;
            } else if in_incdirs {
                let trimmed = line.trim();
                if trimmed == "/usr/include" {
                    found = Some("/".to_string());
                } else if let Some(prefix) = trimmed.strip_suffix("/usr/include")
                    && prefix.ends_with(".sdk")
                {
                    found = Some(prefix.to_string());
                }
            }
        }

        let sysroot = Value::string(found.unwrap_or_else(|| "/".to_string()));
        _interp.assign_attr(self_mod, "_cache_default_sysroot", sysroot.clone())?;
        Ok(sysroot)
    }

    /// Returns True if universal builds are supported on this system
    fn _supports_universal_builds() -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let get_tup = _interp.get_attr(&self_mod, "_get_system_version_tuple")?;
        let osx_version = call_pos(_interp, get_tup, &[])?;
        if !_interp.truthy_value(&osx_version)? {
            return Ok(Value::bool_(false));
        }
        let target = Value::tuple(vec![Value::int(10), Value::int(4)]);
        let ge = call_method(_interp, &osx_version, "__ge__", &[target])?;
        Ok(Value::bool_(_interp.truthy_value(&ge)?))
    }

    /// Returns True if arm64 builds are supported on this system
    fn _supports_arm64_builds() -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let get_tup = _interp.get_attr(&self_mod, "_get_system_version_tuple")?;
        let osx_version = call_pos(_interp, get_tup, &[])?;
        if !_interp.truthy_value(&osx_version)? {
            return Ok(Value::bool_(false));
        }
        let target = Value::tuple(vec![Value::int(11), Value::int(0)]);
        let ge = call_method(_interp, &osx_version, "__ge__", &[target])?;
        Ok(Value::bool_(_interp.truthy_value(&ge)?))
    }

    /// Find appropriate C compiler for extension module builds
    fn _find_appropriate_compiler(_config_vars: PyValueRef<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let os_mod = get_os_mod(_interp)?;
        let environ = _interp.get_attr(&os_mod, "environ")?;
        if mapping_contains(_interp, &environ, &Value::string("CC"))? {
            return Ok(_config_vars.0.clone());
        }

        let cc_val = mapping_getitem(_interp, _config_vars.0, &Value::string("CC"))?;
        let cc_str = cc_val
            .as_str()
            .ok_or_else(|| type_error("CC config var must be str"))?;
        let oldcc = cc_str
            .split_whitespace()
            .next()
            .ok_or_else(|| PyError::named("IndexError", "list index out of range"))?
            .to_string();

        let find_exe = _interp.get_attr(&self_mod, "_find_executable")?;
        let find_tool = _interp.get_attr(&self_mod, "_find_build_tool")?;
        let read_out = _interp.get_attr(&self_mod, "_read_output")?;

        let mut cc = oldcc.clone();
        let found = call_pos(_interp, find_exe, &[Value::string(&cc)])?;
        if !_interp.truthy_value(&found)? {
            let clang = call_pos(_interp, find_tool, &[Value::string("clang")])?;
            cc = clang.as_str().unwrap_or("").to_string();
        } else {
            let os_path = _interp.get_attr(&os_mod, "path")?;
            let basename_fn = _interp.get_attr(&os_path, "basename")?;
            let base = call_pos(_interp, basename_fn, &[Value::string(&cc)])?;
            if base.as_str().is_some_and(|s| s.starts_with("gcc")) {
                let escaped = cc.replace('\'', "'\"'\"'");
                let data = call_pos(
                    _interp,
                    read_out,
                    &[Value::string(format!("'{escaped}' --version"))],
                )?;
                if _interp.truthy_value(&data)?
                    && data.as_str().is_some_and(|s| s.contains("llvm-gcc"))
                {
                    let clang = call_pos(_interp, find_tool, &[Value::string("clang")])?;
                    cc = clang.as_str().unwrap_or("").to_string();
                }
            }
        }

        if cc.is_empty() {
            return Err(PyError::named(
                "SystemError",
                "Cannot locate working compiler",
            ));
        }

        if cc != oldcc {
            let compiler_vars =
                get_str_tuple_attr(_interp, "_COMPILER_CONFIG_VARS", COMPILER_CONFIG_VARS)?;
            for cv in compiler_vars {
                let cv_key = Value::string(&cv);
                if mapping_contains(_interp, _config_vars.0, &cv_key)?
                    && !mapping_contains(_interp, &environ, &cv_key)?
                {
                    let cur_val = mapping_getitem(_interp, _config_vars.0, &cv_key)?;
                    let cur_str = cur_val.as_str().unwrap_or("");
                    let mut cv_split: Vec<String> =
                        cur_str.split_whitespace().map(str::to_string).collect();
                    if !cv_split.is_empty() {
                        cv_split[0] = if cv != "CXX" {
                            cc.clone()
                        } else {
                            format!("{cc}++")
                        };
                    }
                    save_modified_via_module(_interp, _config_vars.0, &cv, &cv_split.join(" "))?;
                }
            }
        }

        Ok(_config_vars.0.clone())
    }

    /// Remove all universal build arguments from config vars
    fn _remove_universal_flags(_config_vars: PyValueRef<'_>) -> Result<Value> {
        let os_mod = get_os_mod(_interp)?;
        let environ = _interp.get_attr(&os_mod, "environ")?;
        let universal_vars =
            get_str_tuple_attr(_interp, "_UNIVERSAL_CONFIG_VARS", UNIVERSAL_CONFIG_VARS)?;
        for cv in universal_vars {
            let cv_key = Value::string(&cv);
            if mapping_contains(_interp, _config_vars.0, &cv_key)?
                && !mapping_contains(_interp, &environ, &cv_key)?
            {
                let cur_val = mapping_getitem(_interp, _config_vars.0, &cv_key)?;
                let flags = cur_val
                    .as_str()
                    .ok_or_else(|| type_error("config var value must be str"))?;
                let flags = re_sub_str(_interp, r"-arch\s+\w+\s", " ", flags, true)?;
                let flags = re_sub_str(_interp, r"-isysroot\s*\S+", " ", &flags, false)?;
                save_modified_via_module(_interp, _config_vars.0, &cv, &flags)?;
            }
        }
        Ok(_config_vars.0.clone())
    }

    /// Remove any unsupported archs from config vars
    fn _remove_unsupported_archs(_config_vars: PyValueRef<'_>) -> Result<Value> {
        let os_mod = get_os_mod(_interp)?;
        let environ = _interp.get_attr(&os_mod, "environ")?;
        if mapping_contains(_interp, &environ, &Value::string("CC"))? {
            return Ok(_config_vars.0.clone());
        }

        let cflags_val = mapping_getitem(_interp, _config_vars.0, &Value::string("CFLAGS"))?;
        let cflags = cflags_val.as_str().unwrap_or("");
        let m = re_search_val(_interp, r"-arch\s+ppc", cflags)?;
        if !m.is_none() {
            let cc_val = mapping_getitem(_interp, _config_vars.0, &Value::string("CC"))?;
            let cc_str = cc_val.as_str().unwrap_or("");
            let escaped = cc_str.replace('\'', "'\"'\"'");
            let cmd = format!(
                "echo 'int main{{}};' | '{escaped}' -c -arch ppc -x c -o /dev/null /dev/null 2>/dev/null"
            );
            let system_fn = _interp.get_attr(&os_mod, "system")?;
            let status = call_pos(_interp, system_fn, &[Value::string(cmd)])?;
            if _interp.truthy_value(&status)? {
                let universal_vars =
                    get_str_tuple_attr(_interp, "_UNIVERSAL_CONFIG_VARS", UNIVERSAL_CONFIG_VARS)?;
                for cv in universal_vars {
                    let cv_key = Value::string(&cv);
                    if mapping_contains(_interp, _config_vars.0, &cv_key)?
                        && !mapping_contains(_interp, &environ, &cv_key)?
                    {
                        let cur_val = mapping_getitem(_interp, _config_vars.0, &cv_key)?;
                        let flags = cur_val.as_str().unwrap_or("");
                        let flags = re_sub_str(_interp, r"-arch\s+ppc\w*\s", " ", flags, false)?;
                        save_modified_via_module(_interp, _config_vars.0, &cv, &flags)?;
                    }
                }
            }
        }
        Ok(_config_vars.0.clone())
    }

    /// Allow override of all archs with ARCHFLAGS env var
    fn _override_all_archs(_config_vars: PyValueRef<'_>) -> Result<Value> {
        let os_mod = get_os_mod(_interp)?;
        let environ = _interp.get_attr(&os_mod, "environ")?;
        if mapping_contains(_interp, &environ, &Value::string("ARCHFLAGS"))? {
            let arch_val = mapping_getitem(_interp, &environ, &Value::string("ARCHFLAGS"))?;
            let arch = arch_val.as_str().unwrap_or("");
            let universal_vars =
                get_str_tuple_attr(_interp, "_UNIVERSAL_CONFIG_VARS", UNIVERSAL_CONFIG_VARS)?;
            for cv in universal_vars {
                let cv_key = Value::string(&cv);
                if mapping_contains(_interp, _config_vars.0, &cv_key)? {
                    let cur_val = mapping_getitem(_interp, _config_vars.0, &cv_key)?;
                    let flags = cur_val.as_str().unwrap_or("");
                    if flags.contains("-arch") {
                        let replaced = re_sub_str(_interp, r"-arch\s+\w+\s", " ", flags, false)?;
                        let new_flags = format!("{replaced} {arch}");
                        save_modified_via_module(_interp, _config_vars.0, &cv, &new_flags)?;
                    }
                }
            }
        }
        Ok(_config_vars.0.clone())
    }

    /// Remove references to any SDKs not available
    fn _check_for_unavailable_sdk(_config_vars: PyValueRef<'_>) -> Result<Value> {
        let os_mod = get_os_mod(_interp)?;
        let os_path = _interp.get_attr(&os_mod, "path")?;
        let exists_fn = _interp.get_attr(&os_path, "exists")?;
        let environ = _interp.get_attr(&os_mod, "environ")?;

        let cflags_val = mapping_get(_interp, _config_vars.0, "CFLAGS", Value::string(""))?;
        let cflags = cflags_val.as_str().unwrap_or("");
        let m = re_search_val(_interp, r"-isysroot\s*(\S+)", cflags)?;
        if !m.is_none() {
            let sdk = call_method(_interp, &m, "group", &[Value::int(1)])?;
            let sdk_exists = call_pos(_interp, exists_fn, &[sdk])?;
            if !_interp.truthy_value(&sdk_exists)? {
                let universal_vars =
                    get_str_tuple_attr(_interp, "_UNIVERSAL_CONFIG_VARS", UNIVERSAL_CONFIG_VARS)?;
                for cv in universal_vars {
                    let cv_key = Value::string(&cv);
                    if mapping_contains(_interp, _config_vars.0, &cv_key)?
                        && !mapping_contains(_interp, &environ, &cv_key)?
                    {
                        let cur_val = mapping_getitem(_interp, _config_vars.0, &cv_key)?;
                        let flags = cur_val.as_str().unwrap_or("");
                        let flags =
                            re_sub_str(_interp, r"-isysroot\s*\S+(?:\s|$)", " ", flags, false)?;
                        save_modified_via_module(_interp, _config_vars.0, &cv, &flags)?;
                    }
                }
            }
        }
        Ok(_config_vars.0.clone())
    }

    /// This function will strip '-isysroot PATH' and '-arch ARCH' from the
    /// compile flags if the user has specified one them in extra_compile_flags.
    fn compiler_fixup(compiler_so: PyValueRef<'_>, cc_args: PyValueRef<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let os_mod = get_os_mod(_interp)?;
        let os_path = _interp.get_attr(&os_mod, "path")?;
        let environ = _interp.get_attr(&os_mod, "environ")?;

        let mut comp: Vec<Value> = _interp.collect_iterable(compiler_so.0)?;
        let cc_list: Vec<Value> = _interp.collect_iterable(cc_args.0)?;

        let supports_univ_fn = _interp.get_attr(&self_mod, "_supports_universal_builds")?;
        let supports_univ_val = call_pos(_interp, supports_univ_fn, &[])?;
        let supports_univ = _interp.truthy_value(&supports_univ_val)?;

        let (strip_arch, strip_sysroot) = if !supports_univ {
            (true, true)
        } else {
            let sa = cc_list.iter().any(|v| v.as_str() == Some("-arch"));
            let ss = cc_list
                .iter()
                .any(|v| v.as_str().is_some_and(|s| s.starts_with("-isysroot")));
            (sa, ss)
        };

        let has_archflags = mapping_contains(_interp, &environ, &Value::string("ARCHFLAGS"))?;
        if strip_arch || has_archflags {
            while let Some(idx) = comp.iter().position(|v| v.as_str() == Some("-arch")) {
                let end = (idx + 2).min(comp.len());
                comp.drain(idx..end);
            }
        } else {
            let supports_arm64_fn = _interp.get_attr(&self_mod, "_supports_arm64_builds")?;
            let supports_arm64_val = call_pos(_interp, supports_arm64_fn, &[])?;
            let supports_arm64 = _interp.truthy_value(&supports_arm64_val)?;
            if !supports_arm64 {
                let mut idx = comp.len();
                while idx > 0 {
                    idx -= 1;
                    if comp[idx].as_str() == Some("-arch") {
                        if idx + 1 >= comp.len() {
                            return Err(PyError::named("IndexError", "list index out of range"));
                        }
                        if comp[idx + 1].as_str() == Some("arm64") {
                            comp.drain(idx..idx + 2);
                        }
                    }
                }
            }
        }

        if has_archflags && !strip_arch {
            let af = mapping_getitem(_interp, &environ, &Value::string("ARCHFLAGS"))?;
            let af_str = af.as_str().unwrap_or("");
            for tok in af_str.split_whitespace() {
                comp.push(Value::string(tok));
            }
        }

        if strip_sysroot {
            while let Some(idx) = comp
                .iter()
                .position(|v| v.as_str().is_some_and(|s| s.starts_with("-isysroot")))
            {
                if comp[idx].as_str() == Some("-isysroot") {
                    let end = (idx + 2).min(comp.len());
                    comp.drain(idx..end);
                } else {
                    comp.remove(idx);
                }
            }
        }

        let mut sysroot: Option<String> = None;
        let cc_sysroot_idx = cc_list
            .iter()
            .position(|v| v.as_str().is_some_and(|s| s.starts_with("-isysroot")));
        let (argvar, found_idx) = if let Some(i) = cc_sysroot_idx {
            (&cc_list, Some(i))
        } else {
            let comp_idx = comp
                .iter()
                .position(|v| v.as_str().is_some_and(|s| s.starts_with("-isysroot")));
            (&comp, comp_idx)
        };

        if let Some(idx) = found_idx {
            let item = argvar[idx].as_str().unwrap_or("");
            if item == "-isysroot" {
                if idx + 1 >= argvar.len() {
                    return Err(PyError::named("IndexError", "list index out of range"));
                }
                sysroot = argvar[idx + 1].as_str().map(str::to_string);
            } else {
                sysroot = Some(item["-isysroot".len()..].to_string());
            }
        }

        if let Some(sr) = sysroot
            && !sr.is_empty()
        {
            let isdir_fn = _interp.get_attr(&os_path, "isdir")?;
            let ok_val = call_pos(_interp, isdir_fn, &[Value::string(&sr)])?;
            let ok = _interp.truthy_value(&ok_val)?;
            if !ok {
                let sys_mod = get_sys_mod(_interp)?;
                let stderr = _interp.get_attr(&sys_mod, "stderr")?;
                call_method(
                    _interp,
                    &stderr,
                    "write",
                    &[Value::string(format!(
                        "Compiling with an SDK that doesn't seem to exist: {sr}\n"
                    ))],
                )?;
                call_method(
                    _interp,
                    &stderr,
                    "write",
                    &[Value::string("Please check your Xcode installation\n")],
                )?;
                call_method(_interp, &stderr, "flush", &[])?;
            }
        }

        Ok(Value::list(comp))
    }

    /// Customize Python build configuration variables.
    fn customize_config_vars(_config_vars: PyValueRef<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let supports_univ_fn = _interp.get_attr(&self_mod, "_supports_universal_builds")?;
        let supports_univ_val = call_pos(_interp, supports_univ_fn, &[])?;
        if !_interp.truthy_value(&supports_univ_val)? {
            let rm_univ = _interp.get_attr(&self_mod, "_remove_universal_flags")?;
            call_pos(_interp, rm_univ, std::slice::from_ref(_config_vars.0))?;
        }
        let override_fn = _interp.get_attr(&self_mod, "_override_all_archs")?;
        call_pos(_interp, override_fn, std::slice::from_ref(_config_vars.0))?;
        let check_sdk = _interp.get_attr(&self_mod, "_check_for_unavailable_sdk")?;
        call_pos(_interp, check_sdk, std::slice::from_ref(_config_vars.0))?;
        Ok(_config_vars.0.clone())
    }

    /// Customize compiler path and configuration variables.
    fn customize_compiler(_config_vars: PyValueRef<'_>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let find_cc = _interp.get_attr(&self_mod, "_find_appropriate_compiler")?;
        call_pos(_interp, find_cc, std::slice::from_ref(_config_vars.0))?;
        let rm_unsup = _interp.get_attr(&self_mod, "_remove_unsupported_archs")?;
        call_pos(_interp, rm_unsup, std::slice::from_ref(_config_vars.0))?;
        let override_fn = _interp.get_attr(&self_mod, "_override_all_archs")?;
        call_pos(_interp, override_fn, std::slice::from_ref(_config_vars.0))?;
        Ok(_config_vars.0.clone())
    }

    /// Filter values for get_platform()
    fn get_platform_osx(
        _config_vars: PyValueRef<'_>,
        osname: PyValue,
        release: PyValue,
        machine: PyValue,
    ) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let initpre = get_initpre(_interp)?;

        let macver_val = mapping_get(
            _interp,
            _config_vars.0,
            "MACOSX_DEPLOYMENT_TARGET",
            Value::string(""),
        )?;
        let mut macver = macver_val.as_str().unwrap_or("").to_string();
        if !macver.is_empty() && !macver.contains('.') {
            macver.push_str(".0");
        }

        let get_sysver = _interp.get_attr(&self_mod, "_get_system_version")?;
        let sysver_val = call_pos(_interp, get_sysver, &[])?;
        let sysver_str = sysver_val.as_str().unwrap_or("");
        let macrelease_str = if !sysver_str.is_empty() {
            sysver_str.to_string()
        } else {
            macver.clone()
        };
        if macver.is_empty() {
            macver = macrelease_str.clone();
        }

        let mut out_osname = osname.0;
        let mut out_release = release.0;
        let mut out_machine = machine.0;

        if !macver.is_empty() {
            out_release = Value::string(&macver);
            out_osname = Value::string("macosx");

            let orig_cflags = mapping_get(_interp, _config_vars.0, "CFLAGS", Value::string(""))?;
            let cflags_val = mapping_get(
                _interp,
                _config_vars.0,
                &format!("{initpre}CFLAGS"),
                orig_cflags,
            )?;
            let cflags = cflags_val.as_str().unwrap_or("");

            let macrelease_tuple: Vec<i64> = if !macrelease_str.is_empty() {
                parse_version_tuple_2(&macrelease_str).unwrap_or_else(|| vec![10, 3])
            } else {
                vec![10, 3]
            };

            if macrelease_tuple.as_slice() >= [10, 4].as_slice() && cflags.trim().contains("-arch") {
                let raw_archs = re_findall_strs(_interp, r"-arch\s+(\S+)", cflags)?;
                let unique: BTreeSet<String> = raw_archs.into_iter().collect();
                let archs: Vec<String> = unique.into_iter().collect();
                let arch_refs: Vec<&str> = archs.iter().map(String::as_str).collect();

                let resolved = match arch_refs.as_slice() {
                    [only] => (*only).to_string(),
                    ["arm64", "x86_64"] => "universal2".to_string(),
                    ["i386", "ppc"] => "fat".to_string(),
                    ["i386", "x86_64"] => "intel".to_string(),
                    ["i386", "ppc", "x86_64"] => "fat3".to_string(),
                    ["ppc64", "x86_64"] => "fat64".to_string(),
                    ["i386", "ppc", "ppc64", "x86_64"] => "universal".to_string(),
                    _ => {
                        let tup = Value::tuple(archs.into_iter().map(Value::string).collect());
                        let r = render_value_repr(_interp, &tup)?;
                        return Err(PyError::named(
                            "ValueError",
                            format!("Don't know machine value for archs={r}"),
                        ));
                    }
                };
                out_machine = Value::string(resolved);
            } else if out_machine.as_str() == Some("i386") {
                if sys_maxsize_ge_2_32(_interp)? {
                    out_machine = Value::string("x86_64");
                }
            } else if matches!(out_machine.as_str(), Some("PowerPC" | "Power_Macintosh")) {
                if sys_maxsize_ge_2_32(_interp)? {
                    out_machine = Value::string("ppc64");
                } else {
                    out_machine = Value::string("ppc");
                }
            }
        }

        Ok(Value::tuple(vec![out_osname, out_release, out_machine]))
    }
}
