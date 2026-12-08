// `ctypes.macholib.dyld` — 100% native-Rust port of CPython 3.12.3's
// `Lib/ctypes/macholib/dyld.py` (issue #3983).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::native_state::set_native_state;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyClass, PyInstance, PyModule, Value};

const MODULE_DOC: &str = "\ndyld emulation\n";

enum DyldIterKind {
    ImageSuffix {
        source: Value,
        started: bool,
        suffix: String,
        pending: Option<Value>,
    },
    OverrideSearch {
        name: Value,
        env: Value,
        initialized: bool,
        queue: VecDeque<Value>,
    },
    ExecutablePathSearch {
        name: Value,
        executable_path: Value,
        done: bool,
    },
    DefaultSearch {
        name: Value,
        env: Value,
        initialized: bool,
        queue: VecDeque<Value>,
    },
}

struct DyldIterState {
    kind: DyldIterKind,
}

thread_local! {
    static DYLD_ITER_CLASS: Rc<RefCell<PyClass>> = {
        let mut attrs = IndexMap::new();
        attrs.insert(
            "__module__".to_string(),
            Value::string("ctypes.macholib.dyld"),
        );
        attrs.insert(
            "__iter__".to_string(),
            Value::builtin_function("ctypes.macholib.dyld._DyldIter.__iter__"),
        );
        attrs.insert(
            "__next__".to_string(),
            Value::builtin_function("ctypes.macholib.dyld._DyldIter.__next__"),
        );
        Rc::new(RefCell::new(PyClass::new(
            "_DyldIter",
            "_DyldIter",
            None,
            attrs,
        )))
    };
}

fn make_dyld_iter(kind: DyldIterKind) -> Result<Value> {
    let cls = DYLD_ITER_CLASS.with(Rc::clone);
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::default(),
    })));
    set_native_state(&inst, DyldIterState { kind })?;
    Ok(inst)
}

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
    interp.load_module("ctypes.macholib.dyld")
}

fn get_os_mod(interp: &mut Interpreter) -> Result<Value> {
    let self_mod = get_self_mod(interp)?;
    interp.get_attr(&self_mod, "os")
}

fn os_path_join(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    let os_mod = get_os_mod(interp)?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let join_fn = interp.get_attr(&os_path, "join")?;
    call_pos(interp, join_fn, &[a.clone(), b.clone()])
}

fn os_path_basename(interp: &mut Interpreter, p: &Value) -> Result<Value> {
    let os_mod = get_os_mod(interp)?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let basename_fn = interp.get_attr(&os_path, "basename")?;
    call_pos(interp, basename_fn, std::slice::from_ref(p))
}

