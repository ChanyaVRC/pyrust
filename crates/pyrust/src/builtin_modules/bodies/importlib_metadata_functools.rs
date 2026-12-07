// `importlib.metadata._functools` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/metadata/_functools.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue, PyValueRef};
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

struct MethodCacheState {
    method: Value,
    cache_wrapper: Value,
}

struct BoundMethodCacheState {
    method: Value,
    cache_wrapper: Value,
    instance: Value,
}

struct PassNoneState {
    func: Value,
}

pyrust_core::gil_local! {
    static METHOD_CACHE_CLS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static BOUND_METHOD_CACHE_CLS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static PASS_NONE_CLS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let types_mod = interp.load_module("types")?;
    let functools_mod = interp.load_module("functools")?;

    let mut m = module.borrow_mut();
    m.insert_attr("types".to_string(), types_mod);
    m.insert_attr("functools".to_string(), functools_mod);

    let mc = m.attrs.shift_remove("_MethodCacheDescriptor");
    let bmc = m.attrs.shift_remove("_BoundMethodCache");
    let pn = m.attrs.shift_remove("_PassNoneWrapper");
    METHOD_CACHE_CLS.with(|s| *s.borrow_mut() = mc);
    BOUND_METHOD_CACHE_CLS.with(|s| *s.borrow_mut() = bmc);
    PASS_NONE_CLS.with(|s| *s.borrow_mut() = pn);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.metadata"),
    }

    #[native_state(BoundMethodCacheState)]
    class _BoundMethodCache {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            method: PyValue,
            cache_wrapper: PyValue,
            instance: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                BoundMethodCacheState {
                    method: method.0,
                    cache_wrapper: cache_wrapper.0,
                    instance: instance.0,
                },
            )?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: Vec<Value>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let (method, cache_wrapper, instance) = with_state(self_val.0, |st| {
                Ok((
                    st.method.clone(),
                    st.cache_wrapper.clone(),
                    st.instance.clone(),
                ))
            })?;
            let types_mod = _interp.load_module("types")?;
            let method_type = _interp.get_attr(&types_mod, "MethodType")?;
            let bound = call_pos(_interp, method_type, &[method.clone(), instance.clone()])?;
            let cached = call_pos(_interp, cache_wrapper, &[bound])?;
            if let Ok(name_val) = _interp.get_attr(&method, "__name__")
                && let Some(name) = name_val.as_str()
            {
                let _ = _interp.assign_attr(instance, name, cached.clone());
            }
            call_args_kwargs(_interp, cached, &args, &kwargs)
        }

        fn cache_clear(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }
    }

    #[native_state(MethodCacheState)]
    class _MethodCacheDescriptor {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            method: PyValue,
            cache_wrapper: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                MethodCacheState {
                    method: method.0,
                    cache_wrapper: cache_wrapper.0,
                },
            )?;
            Ok(Value::none())
        }

        fn __get__(
            #[positional_only] self_val: PyValueRef<'_>,
            instance: PyValue,
            #[default(OptionalArg::Omitted)] _owner: OptValueRef<'_>,
        ) -> Result<Value> {
            if instance.0.is_none() {
                return Ok(self_val.0.clone());
            }
            let (method, cache_wrapper) = with_state(self_val.0, |st| {
                Ok((st.method.clone(), st.cache_wrapper.clone()))
            })?;
            let bmc_cls = BOUND_METHOD_CACHE_CLS
                .with(|s| s.borrow().clone())
                .ok_or_else(|| PyError::runtime("importlib.metadata._functools not initialized".to_string()))?;
            call_pos(_interp, bmc_cls, &[method, cache_wrapper, instance.0])
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            instance: PyValue,
            #[varargs] args: Vec<Value>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let (method, cache_wrapper) = with_state(self_val.0, |st| {
                Ok((st.method.clone(), st.cache_wrapper.clone()))
            })?;
            let types_mod = _interp.load_module("types")?;
            let method_type = _interp.get_attr(&types_mod, "MethodType")?;
            let bound = call_pos(_interp, method_type, &[method.clone(), instance.0.clone()])?;
            let cached = call_pos(_interp, cache_wrapper, &[bound])?;
            if let Ok(name_val) = _interp.get_attr(&method, "__name__")
                && let Some(name) = name_val.as_str()
            {
                let _ = _interp.assign_attr(instance.0, name, cached.clone());
            }
            call_args_kwargs(_interp, cached, &args, &kwargs)
        }

        fn cache_clear(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }
    }

    #[native_state(PassNoneState)]
    class _PassNoneWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            func: PyValue,
        ) -> Result<Value> {
            set_state(self_val.0, PassNoneState { func: func.0.clone() })?;
            if let Ok(name) = _interp.get_attr(&func.0, "__name__") {
                let _ = _interp.assign_attr(self_val.0.clone(), "__name__", name);
            }
            if let Ok(doc) = _interp.get_attr(&func.0, "__doc__") {
                let _ = _interp.assign_attr(self_val.0.clone(), "__doc__", doc);
            }
            _interp.assign_attr(self_val.0.clone(), "__wrapped__", func.0)?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            param: PyValue,
            #[varargs] args: Vec<Value>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            if param.0.is_none() {
                return Ok(Value::none());
            }
            let func = with_state(self_val.0, |st| Ok(st.func.clone()))?;
            let mut full_pos = Vec::with_capacity(1 + args.len());
            full_pos.push(param.0);
            full_pos.extend(args);
            call_args_kwargs(_interp, func, &full_pos, &kwargs)
        }
    }

    fn method_cache(
        method: PyValue,
        #[default(OptionalArg::Omitted)] cache_wrapper: OptValueRef<'_>,
    ) -> Result<Value> {
        let _ = _interp.load_module("importlib.metadata._functools")?;
        let cw = match cache_wrapper.as_value() {
            Some(v) if !v.is_none() => v.clone(),
            _ => {
                let functools_mod = _interp.load_module("functools")?;
                let lru = _interp.get_attr(&functools_mod, "lru_cache")?;
                call_pos(_interp, lru, &[])?
            }
        };
        let mc_cls = METHOD_CACHE_CLS
            .with(|s| s.borrow().clone())
            .ok_or_else(|| PyError::runtime("importlib.metadata._functools not initialized".to_string()))?;
        call_pos(_interp, mc_cls, &[method.0, cw])
    }

    fn pass_none(func: PyValue) -> Result<Value> {
        let _ = _interp.load_module("importlib.metadata._functools")?;
        let pn_cls = PASS_NONE_CLS
            .with(|s| s.borrow().clone())
            .ok_or_else(|| PyError::runtime("importlib.metadata._functools not initialized".to_string()))?;
        call_pos(_interp, pn_cls, &[func.0])
    }
}
