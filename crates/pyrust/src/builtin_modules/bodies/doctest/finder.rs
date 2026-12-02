//! `DocTestFinder` for the native Rust `doctest` module.

use crate::error::Result;
use crate::interpreter::{Interpreter, values_are_identical};
use crate::value::{PyDict, Value, ValueKind};

use super::support::{
    expect_str, getattr_int, getattr_opt, getattr_truthy, hasattr, isinstance, method,
    method_truthy, primitive_type, py_contains, py_eq, py_id, py_print, repr_of, setattr_val,
    str_of, truthy, try_catch, type_of, value_error, with_state,
};

fn builtin_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

pub(super) fn finder_init(
    interp: &mut Interpreter,
    self_val: &Value,
    verbose: Value,
    parser: Option<Value>,
    recurse: Value,
    exclude_empty: Value,
) -> Result<Value> {
    let parser_val = match parser {
        Some(p) => p,
        None => with_state(|s| s.default_parser.clone())?,
    };
    setattr_val(interp, self_val, "_parser", parser_val)?;
    setattr_val(interp, self_val, "_verbose", verbose)?;
    setattr_val(interp, self_val, "_recurse", recurse)?;
    setattr_val(interp, self_val, "_exclude_empty", exclude_empty)?;
    Ok(Value::none())
}

pub(super) fn finder_find(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: Value,
    name: Value,
    module: Value,
    globs: Value,
    extraglobs: Value,
) -> Result<Value> {
    let name_val = if name.is_none() {
        let extracted = getattr_opt(interp, &obj, "__name__")?.unwrap_or_else(Value::none);
        if extracted.is_none() {
            let ty = type_of(&obj);
            let ty_repr = repr_of(interp, &ty)?;
            return Err(value_error(format!(
                "DocTestFinder.find: name must be given when obj.__name__ doesn't exist: {ty_repr}"
            )));
        }
        extracted
    } else {
        name
    };

    let inspect_mod = interp.load_module("inspect")?;
    let module_val = if matches!(module.kind(), ValueKind::Bool(false)) {
        Value::none()
    } else if module.is_none() {
        method(
            interp,
            &inspect_mod,
            "getmodule",
            std::slice::from_ref(&obj),
        )?
    } else {
        module
    };

    // Read the module's source code via inspect + linecache.
    let source_lines = match try_catch(interp, |interp| {
        method(
            interp,
            &inspect_mod,
            "getsourcefile",
            std::slice::from_ref(&obj),
        )
    })? {
        Err(caught) => {
            if caught.is_builtin("TypeError") {
                caught.leave();
                Value::none()
            } else {
                return Err(caught.reraise());
            }
        }
        Ok(mut file_val) => {
            if !truthy(interp, &file_val)? {
                let gf = method(interp, &inspect_mod, "getfile", std::slice::from_ref(&obj))?;
                let gf_s = expect_str(interp, &gf)?;
                let chars: Vec<char> = gf_s.chars().collect();
                let is_special = chars.len() >= 3
                    && chars[0] == '<'
                    && chars[chars.len() - 2] == ']'
                    && chars[chars.len() - 1] == '>';
                file_val = if is_special { gf } else { Value::none() };
            }
            if file_val.is_none() {
                Value::none()
            } else {
                let linecache_mod = interp.load_module("linecache")?;
                let lines = if !module_val.is_none() {
                    let mod_dict = interp.get_attr(&module_val, "__dict__")?;
                    method(interp, &linecache_mod, "getlines", &[file_val, mod_dict])?
                } else {
                    method(interp, &linecache_mod, "getlines", &[file_val])?
                };
                if !truthy(interp, &lines)? {
                    Value::none()
                } else {
                    lines
                }
            }
        }
    };

    // Initialize globals, and merge in extraglobs.
    let globs_val = if globs.is_none() {
        if module_val.is_none() {
            Value::dict(PyDict::default())
        } else {
            let mdict = interp.get_attr(&module_val, "__dict__")?;
            method(interp, &mdict, "copy", &[])?
        }
    } else {
        method(interp, &globs, "copy", &[])?
    };

    if !extraglobs.is_none() {
        method(interp, &globs_val, "update", &[extraglobs])?;
    }
    if !py_contains(interp, &Value::string("__name__"), &globs_val)? {
        method(
            interp,
            &globs_val,
            "__setitem__",
            &[Value::string("__name__"), Value::string("__main__")],
        )?;
    }

    let tests = Value::list(Vec::new());
    let seen = Value::dict(PyDict::default());
    method(
        interp,
        self_val,
        "_find",
        &[
            tests.clone(),
            obj,
            name_val,
            module_val,
            source_lines,
            globs_val,
            seen,
        ],
    )?;
    method(interp, &tests, "sort", &[])?;
    Ok(tests)
}

