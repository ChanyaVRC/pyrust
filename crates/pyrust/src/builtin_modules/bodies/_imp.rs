// `_imp` internal module — 100% native-Rust Python 3.12 import machinery
// primitives (issue #3250).
//
// Exposes `is_builtin`, `is_frozen`, `is_frozen_package`, `create_builtin`,
// `exec_builtin`, `extension_suffixes`, `acquire_lock`, `release_lock`,
// `lock_held`, `source_hash`, `_frozen_module_names`, and
// `check_hash_based_pycs`.
//
// Reference: <https://docs.python.org/3.12/library/importlib.html>

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBool, PyBytesLike, PyIndex, PyStr, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    module.borrow_mut().insert_attr(
        "check_hash_based_pycs".to_string(),
        Value::string(&interp.cold.runtime_config.check_hash_based_pycs),
    );
    Ok(())
}

#[cfg(not(feature = "capi"))]
fn dynamic_unsupported(interp: &mut Interpreter, name: Value, path: Value) -> PyError {
    let repr = match crate::builtin_modules::importlib_util::repr_of(interp, &name) {
        Ok(repr) => repr,
        Err(error) => return error,
    };
    let message = crate::builtin_modules::capi_rt::loader::refusal(&repr, path.as_str());
    let path = (!path.is_none()).then_some(path);
    crate::builtin_modules::importlib_machinery::import_error(interp, message, Some(name), path)
}

#[cfg(feature = "capi")]
use crate::builtin_modules::capi_rt::module::{
    create_dynamic as load_dynamic, exec_dynamic as run_dynamic,
};

#[cfg(not(feature = "capi"))]
fn load_dynamic(interp: &mut Interpreter, spec: &Value) -> Result<Value> {
    let name = interp.get_attr(spec, "name")?;
    let path = interp.get_attr(spec, "origin")?;
    Err(dynamic_unsupported(interp, name, path))
}

#[cfg(not(feature = "capi"))]
fn run_dynamic(interp: &mut Interpreter, module: &Value) -> Result<Value> {
    let name = interp.get_attr(module, "__name__")?;
    let path = interp
        .get_attr(module, "__file__")
        .unwrap_or_else(|_| Value::none());
    Err(dynamic_unsupported(interp, name, path))
}

// Thread-local justification:
// (a) Why `thread_local!`: PyRust interpreters run on a single thread; tracking
//     re-entrant `_imp.acquire_lock()` / `_imp.release_lock()` depth per thread
//     matches CPython's per-thread import lock ownership check without needing
//     global mutex state.
// (b) Multi-interpreter / multi-threaded impact: Each OS thread has an
//     independent lock depth starting at 0.
thread_local! {
    static IMPORT_LOCK_DEPTH: Cell<usize> = const { Cell::new(0) };
}