fn dyld_iter_next(interp: &mut Interpreter, state: &mut DyldIterState) -> Result<Value> {
    match &mut state.kind {
        DyldIterKind::ImageSuffix {
            source,
            started,
            suffix,
            pending,
        } => {
            if let Some(val) = pending.take() {
                return Ok(val);
            }
            if !*started {
                let it = call_pos(
                    interp,
                    Value::builtin_function("iter"),
                    std::slice::from_ref(source),
                )?;
                *source = it;
                *started = true;
            }
            let next_val = call_pos(
                interp,
                Value::builtin_function("next"),
                std::slice::from_ref(source),
            )?;
            let path = next_val
                .as_str()
                .ok_or_else(|| type_error("expected str path"))?;
            let suffixed = if let Some(prefix) = path.strip_suffix(".dylib") {
                format!("{prefix}{suffix}.dylib")
            } else {
                format!("{path}{suffix}")
            };
            *pending = Some(next_val);
            Ok(Value::string(suffixed))
        }
        DyldIterKind::OverrideSearch {
            name,
            env,
            initialized,
            queue,
        } => {
            if !*initialized {
                *initialized = true;
                let self_mod = get_self_mod(interp)?;
                let fw_info_fn = interp.get_attr(&self_mod, "framework_info")?;
                let fw = call_pos(interp, fw_info_fn, std::slice::from_ref(name))?;
                if !fw.is_none() {
                    let fw_name =
                        call_method(interp, &fw, "__getitem__", &[Value::string("name")])?;
                    let fw_path_fn = interp.get_attr(&self_mod, "dyld_framework_path")?;
                    let fw_paths = call_pos(interp, fw_path_fn, std::slice::from_ref(env))?;
                    for p in interp.collect_iterable(&fw_paths)? {
                        queue.push_back(os_path_join(interp, &p, &fw_name)?);
                    }
                }
                let lib_path_fn = interp.get_attr(&self_mod, "dyld_library_path")?;
                let lib_paths = call_pos(interp, lib_path_fn, std::slice::from_ref(env))?;
                let base = os_path_basename(interp, name)?;
                for p in interp.collect_iterable(&lib_paths)? {
                    queue.push_back(os_path_join(interp, &p, &base)?);
                }
            }
            queue
                .pop_front()
                .ok_or_else(|| PyError::named("StopIteration", ""))
        }
        DyldIterKind::ExecutablePathSearch {
            name,
            executable_path,
            done,
        } => {
            if *done {
                return Err(PyError::named("StopIteration", ""));
            }
            *done = true;
            if let Some(name_str) = name.as_str()
                && let Some(rest) = name_str.strip_prefix("@executable_path/")
                && !executable_path.is_none()
            {
                return os_path_join(interp, executable_path, &Value::string(rest));
            }
            Err(PyError::named("StopIteration", ""))
        }
        DyldIterKind::DefaultSearch {
            name,
            env,
            initialized,
            queue,
        } => {
            if !*initialized {
                *initialized = true;
                queue.push_back(name.clone());

                let self_mod = get_self_mod(interp)?;
                let fw_info_fn = interp.get_attr(&self_mod, "framework_info")?;
                let fw = call_pos(interp, fw_info_fn, std::slice::from_ref(name))?;

                let mut fw_name_opt: Option<Value> = None;
                let mut fallback_fw_paths: Vec<Value> = Vec::new();
                if !fw.is_none() {
                    let fw_name =
                        call_method(interp, &fw, "__getitem__", &[Value::string("name")])?;
                    let fb_fw_fn = interp.get_attr(&self_mod, "dyld_fallback_framework_path")?;
                    let fb_fw_val = call_pos(interp, fb_fw_fn, std::slice::from_ref(env))?;
                    fallback_fw_paths = interp.collect_iterable(&fb_fw_val)?;
                    for p in &fallback_fw_paths {
                        queue.push_back(os_path_join(interp, p, &fw_name)?);
                    }
                    fw_name_opt = Some(fw_name);
                }

                let fb_lib_fn = interp.get_attr(&self_mod, "dyld_fallback_library_path")?;
                let fb_lib_val = call_pos(interp, fb_lib_fn, std::slice::from_ref(env))?;
                let fallback_lib_paths = interp.collect_iterable(&fb_lib_val)?;
                let base = os_path_basename(interp, name)?;
                for p in &fallback_lib_paths {
                    queue.push_back(os_path_join(interp, p, &base)?);
                }

                if let Some(fw_name) = fw_name_opt
                    && fallback_fw_paths.is_empty()
                {
                    let def_fw = interp.get_attr(&self_mod, "DEFAULT_FRAMEWORK_FALLBACK")?;
                    for p in interp.collect_iterable(&def_fw)? {
                        queue.push_back(os_path_join(interp, &p, &fw_name)?);
                    }
                }

                if fallback_lib_paths.is_empty() {
                    let def_lib = interp.get_attr(&self_mod, "DEFAULT_LIBRARY_FALLBACK")?;
                    for p in interp.collect_iterable(&def_lib)? {
                        queue.push_back(os_path_join(interp, &p, &base)?);
                    }
                }
            }
            queue
                .pop_front()
                .ok_or_else(|| PyError::named("StopIteration", ""))
        }
    }
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let expanduser = interp.get_attr(&os_path, "expanduser")?;
    let home_frameworks = call_pos(
        interp,
        expanduser.clone(),
        &[Value::string("~/Library/Frameworks")],
    )?;
    let home_lib = call_pos(interp, expanduser, &[Value::string("~/lib")])?;

    let default_framework_fallback = Value::list(vec![
        home_frameworks,
        Value::string("/Library/Frameworks"),
        Value::string("/Network/Library/Frameworks"),
        Value::string("/System/Library/Frameworks"),
    ]);
    let default_library_fallback = Value::list(vec![
        home_lib,
        Value::string("/usr/local/lib"),
        Value::string("/lib"),
        Value::string("/usr/lib"),
    ]);

    let fw_mod = interp.load_module("ctypes.macholib.framework")?;
    let framework_info = interp.get_attr(&fw_mod, "framework_info")?;
    let dylib_mod = interp.load_module("ctypes.macholib.dylib")?;
    let dylib_info = interp.get_attr(&dylib_mod, "dylib_info")?;

    let itertools_mod = interp.load_module("itertools")?;
    let itertools_names: Vec<(String, Value)> = {
        let dir_res = call_pos(
            interp,
            Value::builtin_function("dir"),
            std::slice::from_ref(&itertools_mod),
        )?;
        let names = interp.collect_iterable(&dir_res)?;
        let mut out = Vec::new();
        for name_val in names {
            if let Some(name) = name_val.as_str()
                && !name.starts_with('_')
                && let Ok(v) = interp.get_attr(&itertools_mod, name)
            {
                out.push((name.to_string(), v));
            }
        }
        out
    };

    let shared_cache_fn = interp
        .load_module("_ctypes")
        .and_then(|c| interp.get_attr(&c, "_dyld_shared_cache_contains_path"))
        .ok();

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("framework_info".to_string(), framework_info);
    m.insert_attr("dylib_info".to_string(), dylib_info);
    for (k, v) in itertools_names {
        m.insert_attr(k, v);
    }
    if let Some(f) = shared_cache_fn {
        m.insert_attr("_dyld_shared_cache_contains_path".to_string(), f);
    }
    m.insert_attr(
        "DEFAULT_FRAMEWORK_FALLBACK".to_string(),
        default_framework_fallback,
    );
    m.insert_attr(
        "DEFAULT_LIBRARY_FALLBACK".to_string(),
        default_library_fallback,
    );
    m.attrs.shift_remove("_DyldIter");
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("ctypes.macholib"),
        "__all__" => Value::list(vec![
            Value::string("dyld_find"),
            Value::string("framework_find"),
            Value::string("framework_info"),
            Value::string("dylib_info"),
        ]),
    }

    #[native_state(DyldIterState)]
    class _DyldIter {
        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(self_val.0.clone())
        }

        fn __next__(#[state_mut] st: &mut DyldIterState) -> Result<Value> {
            dyld_iter_next(_interp, st)
        }
    }

    fn _dyld_shared_cache_contains_path(#[varargs] _args: &[Value]) -> Result<Value> {
        let _ = _interp;
        Err(PyError::named("NotImplementedError", ""))
    }

    fn dyld_env(env: PyValue, var: PyValue) -> Result<Value> {
        let env_obj = if env.0.is_none() {
            let os_mod = get_os_mod(_interp)?;
            _interp.get_attr(&os_mod, "environ")?
        } else {
            env.0
        };
        let rval = call_method(_interp, &env_obj, "get", &[var.0])?;
        if rval.is_none() {
            return Ok(Value::list(Vec::new()));
        }
        call_method(_interp, &rval, "split", &[Value::string(":")])
    }

    fn dyld_image_suffix(#[default(None)] env: Option<PyValue>) -> Result<Value> {
        let env_obj = match env {
            Some(v) if !v.0.is_none() => v.0,
            _ => {
                let os_mod = get_os_mod(_interp)?;
                _interp.get_attr(&os_mod, "environ")?
            }
        };
        call_method(
            _interp,
            &env_obj,
            "get",
            &[Value::string("DYLD_IMAGE_SUFFIX")],
        )
    }

    fn dyld_framework_path(#[default(None)] env: Option<PyValue>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let fn_val = _interp.get_attr(&self_mod, "dyld_env")?;
        let env_val = env.map(|v| v.0).unwrap_or_else(Value::none);
        call_pos(_interp, fn_val, &[env_val, Value::string("DYLD_FRAMEWORK_PATH")])
    }

    fn dyld_library_path(#[default(None)] env: Option<PyValue>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let fn_val = _interp.get_attr(&self_mod, "dyld_env")?;
        let env_val = env.map(|v| v.0).unwrap_or_else(Value::none);
        call_pos(_interp, fn_val, &[env_val, Value::string("DYLD_LIBRARY_PATH")])
    }

    fn dyld_fallback_framework_path(#[default(None)] env: Option<PyValue>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let fn_val = _interp.get_attr(&self_mod, "dyld_env")?;
        let env_val = env.map(|v| v.0).unwrap_or_else(Value::none);
        call_pos(
            _interp,
            fn_val,
            &[env_val, Value::string("DYLD_FALLBACK_FRAMEWORK_PATH")],
        )
    }

    fn dyld_fallback_library_path(#[default(None)] env: Option<PyValue>) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let fn_val = _interp.get_attr(&self_mod, "dyld_env")?;
        let env_val = env.map(|v| v.0).unwrap_or_else(Value::none);
        call_pos(
            _interp,
            fn_val,
            &[env_val, Value::string("DYLD_FALLBACK_LIBRARY_PATH")],
        )
    }

    /// For a potential path iterator, add DYLD_IMAGE_SUFFIX semantics
    fn dyld_image_suffix_search(
        iterator: PyValue,
        #[default(None)] env: Option<PyValue>,
    ) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let suffix_fn = _interp.get_attr(&self_mod, "dyld_image_suffix")?;
        let env_val = env.map(|v| v.0).unwrap_or_else(Value::none);
        let suffix_val = call_pos(_interp, suffix_fn, &[env_val])?;
        if suffix_val.is_none() {
            return Ok(iterator.0);
        }
        let suffix = suffix_val
            .as_str()
            .ok_or_else(|| type_error("DYLD_IMAGE_SUFFIX must be str"))?
            .to_string();
        make_dyld_iter(DyldIterKind::ImageSuffix {
            source: iterator.0,
            started: false,
            suffix,
            pending: None,
        })
    }

    fn dyld_override_search(name: PyValue, #[default(None)] env: Option<PyValue>) -> Result<Value> {
        let _ = _interp;
        let env_val = env.map(|v| v.0).unwrap_or_else(Value::none);
        make_dyld_iter(DyldIterKind::OverrideSearch {
            name: name.0,
            env: env_val,
            initialized: false,
            queue: VecDeque::new(),
        })
    }

    fn dyld_executable_path_search(
        name: PyValue,
        #[default(None)] executable_path: Option<PyValue>,
    ) -> Result<Value> {
        let _ = _interp;
        let exe_val = executable_path.map(|v| v.0).unwrap_or_else(Value::none);
        make_dyld_iter(DyldIterKind::ExecutablePathSearch {
            name: name.0,
            executable_path: exe_val,
            done: false,
        })
    }

    fn dyld_default_search(name: PyValue, #[default(None)] env: Option<PyValue>) -> Result<Value> {
        let _ = _interp;
        let env_val = env.map(|v| v.0).unwrap_or_else(Value::none);
        make_dyld_iter(DyldIterKind::DefaultSearch {
            name: name.0,
            env: env_val,
            initialized: false,
            queue: VecDeque::new(),
        })
    }

    /// Find a library or framework using dyld semantics
    fn dyld_find(
        name: PyValue,
        #[default(None)] executable_path: Option<PyValue>,
        #[default(None)] env: Option<PyValue>,
    ) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let os_mod = get_os_mod(_interp)?;
        let os_path = _interp.get_attr(&os_mod, "path")?;
        let isfile_fn = _interp.get_attr(&os_path, "isfile")?;

        let env_val = env.map(|v| v.0).unwrap_or_else(Value::none);
        let exe_val = executable_path.map(|v| v.0).unwrap_or_else(Value::none);

        let override_fn = _interp.get_attr(&self_mod, "dyld_override_search")?;
        let exe_fn = _interp.get_attr(&self_mod, "dyld_executable_path_search")?;
        let default_fn = _interp.get_attr(&self_mod, "dyld_default_search")?;
        let suffix_search_fn = _interp.get_attr(&self_mod, "dyld_image_suffix_search")?;
        let chain_fn = _interp.get_attr(&self_mod, "chain")?;
        let shared_cache_fn = _interp.get_attr(&self_mod, "_dyld_shared_cache_contains_path")?;

        let it1 = call_pos(_interp, override_fn, &[name.0.clone(), env_val.clone()])?;
        let it2 = call_pos(_interp, exe_fn, &[name.0.clone(), exe_val])?;
        let it3 = call_pos(_interp, default_fn, &[name.0.clone(), env_val.clone()])?;
        let chained = call_pos(_interp, chain_fn, &[it1, it2, it3])?;
        let search_it = call_pos(_interp, suffix_search_fn, &[chained, env_val])?;
        let iter_obj = call_pos(_interp, Value::builtin_function("iter"), &[search_it])?;
        let next_fn = Value::builtin_function("next");

        loop {
            let path = match call_pos(_interp, next_fn.clone(), std::slice::from_ref(&iter_obj)) {
                Ok(v) => v,
                Err(e) if e.class_name_is("StopIteration") => break,
                Err(e) => return Err(e),
            };
            let is_file = call_pos(_interp, isfile_fn.clone(), std::slice::from_ref(&path))?;
            if _interp.truthy_value(&is_file)? {
                return Ok(path);
            }
            match call_pos(_interp, shared_cache_fn.clone(), std::slice::from_ref(&path)) {
                Ok(found) => {
                    if _interp.truthy_value(&found)? {
                        return Ok(path);
                    }
                }
                Err(e) if e.class_name_is("NotImplementedError") => {}
                Err(e) => return Err(e),
            }
        }

        let name_str = _interp.render_value_as_str(&name.0)?;
        Err(PyError::named(
            "ValueError",
            format!("dylib {name_str} could not be found"),
        ))
    }

    /// Find a framework using dyld semantics in a very loose manner.
    ///
    /// Will take input such as:
    ///     Python
    ///     Python.framework
    ///     Python.framework/Versions/Current
    fn framework_find(
        r#fn: PyStr<'_>,
        #[default(None)] executable_path: Option<PyValue>,
        #[default(None)] env: Option<PyValue>,
    ) -> Result<Value> {
        let self_mod = get_self_mod(_interp)?;
        let dyld_find_fn = _interp.get_attr(&self_mod, "dyld_find")?;
        let exe_val = executable_path.map(|v| v.0).unwrap_or_else(Value::none);
        let env_val = env.map(|v| v.0).unwrap_or_else(Value::none);

        let first_err = match call_kw(
            _interp,
            dyld_find_fn.clone(),
            &[Value::string(r#fn.0.as_ref())],
            &[
                ("executable_path", exe_val.clone()),
                ("env", env_val.clone()),
            ],
        ) {
            Ok(res) => return Ok(res),
            Err(e) if e.class_name_is("ValueError") => e,
            Err(e) => return Err(e),
        };

        let mut fn_str = r#fn.0.to_string();
        let fmwk_index = match fn_str.rfind(".framework") {
            Some(idx) => idx,
            None => {
                let idx = fn_str.len();
                fn_str.push_str(".framework");
                idx
            }
        };
        let prefix = Value::string(&fn_str[..fmwk_index]);
        let base = os_path_basename(_interp, &prefix)?;
        let candidate = os_path_join(_interp, &Value::string(&fn_str), &base)?;

        match call_kw(
            _interp,
            dyld_find_fn,
            &[candidate],
            &[("executable_path", exe_val), ("env", env_val)],
        ) {
            Ok(res) => Ok(res),
            Err(e) if e.class_name_is("ValueError") => Err(first_err),
            Err(e) => Err(e),
        }
    }
}