pub(super) fn finder_from_module(
    interp: &mut Interpreter,
    module: Value,
    object: Value,
) -> Result<Value> {
    if module.is_none() {
        return Ok(Value::bool_(true));
    }
    let inspect_mod = interp.load_module("inspect")?;
    let is_func = method_truthy(
        interp,
        &inspect_mod,
        "isfunction",
        std::slice::from_ref(&object),
    )?;
    if is_func {
        let mod_dict = interp.get_attr(&module, "__dict__")?;
        let obj_globs = interp.get_attr(&object, "__globals__")?;
        if values_are_identical(&mod_dict, &obj_globs) {
            return Ok(Value::bool_(true));
        }
    }
    let obj_mod = method(
        interp,
        &inspect_mod,
        "getmodule",
        std::slice::from_ref(&object),
    )?;
    if !obj_mod.is_none() {
        return Ok(Value::bool_(values_are_identical(&module, &obj_mod)));
    }
    if is_func {
        let mod_dict = interp.get_attr(&module, "__dict__")?;
        let obj_globs = interp.get_attr(&object, "__globals__")?;
        return Ok(Value::bool_(values_are_identical(&mod_dict, &obj_globs)));
    }
    let is_md = method_truthy(
        interp,
        &inspect_mod,
        "ismethoddescriptor",
        std::slice::from_ref(&object),
    )?;
    let is_mw = method_truthy(
        interp,
        &inspect_mod,
        "ismethodwrapper",
        std::slice::from_ref(&object),
    )?;
    if is_md || is_mw {
        let obj_mod_name = if hasattr(interp, &object, "__objclass__")? {
            let oc = interp.get_attr(&object, "__objclass__")?;
            interp.get_attr(&oc, "__module__")?
        } else if hasattr(interp, &object, "__module__")? {
            interp.get_attr(&object, "__module__")?
        } else {
            return Ok(Value::bool_(true));
        };
        let mod_name = interp.get_attr(&module, "__name__")?;
        return Ok(Value::bool_(py_eq(interp, &mod_name, &obj_mod_name)?));
    }
    let is_cls = method_truthy(
        interp,
        &inspect_mod,
        "isclass",
        std::slice::from_ref(&object),
    )?;
    if is_cls {
        let mod_name = interp.get_attr(&module, "__name__")?;
        let cls_mod = interp.get_attr(&object, "__module__")?;
        return Ok(Value::bool_(py_eq(interp, &mod_name, &cls_mod)?));
    }
    if hasattr(interp, &object, "__module__")? {
        let mod_name = interp.get_attr(&module, "__name__")?;
        let obj_mod_name = interp.get_attr(&object, "__module__")?;
        return Ok(Value::bool_(py_eq(interp, &mod_name, &obj_mod_name)?));
    }
    let prop_cls = builtin_attr(interp, "property")?;
    if isinstance(interp, &object, &prop_cls)? {
        return Ok(Value::bool_(true));
    }
    if let ValueKind::BuiltinFunction(reg_key) = object.kind() {
        let mod_name = interp.get_attr(&module, "__name__")?;
        let mod_name_s = str_of(interp, &mod_name)?;
        let belongs = if reg_key.contains('.') {
            reg_key
                .strip_prefix(&mod_name_s)
                .is_some_and(|rest| rest.starts_with('.'))
        } else {
            mod_name_s == "builtins"
        };
        return Ok(Value::bool_(belongs));
    }
    Err(value_error("object must be a class or function"))
}

