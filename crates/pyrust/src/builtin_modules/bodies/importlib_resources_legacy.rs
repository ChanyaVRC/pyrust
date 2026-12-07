// `importlib.resources._legacy` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/resources/_legacy.py` (issue #3975).
//
// Re-exports the exact legacy functions from `importlib.resources`
// (`open_binary`, `read_binary`, `open_text`, `read_text`, `contents`,
// `is_resource`, `path`), `Resource = str`, `Package = Union[ModuleType, str]`,
// `deprecated`, and `normalize_path`.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, primitive_class_by_name, render_value_repr,
};
use crate::value::{PyModule, Value};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_args_kwargs(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &IndexMap<String, Value>,
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some(k.clone()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

struct DeprecatedWrapperState {
    func: Value,
}

pyrust_core::gil_local! {
    static DEPRECATED_WRAPPER_CLS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let functools_mod = interp.load_module("functools")?;
    let os_mod = interp.load_module("os")?;
    let pathlib_mod = interp.load_module("pathlib")?;
    let types_mod = interp.load_module("types")?;
    let warnings_mod = interp.load_module("warnings")?;

    let typing_mod = interp.load_module("typing")?;
    let union_val = interp.get_attr(&typing_mod, "Union")?;
    let iterable_val = interp.get_attr(&typing_mod, "Iterable")?;
    let ctx_mgr_val = interp.get_attr(&typing_mod, "ContextManager")?;
    let binary_io = interp.get_attr(&typing_mod, "BinaryIO")?;
    let text_io = interp.get_attr(&typing_mod, "TextIO")?;
    let any_val = interp.get_attr(&typing_mod, "Any")?;

    let common_mod = interp.load_module("importlib.resources._common")?;
    let res_mod = interp.load_module("importlib.resources")?;

    let module_type = interp.get_attr(&types_mod, "ModuleType")?;
    let str_cls = primitive_class_by_name("str")
        .map(Value::py_class)
        .unwrap_or_else(|| Value::builtin_function("str"));
    let op_mod = interp.load_module("operator")?;
    let getitem = interp.get_attr(&op_mod, "getitem")?;
    let package_type = call_pos(
        interp,
        getitem,
        &[
            union_val.clone(),
            Value::tuple(vec![module_type, str_cls.clone()]),
        ],
    )?;

    let legacy_names = [
        "open_binary",
        "read_binary",
        "open_text",
        "read_text",
        "contents",
        "is_resource",
        "path",
    ];
    let mut legacy_vals = Vec::with_capacity(legacy_names.len());
    for name in legacy_names {
        legacy_vals.push((name, interp.get_attr(&res_mod, name)?));
    }

    let mut m = module.borrow_mut();
    m.insert_attr("functools".to_string(), functools_mod);
    m.insert_attr("os".to_string(), os_mod);
    m.insert_attr("pathlib".to_string(), pathlib_mod);
    m.insert_attr("types".to_string(), types_mod);
    m.insert_attr("warnings".to_string(), warnings_mod);
    m.insert_attr("Union".to_string(), union_val);
    m.insert_attr("Iterable".to_string(), iterable_val);
    m.insert_attr("ContextManager".to_string(), ctx_mgr_val);
    m.insert_attr("BinaryIO".to_string(), binary_io);
    m.insert_attr("TextIO".to_string(), text_io);
    m.insert_attr("Any".to_string(), any_val);
    m.insert_attr("_common".to_string(), common_mod);
    m.insert_attr("Package".to_string(), package_type);
    m.insert_attr("Resource".to_string(), str_cls);
    for (name, val) in legacy_vals {
        m.insert_attr(name.to_string(), val);
    }

    let dep_cls = m.attrs.shift_remove("_DeprecatedWrapper");
    DEPRECATED_WRAPPER_CLS.with(|s| *s.borrow_mut() = dep_cls);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.resources"),
    }

    #[native_state(DeprecatedWrapperState)]
    class _DeprecatedWrapper {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, func: PyValue) -> Result<Value> {
            set_state(self_val.0, DeprecatedWrapperState { func: func.0.clone() })?;
            if let Ok(n) = _interp.get_attr(&func.0, "__name__") {
                let _ = _interp.assign_attr(self_val.0.clone(), "__name__", n);
            }
            if let Ok(d) = _interp.get_attr(&func.0, "__doc__") {
                let _ = _interp.assign_attr(self_val.0.clone(), "__doc__", d);
            }
            _interp.assign_attr(self_val.0.clone(), "__wrapped__", func.0)?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: Vec<Value>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let func = with_state(self_val.0, |st| Ok(st.func.clone()))?;
            let fname = _interp
                .get_attr(&func, "__name__")
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "function".to_string());
            let warnings_mod = _interp.load_module("warnings")?;
            let warn_fn = _interp.get_attr(&warnings_mod, "warn")?;
            let dep_warn = crate::interpreter::lookup_exc_class("DeprecationWarning")
                .map(Value::py_class)
                .unwrap_or_else(Value::none);
            let msg = format!(
                "{fname} is deprecated. Use files() instead. \
                 Refer to https://importlib-resources.readthedocs.io\
                 /en/latest/using.html#migrating-from-legacy for migration advice."
            );
            let _ = _interp.call_function_expanded(
                warn_fn,
                &[
                    ExpandedCallArg { name: None, value: Value::string(msg) },
                    ExpandedCallArg { name: None, value: dep_warn },
                    ExpandedCallArg {
                        name: Some("stacklevel".to_string()),
                        value: Value::int(2),
                    },
                ],
            );
            call_args_kwargs(_interp, func, &args, &kwargs)
        }
    }

    fn deprecated(func: PyValue) -> Result<Value> {
        let _ = _interp.load_module("importlib.resources._legacy")?;
        let cls = DEPRECATED_WRAPPER_CLS
            .with(|s| s.borrow().clone())
            .ok_or_else(|| PyError::runtime("importlib.resources._legacy not initialized".to_string()))?;
        call_pos(_interp, cls, &[func.0])
    }

    fn normalize_path(path: PyValue) -> Result<Value> {
        let str_val = call_pos(_interp, Value::builtin_function("str"), std::slice::from_ref(&path.0))?;
        let str_path = str_val.as_str().unwrap_or_default().to_string();
        let os_path = _interp.load_module("os.path")?;
        let split_fn = _interp.get_attr(&os_path, "split")?;
        let pair = call_pos(_interp, split_fn, &[Value::string(&str_path)])?;
        let elems = _interp.collect_iterable(&pair)?;
        let parent = elems.first().and_then(|v| v.as_str()).unwrap_or("");
        let file_name = elems.get(1).cloned().unwrap_or_else(|| Value::string(""));
        if !parent.is_empty() {
            let r = render_value_repr(_interp, &path.0)?;
            return Err(PyError::named("ValueError", format!("{r} must be only a file name")));
        }
        Ok(file_name)
    }
}