pyrust_module! {
    constants {
        "check_hash_based_pycs" => Value::string("default"),
    }

    fn is_builtin(#[positional_only] name: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        let s: &str = &name;
        let code = if matches!(s, "sys" | "builtins") {
            -1
        } else if crate::builtin_modules::is_builtin_module(s) {
            1
        } else {
            0
        };
        Ok(Value::int(code))
    }

    fn is_frozen(#[positional_only] _name: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        Ok(Value::bool_(false))
    }

    fn is_frozen_package(#[positional_only] _name: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        Ok(Value::bool_(false))
    }

    fn _frozen_module_names() -> Result<Value> {
        let _ = _interp;
        Ok(Value::list(Vec::new()))
    }

    fn find_frozen(
        #[positional_only] _name: PyStr<'_>,
        #[keyword_only]
        #[default(false.into())]
        withdata: PyBool,
    ) -> Result<Value> {
        let _ = (_interp, withdata);
        Ok(Value::none())
    }

    fn get_frozen_object(
        #[positional_only] name: PyStr<'_>,
        #[positional_only]
        #[default(OptionalArg::Omitted)]
        data: OptValueRef<'_>,
    ) -> Result<Value> {
        if let Some(d) = data.as_value()
            && !d.is_none()
        {
            let marshal_mod = _interp.load_module("marshal")?;
            let loads = _interp.get_attr(&marshal_mod, "loads")?;
            return _interp.call_function_expanded(
                loads,
                &[ExpandedCallArg {
                    name: None,
                    value: d.clone(),
                }],
            );
        }
        let mod_name: &str = &name;
        let msg = format!("No such frozen object named '{mod_name}'");
        if let Some(import_err_cls) = crate::interpreter::lookup_exc_class("ImportError") {
            let exc = _interp.call_function_expanded(
                Value::py_class(import_err_cls),
                &[
                    ExpandedCallArg {
                        name: None,
                        value: Value::string(&msg),
                    },
                    ExpandedCallArg {
                        name: Some("name".to_string()),
                        value: Value::string(mod_name),
                    },
                ],
            )?;
            return Err(PyError::raised(exc));
        }
        Err(PyError::named("ImportError", msg))
    }

    fn init_frozen(#[positional_only] _name: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        Ok(Value::none())
    }

    fn create_builtin(#[positional_only] spec: PyValueRef<'_>) -> Result<Value> {
        let name_val = _interp.get_attr(spec.0, "name")?;
        let Some(name_str) = name_val.as_str() else {
            return Err(PyError::named("TypeError", "spec.name must be a str"));
        };
        if !crate::builtin_modules::is_builtin_module(name_str) {
            return Ok(Value::none());
        }
        _interp.load_module(name_str)
    }

    fn exec_builtin(#[positional_only] mod_val: PyValueRef<'_>) -> Result<Value> {
        let _ = _interp;
        if !matches!(mod_val.0.kind(), ValueKind::PyModule(_)) {
            return Err(PyError::named("TypeError", "expected a module object"));
        }
        Ok(Value::int(0))
    }

    /// Create an extension module from `spec` (`ImportError` unless built
    /// with the `capi` feature, see `capi_rt::loader`).
    fn create_dynamic(
        #[positional_only] spec: PyValueRef<'_>,
        #[positional_only]
        #[default(OptionalArg::Omitted)]
        file: OptValueRef<'_>,
    ) -> Result<Value> {
        let _ = file;
        load_dynamic(_interp, spec.0)
    }

    /// Execute an extension module created by `create_dynamic`.
    fn exec_dynamic(#[positional_only] mod_val: PyValueRef<'_>) -> Result<Value> {
        run_dynamic(_interp, mod_val.0)
    }

    /// Number of live C-API proxies (test hook for leak checks).
    #[cfg(feature = "capi")]
    fn _capi_live_proxies() -> Result<Value> {
        let _ = _interp;
        Ok(Value::int(
            crate::builtin_modules::capi_rt::bridge::live_proxies() as i64,
        ))
    }

    /// A C function (`PyMethodDef`) bound to its module; see `capi_rt::module`.
    #[cfg(feature = "capi")]
    #[native_state(crate::builtin_modules::capi_rt::module::CapiMethod)]
    class _CapiMethod {
        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: indexmap::IndexMap<String, Value>,
        ) -> Result<Value> {
            let method = with_state(self_val.0, |st| Ok(st.clone()))?;
            method.call(_interp, args, kwargs)
        }

        /// What a heap type declares binds the instance it is read from.
        fn __get__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] instance: PyValueRef<'_>,
            #[positional_only]
            #[default(OptionalArg::Omitted)]
            owner: OptValueRef<'_>,
        ) -> Result<Value> {
            let _ = owner;
            let method = with_state(self_val.0, |st| Ok(st.clone()))?;
            method.bind(_interp, self_val.0, instance.0)
        }
    }

    /// A `PyGetSetDef` of a `PyType_FromSpec` type; see `capi_rt::heap`.
    #[cfg(feature = "capi")]
    #[native_state(crate::builtin_modules::capi_rt::heap::CapiGetSet)]
    class _CapiGetSet {
        fn __get__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] instance: PyValueRef<'_>,
            #[positional_only]
            #[default(OptionalArg::Omitted)]
            owner: OptValueRef<'_>,
        ) -> Result<Value> {
            let _ = owner;
            let getset = with_state(self_val.0, |st| Ok(st.clone()))?;
            getset.get(_interp, self_val.0, instance.0)
        }

        fn __set__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] instance: PyValueRef<'_>,
            #[positional_only] value: PyValueRef<'_>,
        ) -> Result<Value> {
            let getset = with_state(self_val.0, |st| Ok(st.clone()))?;
            getset.set(_interp, instance.0, Some(value.0))
        }

        fn __delete__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] instance: PyValueRef<'_>,
        ) -> Result<Value> {
            let getset = with_state(self_val.0, |st| Ok(st.clone()))?;
            getset.set(_interp, instance.0, None)
        }
    }

    fn extension_suffixes() -> Result<Value> {
        let _ = _interp;
        #[cfg(windows)]
        let suffixes = vec![Value::string(".pyd")];
        #[cfg(not(windows))]
        let suffixes = vec![Value::string(".so")];
        Ok(Value::list(suffixes))
    }

    fn acquire_lock() -> Result<Value> {
        let _ = _interp;
        IMPORT_LOCK_DEPTH.with(|d| d.set(d.get().saturating_add(1)));
        Ok(Value::none())
    }

    fn release_lock() -> Result<Value> {
        let _ = _interp;
        let held = IMPORT_LOCK_DEPTH.with(|d| {
            let cur = d.get();
            if cur == 0 {
                false
            } else {
                d.set(cur - 1);
                true
            }
        });
        if !held {
            return Err(PyError::named(
                "RuntimeError",
                "not holding the import lock",
            ));
        }
        Ok(Value::none())
    }

    fn lock_held() -> Result<Value> {
        let _ = _interp;
        let held = IMPORT_LOCK_DEPTH.with(|d| d.get() > 0);
        Ok(Value::bool_(held))
    }

    /// Return the SipHash-1-3 of `source` keyed with `key` (PEP 552), as
    /// 8 little-endian bytes.
    fn source_hash(key: PyIndex, source: PyBytesLike<'_>) -> Result<Value> {
        let _ = _interp;
        let k = key.expect_i64(FN_NAME, "key")? as u64;
        let digest = crate::builtin_modules::py_compile::siphash13(k, source.as_bytes());
        Ok(Value::bytes(digest.to_le_bytes().to_vec()))
    }

    /// Override the multi-interpreter extension check.  CPython 3.12 only
    /// allows this from a subinterpreter, and this runtime only has the main
    /// interpreter, so it always raises (`importlib.util`'s
    /// `_incompatible_extension_module_restrictions` therefore does too).
    fn _override_multi_interp_extensions_check(
        #[positional_only] override_: PyIndex,
    ) -> Result<Value> {
        let _ = _interp;
        override_.expect_i64(FN_NAME, "override")?;
        Err(PyError::named(
            "RuntimeError",
            "_imp._override_multi_interp_extensions_check() cannot be used in the main interpreter",
        ))
    }
}