pub(super) fn finder_is_routine(interp: &mut Interpreter, obj: Value) -> Result<Value> {
    let inspect_mod = interp.load_module("inspect")?;
    let maybe_routine = match try_catch(interp, |interp| {
        method(interp, &inspect_mod, "unwrap", std::slice::from_ref(&obj))
    })? {
        Ok(unwrapped) => unwrapped,
        Err(caught) => {
            if caught.is_builtin("ValueError") {
                caught.leave();
                obj
            } else {
                return Err(caught.reraise());
            }
        }
    };
    method(interp, &inspect_mod, "isroutine", &[maybe_routine])
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finder_find_recursive(
    interp: &mut Interpreter,
    self_val: &Value,
    tests: Value,
    obj: Value,
    name: Value,
    module: Value,
    source_lines: Value,
    globs: Value,
    seen: Value,
) -> Result<Value> {
    let verbose = interp.get_attr(self_val, "_verbose")?;
    if truthy(interp, &verbose)? {
        let name_s = str_of(interp, &name)?;
        py_print(
            interp,
            &[Value::string(format!("Finding tests in {name_s}"))],
        )?;
    }

    let obj_id = py_id(interp, &obj)?;
    if py_contains(interp, &obj_id, &seen)? {
        return Ok(Value::none());
    }
    method(interp, &seen, "__setitem__", &[obj_id, Value::int(1)])?;

    let test = method(
        interp,
        self_val,
        "_get_test",
        &[
            obj.clone(),
            name.clone(),
            module.clone(),
            globs.clone(),
            source_lines.clone(),
        ],
    )?;
    if !test.is_none() {
        method(interp, &tests, "append", &[test])?;
    }

    let recurse = getattr_truthy(interp, self_val, "_recurse")?;
    if !recurse {
        return Ok(Value::none());
    }

    let inspect_mod = interp.load_module("inspect")?;
    let is_mod = method_truthy(interp, &inspect_mod, "ismodule", std::slice::from_ref(&obj))?;
    let name_s = str_of(interp, &name)?;

    if is_mod {
        let obj_dict = interp.get_attr(&obj, "__dict__")?;
        let items_val = method(interp, &obj_dict, "items", &[])?;
        let items = interp.collect_iterable(&items_val)?;
        for pair in items {
            let kv = interp.collect_iterable(&pair)?;
            let valname_s = str_of(interp, &kv[0])?;
            let val = kv[1].clone();
            let full_name = format!("{name_s}.{valname_s}");

            let is_r = method_truthy(interp, self_val, "_is_routine", std::slice::from_ref(&val))?;
            let is_c = if is_r {
                false
            } else {
                method_truthy(interp, &inspect_mod, "isclass", std::slice::from_ref(&val))?
            };
            if (is_r || is_c)
                && method_truthy(
                    interp,
                    self_val,
                    "_from_module",
                    &[module.clone(), val.clone()],
                )?
            {
                method(
                    interp,
                    self_val,
                    "_find",
                    &[
                        tests.clone(),
                        val,
                        Value::string(full_name),
                        module.clone(),
                        source_lines.clone(),
                        globs.clone(),
                        seen.clone(),
                    ],
                )?;
            }
        }

        // Look for tests in a module's `__test__` dictionary.
        let dunder_test = getattr_opt(interp, &obj, "__test__")?;
        if let Some(dt_dict) = dunder_test
            && !dt_dict.is_none()
        {
            let items_val = method(interp, &dt_dict, "items", &[])?;
            let items = interp.collect_iterable(&items_val)?;
            let str_cls = primitive_type("str")?;
            for pair in items {
                let kv = interp.collect_iterable(&pair)?;
                let valname = kv[0].clone();
                let val = kv[1].clone();
                if !isinstance(interp, &valname, &str_cls)? {
                    let ty = type_of(&valname);
                    let ty_repr = repr_of(interp, &ty)?;
                    return Err(value_error(format!(
                        "DocTestFinder.find: __test__ keys must be strings: {ty_repr}"
                    )));
                }
                let ok_val = method_truthy(
                    interp,
                    &inspect_mod,
                    "isroutine",
                    std::slice::from_ref(&val),
                )? || method_truthy(
                    interp,
                    &inspect_mod,
                    "isclass",
                    std::slice::from_ref(&val),
                )? || method_truthy(
                    interp,
                    &inspect_mod,
                    "ismodule",
                    std::slice::from_ref(&val),
                )? || isinstance(interp, &val, &str_cls)?;
                if !ok_val {
                    let ty = type_of(&val);
                    let ty_repr = repr_of(interp, &ty)?;
                    return Err(value_error(format!(
                        "DocTestFinder.find: __test__ values must be strings, functions, methods, classes, or modules: {ty_repr}"
                    )));
                }
                let vn_s = str_of(interp, &valname)?;
                let full_name = format!("{name_s}.__test__.{vn_s}");
                method(
                    interp,
                    self_val,
                    "_find",
                    &[
                        tests.clone(),
                        val,
                        Value::string(full_name),
                        module.clone(),
                        source_lines.clone(),
                        globs.clone(),
                        seen.clone(),
                    ],
                )?;
            }
        }
    }

    // Look for tests in a class's contained objects.
    let is_cls = method_truthy(interp, &inspect_mod, "isclass", std::slice::from_ref(&obj))?;
    if is_cls {
        let obj_dict = interp.get_attr(&obj, "__dict__")?;
        let items_val = method(interp, &obj_dict, "items", &[])?;
        let items = interp.collect_iterable(&items_val)?;
        let sm_cls = builtin_attr(interp, "staticmethod")?;
        let cm_cls = builtin_attr(interp, "classmethod")?;
        let sm_cm_tup = Value::tuple(vec![sm_cls, cm_cls]);
        let prop_cls = builtin_attr(interp, "property")?;

        for pair in items {
            let kv = interp.collect_iterable(&pair)?;
            let valname_s = str_of(interp, &kv[0])?;
            let mut val = kv[1].clone();
            if isinstance(interp, &val, &sm_cm_tup)? {
                val = interp.get_attr(&val, "__func__")?;
            }
            let ok =
                method_truthy(
                    interp,
                    &inspect_mod,
                    "isroutine",
                    std::slice::from_ref(&val),
                )? || method_truthy(interp, &inspect_mod, "isclass", std::slice::from_ref(&val))?
                    || isinstance(interp, &val, &prop_cls)?;
            if ok
                && method_truthy(
                    interp,
                    self_val,
                    "_from_module",
                    &[module.clone(), val.clone()],
                )?
            {
                let full_name = format!("{name_s}.{valname_s}");
                method(
                    interp,
                    self_val,
                    "_find",
                    &[
                        tests.clone(),
                        val,
                        Value::string(full_name),
                        module.clone(),
                        source_lines.clone(),
                        globs.clone(),
                        seen.clone(),
                    ],
                )?;
            }
        }
    }

    Ok(Value::none())
}

pub(super) fn finder_get_test(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: Value,
    name: Value,
    module: Value,
    globs: Value,
    source_lines: Value,
) -> Result<Value> {
    let str_cls = primitive_type("str")?;
    let docstring = if isinstance(interp, &obj, &str_cls)? {
        expect_str(interp, &obj)?
    } else {
        match try_catch(interp, |interp| interp.get_attr(&obj, "__doc__"))? {
            Ok(doc_val) => {
                if doc_val.is_none() {
                    String::new()
                } else if isinstance(interp, &doc_val, &str_cls)? {
                    expect_str(interp, &doc_val)?
                } else {
                    str_of(interp, &doc_val)?
                }
            }
            Err(caught) => {
                if caught.is_builtin("TypeError") || caught.is_builtin("AttributeError") {
                    caught.leave();
                    String::new()
                } else {
                    return Err(caught.reraise());
                }
            }
        }
    };

    let lineno = method(interp, self_val, "_find_lineno", &[obj, source_lines])?;

    let exclude_empty = getattr_truthy(interp, self_val, "_exclude_empty")?;
    if exclude_empty && docstring.is_empty() {
        return Ok(Value::none());
    }

    let filename = if module.is_none() {
        Value::none()
    } else {
        let mut fname = getattr_opt(interp, &module, "__file__")?.unwrap_or_else(Value::none);
        if !truthy(interp, &fname)? {
            fname = interp.get_attr(&module, "__name__")?;
        }
        let mut fname_s = expect_str(interp, &fname)?;
        if fname_s.ends_with(".pyc") {
            fname_s.pop();
        }
        Value::string(fname_s)
    };

    let parser = interp.get_attr(self_val, "_parser")?;
    method(
        interp,
        &parser,
        "get_doctest",
        &[Value::string(docstring), globs, name, filename, lineno],
    )
}

pub(super) fn finder_find_lineno(
    interp: &mut Interpreter,
    mut obj: Value,
    source_lines: Value,
) -> Result<Value> {
    let inspect_mod = interp.load_module("inspect")?;
    let re_mod = interp.load_module("re")?;
    let mut lineno: Option<i64> = None;
    let docstring = getattr_opt(interp, &obj, "__doc__")?.unwrap_or_else(Value::none);

    if method_truthy(interp, &inspect_mod, "ismodule", std::slice::from_ref(&obj))?
        && !docstring.is_none()
    {
        lineno = Some(0);
    }

    if method_truthy(interp, &inspect_mod, "isclass", std::slice::from_ref(&obj))?
        && !docstring.is_none()
    {
        if source_lines.is_none() {
            return Ok(Value::none());
        }
        let cls_name = getattr_opt(interp, &obj, "__name__")?
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "-".to_string());
        let escaped = method(interp, &re_mod, "escape", &[Value::string(cls_name)])?;
        let escaped_s = expect_str(interp, &escaped)?;
        let pat = method(
            interp,
            &re_mod,
            "compile",
            &[Value::string(format!(r"^\s*class\s*{escaped_s}\b"))],
        )?;
        let lines = interp.collect_iterable(&source_lines)?;
        for (i, line) in lines.iter().enumerate() {
            let m = method(interp, &pat, "match", std::slice::from_ref(line))?;
            if truthy(interp, &m)? {
                lineno = Some(i as i64);
                break;
            }
        }
    }

    if method_truthy(interp, &inspect_mod, "ismethod", std::slice::from_ref(&obj))? {
        obj = interp.get_attr(&obj, "__func__")?;
    }
    let prop_cls = builtin_attr(interp, "property")?;
    if isinstance(interp, &obj, &prop_cls)? {
        obj = interp.get_attr(&obj, "fget")?;
    }
    if method_truthy(
        interp,
        &inspect_mod,
        "isfunction",
        std::slice::from_ref(&obj),
    )? {
        let obj_doc = getattr_opt(interp, &obj, "__doc__")?.unwrap_or_else(Value::none);
        if truthy(interp, &obj_doc)? {
            let unwrapped = method(interp, &inspect_mod, "unwrap", std::slice::from_ref(&obj))?;
            obj = interp.get_attr(&unwrapped, "__code__")?;
        }
    }
    if method_truthy(
        interp,
        &inspect_mod,
        "istraceback",
        std::slice::from_ref(&obj),
    )? {
        obj = interp.get_attr(&obj, "tb_frame")?;
    }
    if method_truthy(interp, &inspect_mod, "isframe", std::slice::from_ref(&obj))? {
        obj = interp.get_attr(&obj, "f_code")?;
    }
    if method_truthy(interp, &inspect_mod, "iscode", std::slice::from_ref(&obj))? {
        let first = getattr_int(interp, &obj, "co_firstlineno")?;
        lineno = Some(first - 1);
    }

    if let Some(start_lno) = lineno {
        if source_lines.is_none() {
            return Ok(Value::int(start_lno + 1));
        }
        let pat = method(
            interp,
            &re_mod,
            "compile",
            &[Value::string(r#"(^|.*:)\s*\w*("|')"#)],
        )?;
        let lines = interp.collect_iterable(&source_lines)?;
        let start_idx = start_lno.max(0) as usize;
        for (idx, line) in lines.iter().enumerate().skip(start_idx) {
            let m = method(interp, &pat, "match", std::slice::from_ref(line))?;
            if truthy(interp, &m)? {
                return Ok(Value::int(idx as i64));
            }
        }
    }

    Ok(Value::none())
}
