// `unittest.mock` module — 100% native Rust port of CPython 3.12.3's
// `Lib/unittest/mock.py` (issues #3222, #3705).
//
// Implements the full mocking and patching library (`NonCallableMock`,
// `Mock`, `NonCallableMagicMock`, `MagicMock`, `AsyncMock`, `PropertyMock`,
// `patch` / `patch.object` / `patch.dict` / `patch.multiple` /
// `patch.stopall`, `create_autospec`, `mock_open`, `seal`, `call`, `ANY`,
// `DEFAULT`, `sentinel`, `FILTER_DIR`, `InvalidSpecError`) with the same class
// hierarchy as CPython, so Python subclasses and code that inspects the
// private `_mock_*` bookkeeping keep working.  Per-interpreter state (the
// module's classes, `sentinel`, `_patch._active_patches`) lives in
// `gil_local!`; there is no Python-source injection.
//
// Reference: CPython 3.12.3 `Lib/unittest/mock.py`

#[path = "unittest_mock/async_mock.rs"]
mod async_mock;
#[path = "unittest_mock/autospec.rs"]
mod autospec;
#[path = "unittest_mock/call.rs"]
mod call;
#[path = "unittest_mock/docs.rs"]
mod docs;
#[path = "unittest_mock/functions.rs"]
mod functions;
#[path = "unittest_mock/helpers.rs"]
mod helpers;
#[path = "unittest_mock/magic.rs"]
mod magic;
#[path = "unittest_mock/mock.rs"]
mod mock;
#[path = "unittest_mock/mock_open.rs"]
mod mock_open;
#[path = "unittest_mock/patch.rs"]
mod patch;
#[path = "unittest_mock/sentinels.rs"]
mod sentinels;
#[path = "unittest_mock/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

use self::support::ClassRc;

/// The public names of CPython 3.12.3's `unittest.mock.__all__`.
const ALL: &[&str] = &[
    "Mock",
    "MagicMock",
    "patch",
    "sentinel",
    "DEFAULT",
    "ANY",
    "call",
    "create_autospec",
    "AsyncMock",
    "FILTER_DIR",
    "NonCallableMock",
    "NonCallableMagicMock",
    "mock_open",
    "PropertyMock",
    "seal",
];

/// Return the CPython-compatible docstring for a native `unittest.mock`
/// callable.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    let value = module.borrow().get_attr_value(name);
    match value.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(cls)) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!(
            "unittest.mock: {name} is not a class"
        ))),
    }
}

fn set_doc(cls: &ClassRc, doc: Option<&str>) {
    let mut c = cls.borrow_mut();
    c.attrs.insert(
        "__doc__".to_string(),
        doc.map(Value::string).unwrap_or_else(Value::none),
    );
    c.bump_mutation_version();
}

fn set_class_attr(cls: &ClassRc, name: &str, value: Value) {
    let mut c = cls.borrow_mut();
    c.attrs.insert(name.to_string(), value);
    c.bump_mutation_version();
}

fn rename_class(cls: &ClassRc, name: &str, module: Option<&str>) {
    let mut c = cls.borrow_mut();
    c.name = name.to_string();
    c.qualname = name.to_string();
    if let Some(module) = module {
        c.attrs
            .insert("__module__".to_string(), Value::string(module));
    }
    c.bump_mutation_version();
}

/// Build the module singletons, wire class metadata, install the
/// per-interpreter state and finish the public namespace.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // Dependencies CPython's `mock.py` imports at module level.
    let threading = interp.load_module("threading")?;
    let rlock = interp.get_attr(&threading, "RLock")?;
    let asyncio = interp.load_module("asyncio")?;
    let iscoroutinefunction = interp.get_attr(&asyncio, "iscoroutinefunction")?;
    let types = interp.load_module("types")?;
    let function_type = interp.get_attr(&types, "FunctionType")?;
    let method_type = interp.get_attr(&types, "MethodType")?;
    let code_type = interp.get_attr(&types, "CodeType")?;
    let module_type = interp.get_attr(&types, "ModuleType")?;
    let util = interp.load_module("unittest.util")?;
    let safe_repr = interp.get_attr(&util, "safe_repr")?;

    let take = |name: &str| -> Result<ClassRc> {
        let cls = class_of(module, name)?;
        module.borrow_mut().remove_attr(name);
        Ok(cls)
    };
    let function_cls = take("_MockFunction")?;
    let method_cls = take("_MockMethod")?;
    let decoration_helper_cls = take("_DecorationHelper")?;
    // `function.__module__` stays the per-instance property.
    rename_class(&function_cls, "function", None);
    rename_class(&method_cls, "method", None);
    rename_class(
        &decoration_helper_cls,
        "_GeneratorContextManager",
        Some("contextlib"),
    );

    let get = |name: &str| class_of(module, name);
    let base = get("Base")?;
    let non_callable_mock = get("NonCallableMock")?;
    let callable_mixin = get("CallableMixin")?;
    let mock_cls = get("Mock")?;
    let magic_mixin = get("MagicMixin")?;
    let non_callable_magic_mock = get("NonCallableMagicMock")?;
    let async_magic_mixin = get("AsyncMagicMixin")?;
    let magic_mock = get("MagicMock")?;
    let magic_proxy = get("MagicProxy")?;
    let async_mock_mixin = get("AsyncMockMixin")?;
    let async_mock = get("AsyncMock")?;
    let property_mock = get("PropertyMock")?;
    let call_cls = get("_Call")?;
    let call_list_cls = get("_CallList")?;
    let any_comparer_cls = get("_AnyComparer")?;
    let any_cls = get("_ANY")?;
    let sentinel_object_cls = get("_SentinelObject")?;
    let sentinel_cls = get("_Sentinel")?;
    let spec_state_cls = get("_SpecState")?;
    let mock_iter_cls = get("_MockIter")?;
    let async_iterator_cls = get("_AsyncIterator")?;
    let patch_cls = get("_patch")?;
    let patch_dict_cls = get("_patch_dict")?;
    let invalid_spec_error = get("InvalidSpecError")?;

    // Class docstrings.
    for (cls, doc) in [
        (&base, docs::DOC_BASE),
        (&non_callable_mock, docs::DOC_NONCALLABLEMOCK),
        (&callable_mixin, docs::DOC_CALLABLEMIXIN),
        (&mock_cls, docs::DOC_MOCK),
        (&magic_mixin, docs::DOC_MAGICMIXIN),
        (&non_callable_magic_mock, docs::DOC_NONCALLABLEMAGICMOCK),
        (&async_magic_mixin, docs::DOC_ASYNCMAGICMIXIN),
        (&magic_mock, docs::DOC_MAGICMOCK),
        (&magic_proxy, docs::DOC_MAGICPROXY),
        (&async_mock_mixin, docs::DOC_ASYNCMOCKMIXIN),
        (&async_mock, docs::DOC_ASYNCMOCK),
        (&property_mock, docs::DOC_PROPERTYMOCK),
        (&patch_cls, docs::DOC_PATCH),
        (&patch_dict_cls, docs::DOC_PATCH_DICT),
        (&call_cls, docs::DOC_CALL),
        (&call_list_cls, docs::DOC_CALLLIST),
        (&any_cls, docs::DOC_ANY),
        (&any_comparer_cls, docs::DOC_ANYCOMPARER),
        (&sentinel_object_cls, docs::DOC_SENTINELOBJECT),
        (&sentinel_cls, docs::DOC_SENTINEL),
        (&spec_state_cls, docs::DOC_SPECSTATE),
        (&mock_iter_cls, docs::DOC_MOCKITER),
        (&async_iterator_cls, docs::DOC_ASYNCITERATOR),
        (&invalid_spec_error, docs::DOC_INVALIDSPECERROR),
    ] {
        set_doc(cls, doc);
    }

    // `sentinel`, `DEFAULT`, `_missing`, `_deleted`.
    let sentinel = sentinels::make_sentinel(&sentinel_cls);
    let default = sentinels::registered(&sentinel, &sentinel_object_cls, "DEFAULT")?;
    let missing = sentinels::registered(&sentinel, &sentinel_object_cls, "MISSING")?;
    let deleted = sentinels::registered(&sentinel, &sentinel_object_cls, "DELETED")?;

    // Class-level attributes.
    set_class_attr(&base, "_mock_return_value", default.clone());
    set_class_attr(&base, "_mock_side_effect", Value::none());
    let lock = support::call(interp, &rlock, &[])?;
    set_class_attr(&non_callable_mock, "_lock", lock.clone());
    // `_patch._active_patches`: the per-interpreter list of started patchers
    // that `patch.stopall()` unwinds.  It lives on this generation's
    // `_patch` class, which the `gil_local!` state holds.
    set_class_attr(&patch_cls, "attribute_name", Value::none());
    set_class_attr(&patch_cls, "_active_patches", Value::list(Vec::new()));
    set_class_attr(&any_cls, "__hash__", Value::none());
    set_class_attr(&call_cls, "__hash__", Value::none());

    let code_attrs = Value::list(CODE_ATTRS.iter().map(|name| Value::string(*name)).collect());

    // The module-level `call` and `ANY`.
    let any = support::bare_instance(&any_cls);
    let code_sig = async_mock::code_signature(interp)?;

    let mut st = support::State {
        module: Rc::clone(module),
        non_callable_mock: Rc::clone(&non_callable_mock),
        callable_mixin: Rc::clone(&callable_mixin),
        mock: Rc::clone(&mock_cls),
        magic_mixin: Rc::clone(&magic_mixin),
        non_callable_magic_mock: Rc::clone(&non_callable_magic_mock),
        magic_mock: Rc::clone(&magic_mock),
        magic_proxy: Rc::clone(&magic_proxy),
        async_mock_mixin: Rc::clone(&async_mock_mixin),
        async_mock: Rc::clone(&async_mock),
        call_cls: Rc::clone(&call_cls),
        call_list_cls: Rc::clone(&call_list_cls),
        sentinel_object_cls: Rc::clone(&sentinel_object_cls),
        spec_state_cls: Rc::clone(&spec_state_cls),
        mock_iter_cls: Rc::clone(&mock_iter_cls),
        async_iterator_cls: Rc::clone(&async_iterator_cls),
        patch_cls: Rc::clone(&patch_cls),
        patch_dict_cls: Rc::clone(&patch_dict_cls),
        invalid_spec_error: Rc::clone(&invalid_spec_error),
        function_cls,
        method_cls,
        decoration_helper_cls,
        sentinel: sentinel.clone(),
        default: default.clone(),
        missing: missing.clone(),
        deleted: deleted.clone(),
        call: Value::none(),
        lock,
        code_sig: code_sig.clone(),
        code_attrs: code_attrs.clone(),
    };
    let call_obj = call::make_call(
        &st,
        vec![
            Value::string(""),
            Value::tuple(Vec::new()),
            support::new_dict(),
        ],
        Value::none(),
        Value::none(),
        false,
    );
    st.call = call_obj.clone();
    support::install_state(st);

    // `patch` and its attributes.
    let get_fn = |name: &str| -> Result<Value> {
        module
            .borrow()
            .get_attr_value(name)
            .ok_or_else(|| PyError::runtime(format!("unittest.mock: missing {name}")))
    };
    let patch_object = get_fn("_patch_object")?;
    let patch_multiple = get_fn("_patch_multiple")?;
    let patch_stopall = get_fn("_patch_stopall")?;
    let patch_fn = patch::make_patch(
        interp,
        patch_object,
        Value::py_class(Rc::clone(&patch_dict_cls)),
        patch_multiple,
        patch_stopall,
    )?;

    let builtins_names = {
        let builtins = interp.load_module("builtins")?;
        let names = support::builtin(interp, "dir", &[builtins])?;
        let set = Value::set(crate::value::PySet::default());
        for name in support::to_vec(interp, &names)? {
            if let Some(text) = support::str_of(&name)
                && !text.starts_with('_')
            {
                set.set_add(crate::value::PyKey::str_from(&text))?;
            }
        }
        set
    };

    let inplace: Vec<String> = magic::NUMERICS
        .split_whitespace()
        .map(|n| format!("i{n}"))
        .collect();
    let right: Vec<String> = magic::NUMERICS
        .split_whitespace()
        .map(|n| format!("r{n}"))
        .collect();

    let mut m = module.borrow_mut();
    let mut put = |name: &str, value: Value| {
        m.insert_attr(name.to_string(), value);
    };
    put(
        "__all__",
        Value::tuple(ALL.iter().map(|s| Value::string(*s)).collect()),
    );
    put("patch", patch_fn);
    put("sentinel", support::state()?.sentinel.clone());
    put("DEFAULT", default);
    put("_missing", missing);
    put("_deleted", deleted);
    put("ANY", any);
    put("call", call_obj);
    put("iscoroutinefunction", iscoroutinefunction);
    put("safe_repr", safe_repr);
    put("CodeType", code_type);
    put("ModuleType", module_type);
    put("MethodType", method_type.clone());
    put("RLock", rlock);
    put(
        "FunctionTypes",
        Value::tuple(vec![function_type, method_type]),
    );
    put("_builtins", builtins_names);
    put("inplace", Value::string(inplace.join(" ")));
    put("right", Value::string(right.join(" ")));
    put("_CODE_SIG", code_sig);
    put("_CODE_ATTRS", code_attrs);
    put("_return_values", magic::return_values_dict()?);
    put("_non_defaults", magic::str_set(&[magic::NON_DEFAULTS])?);
    put("_magics", magic::str_set(&[magic::MAGICS])?);
    put(
        "_async_method_magics",
        magic::str_set(&[magic::ASYNC_METHOD_MAGICS])?,
    );
    put(
        "_sync_async_magics",
        magic::str_set(&[magic::SYNC_ASYNC_MAGICS])?,
    );
    put(
        "_async_magics",
        magic::str_set(&[magic::ASYNC_METHOD_MAGICS, magic::SYNC_ASYNC_MAGICS])?,
    );
    put(
        "_all_sync_magics",
        magic::str_set(&[magic::MAGICS, magic::NON_DEFAULTS])?,
    );
    put(
        "_all_magics",
        magic::str_set(&[
            magic::MAGICS,
            magic::NON_DEFAULTS,
            magic::ASYNC_METHOD_MAGICS,
            magic::SYNC_ASYNC_MAGICS,
        ])?,
    );
    put(
        "_unsupported_magics",
        magic::str_set(&[magic::UNSUPPORTED_MAGICS])?,
    );
    put(
        "_ATTRIB_DENY_LIST",
        support::builtin(
            interp,
            "frozenset",
            &[magic::str_set(&[mock::ATTRIB_DENY_LIST])?],
        )?,
    );
    put("_allowed_names", magic::str_set(&[mock::ALLOWED_NAMES])?);
    Ok(())
}

/// CPython 3.12.3's `_CODE_ATTRS` (`dir(CodeType)`).
const CODE_ATTRS: &[&str] = &[
    "__class__",
    "__delattr__",
    "__dir__",
    "__doc__",
    "__eq__",
    "__format__",
    "__ge__",
    "__getattribute__",
    "__getstate__",
    "__gt__",
    "__hash__",
    "__init__",
    "__init_subclass__",
    "__le__",
    "__lt__",
    "__ne__",
    "__new__",
    "__reduce__",
    "__reduce_ex__",
    "__repr__",
    "__setattr__",
    "__sizeof__",
    "__str__",
    "__subclasshook__",
    "_co_code_adaptive",
    "_varname_from_oparg",
    "co_argcount",
    "co_cellvars",
    "co_code",
    "co_consts",
    "co_exceptiontable",
    "co_filename",
    "co_firstlineno",
    "co_flags",
    "co_freevars",
    "co_kwonlyargcount",
    "co_lines",
    "co_linetable",
    "co_lnotab",
    "co_name",
    "co_names",
    "co_nlocals",
    "co_positions",
    "co_posonlyargcount",
    "co_qualname",
    "co_stacksize",
    "co_varnames",
    "replace",
];

fn self_value(self_val: &PyValueRef<'_>) -> Value {
    self_val.0.clone()
}

pyrust_module! {
    constants {
        "FILTER_DIR" => Value::bool_(true),
        "magic_methods" => Value::string(magic::MAGIC_METHODS),
        "numerics" => Value::string(magic::NUMERICS),
        "file_spec" => Value::none(),
        "open_spec" => Value::none(),
    }

    exception InvalidSpecError;

    // -----------------------------------------------------------------------
    // Module-level functions
    // -----------------------------------------------------------------------

    fn create_autospec(args) -> Result<Value> {
        autospec::create_autospec_fn(_interp, args)
    }

    fn mock_open(args) -> Result<Value> {
        mock_open::mock_open(_interp, args)
    }

    fn seal(args) -> Result<Value> {
        autospec::seal_fn(_interp, args)
    }

    fn _patch_object(args) -> Result<Value> {
        patch::patch_object(_interp, args)
    }

    fn _patch_multiple(args) -> Result<Value> {
        patch::patch_multiple(_interp, args)
    }

    fn _patch_stopall(args) -> Result<Value> {
        patch::patch_stopall(_interp, args)
    }

    fn _get_target(args) -> Result<Value> {
        patch::get_target_fn(_interp, args)
    }

    fn _clear_dict(args) -> Result<Value> {
        patch::clear_dict_fn(_interp, args)
    }

    fn _is_instance_mock(args) -> Result<Value> {
        let _ = _interp;
        helpers::is_instance_mock_fn(args)
    }

    fn _is_exception(args) -> Result<Value> {
        let _ = _interp;
        helpers::is_exception_fn(args)
    }

    fn _is_list(args) -> Result<Value> {
        let _ = _interp;
        helpers::is_list_fn(args)
    }

    fn _is_magic(args) -> Result<Value> {
        let _ = _interp;
        helpers::is_magic_fn(args)
    }

    fn _extract_mock(args) -> Result<Value> {
        helpers::extract_mock_fn(_interp, args)
    }

    fn _callable(args) -> Result<Value> {
        helpers::callable_fn(_interp, args)
    }

    fn _instance_callable(args) -> Result<Value> {
        helpers::instance_callable_fn(_interp, args)
    }

    fn _try_iter(args) -> Result<Value> {
        helpers::try_iter_fn(_interp, args)
    }

    fn _is_async_obj(args) -> Result<Value> {
        helpers::is_async_obj_fn(_interp, args)
    }

    fn _is_async_func(args) -> Result<Value> {
        helpers::is_async_func_fn(_interp, args)
    }

    fn _check_and_set_parent(args) -> Result<Value> {
        helpers::check_and_set_parent_fn(_interp, args)
    }

    fn _get_signature_object(args) -> Result<Value> {
        autospec::get_signature_object_fn(_interp, args)
    }

    fn _check_signature(args) -> Result<Value> {
        autospec::check_signature_fn(_interp, args)
    }

    fn _copy_func_details(args) -> Result<Value> {
        autospec::copy_func_details_fn(_interp, args)
    }

    fn _set_signature(args) -> Result<Value> {
        autospec::set_signature_fn(_interp, args)
    }

    fn _setup_func(args) -> Result<Value> {
        autospec::setup_func_fn(_interp, args)
    }

    fn _setup_async_mock(args) -> Result<Value> {
        async_mock::setup_async_mock_fn(_interp, args)
    }

    fn _check_spec_arg_typos(args) -> Result<Value> {
        autospec::check_spec_arg_typos_fn(_interp, args)
    }

    fn _must_skip(args) -> Result<Value> {
        autospec::must_skip_fn(_interp, args)
    }

    fn _get_method(args) -> Result<Value> {
        let _ = _interp;
        magic::get_method_fn(args)
    }

    fn _set_return_value(args) -> Result<Value> {
        magic::set_return_value_fn(_interp, args)
    }

    fn _get_eq(args) -> Result<Value> {
        let _ = _interp;
        magic::side_effect_factory(args, "_get_eq")
    }

    fn _get_ne(args) -> Result<Value> {
        let _ = _interp;
        magic::side_effect_factory(args, "_get_ne")
    }

    fn _get_iter(args) -> Result<Value> {
        let _ = _interp;
        magic::side_effect_factory(args, "_get_iter")
    }

    fn _get_async_iter(args) -> Result<Value> {
        let _ = _interp;
        magic::side_effect_factory(args, "_get_async_iter")
    }

    fn _format_call_signature(args) -> Result<Value> {
        call::format_call_signature_fn(_interp, args)
    }

    fn _to_stream(args) -> Result<Value> {
        mock_open::to_stream_fn(_interp, args)
    }

    // -----------------------------------------------------------------------
    // Sentinels
    // -----------------------------------------------------------------------

    class _SentinelObject {
        fn __init__(args) -> Result<Value> {
            let _ = _interp;
            sentinels::sentinel_object_init(args)
        }

        fn __repr__(args) -> Result<Value> {
            sentinels::sentinel_object_repr(_interp, args, "_SentinelObject.__repr__")
        }

        fn __reduce__(args) -> Result<Value> {
            sentinels::sentinel_object_repr(_interp, args, "_SentinelObject.__reduce__")
        }
    }

    class _Sentinel {
        fn __init__(args) -> Result<Value> {
            let _ = _interp;
            sentinels::sentinel_init(args)
        }

        fn __getattr__(args) -> Result<Value> {
            sentinels::sentinel_getattr(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            let _ = _interp;
            sentinels::sentinel_reduce(args)
        }
    }

    // -----------------------------------------------------------------------
    // Call lists and call objects
    // -----------------------------------------------------------------------

    class _CallList("list") {
        fn __contains__(args) -> Result<Value> {
            call::call_list_contains(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            call::call_list_repr(_interp, args)
        }
    }

    class _AnyComparer("list") {
        fn __contains__(args) -> Result<Value> {
            call::any_comparer_contains(_interp, args)
        }
    }

    class _ANY {
        fn __eq__(args) -> Result<Value> {
            let _ = _interp;
            call::any_eq(args, true)
        }

        fn __ne__(args) -> Result<Value> {
            let _ = _interp;
            call::any_eq(args, false)
        }

        fn __repr__(args) -> Result<Value> {
            let _ = _interp;
            call::any_repr(args)
        }
    }

    class _Call("tuple") {
        fn __new__(args) -> Result<Value> {
            call::call_new(_interp, args)
        }

        fn __init__(args) -> Result<Value> {
            call::call_init(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            call::call_eq(_interp, args)
        }

        fn __ne__(args) -> Result<Value> {
            call::call_ne(_interp, args)
        }

        fn __call__(args) -> Result<Value> {
            call::call_call(_interp, args)
        }

        fn __getattr__(args) -> Result<Value> {
            call::call_getattr(_interp, args)
        }

        fn __getattribute__(args) -> Result<Value> {
            call::call_getattribute(_interp, args)
        }

        fn _get_call_arguments(args) -> Result<Value> {
            let _ = _interp;
            call::call_get_call_arguments(args)
        }

        #[getter("args")]
        fn call_args_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(call::call_args_property(&self_value(&self_val), false))
        }

        #[getter("kwargs")]
        fn call_kwargs_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(call::call_args_property(&self_value(&self_val), true))
        }

        fn __repr__(args) -> Result<Value> {
            call::call_repr(_interp, args)
        }

        fn call_list(args) -> Result<Value> {
            call::call_call_list(_interp, args)
        }
    }

    // -----------------------------------------------------------------------
    // Mock classes
    // -----------------------------------------------------------------------

    class _MockIter {
        fn __init__(args) -> Result<Value> {
            mock::mock_iter_init(_interp, args)
        }

        fn __next__(args) -> Result<Value> {
            mock::mock_iter_next(_interp, args)
        }
    }

    class Base {
        fn __init__(args) -> Result<Value> {
            let _ = _interp;
            mock::base_init(args)
        }
    }

    class NonCallableMock("Base") {
        fn __new__(args) -> Result<Value> {
            mock::ncm_new(_interp, args)
        }

        fn __init__(args) -> Result<Value> {
            mock::ncm_init(_interp, args)
        }

        fn attach_mock(args) -> Result<Value> {
            mock::attach_mock(_interp, args)
        }

        fn mock_add_spec(args) -> Result<Value> {
            mock::mock_add_spec(_interp, args, "NonCallableMock.mock_add_spec", false)
        }

        fn _mock_add_spec(args) -> Result<Value> {
            mock::mock_add_spec_impl(_interp, args)
        }

        #[getter("return_value")]
        fn return_value_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::return_value_get(_interp, &self_value(&self_val))
        }

        #[setter("return_value")]
        fn return_value_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::return_value_set(_interp, &self_value(&self_val), value.0)?;
            Ok(Value::none())
        }

        #[getter("__class__")]
        fn class_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::class_get(_interp, &self_value(&self_val))
        }

        #[getter("called")]
        fn called_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::delegating_get(_interp, &self_value(&self_val), "called")
        }

        #[setter("called")]
        fn called_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::delegating_set(_interp, &self_value(&self_val), "called", value.0)?;
            Ok(Value::none())
        }

        #[getter("call_count")]
        fn call_count_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::delegating_get(_interp, &self_value(&self_val), "call_count")
        }

        #[setter("call_count")]
        fn call_count_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::delegating_set(_interp, &self_value(&self_val), "call_count", value.0)?;
            Ok(Value::none())
        }

        #[getter("call_args")]
        fn call_args_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::delegating_get(_interp, &self_value(&self_val), "call_args")
        }

        #[setter("call_args")]
        fn call_args_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::delegating_set(_interp, &self_value(&self_val), "call_args", value.0)?;
            Ok(Value::none())
        }

        #[getter("call_args_list")]
        fn call_args_list_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::delegating_get(_interp, &self_value(&self_val), "call_args_list")
        }

        #[setter("call_args_list")]
        fn call_args_list_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::delegating_set(_interp, &self_value(&self_val), "call_args_list", value.0)?;
            Ok(Value::none())
        }

        #[getter("mock_calls")]
        fn mock_calls_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::delegating_get(_interp, &self_value(&self_val), "mock_calls")
        }

        #[setter("mock_calls")]
        fn mock_calls_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::delegating_set(_interp, &self_value(&self_val), "mock_calls", value.0)?;
            Ok(Value::none())
        }

        #[getter("side_effect")]
        fn side_effect_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::side_effect_get(_interp, &self_value(&self_val))
        }

        #[setter("side_effect")]
        fn side_effect_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::side_effect_set(_interp, &self_value(&self_val), value.0)?;
            Ok(Value::none())
        }

        fn reset_mock(args) -> Result<Value> {
            mock::reset_mock(_interp, args)
        }

        fn configure_mock(args) -> Result<Value> {
            mock::configure_mock(_interp, args)
        }

        fn __getattr__(args) -> Result<Value> {
            mock::ncm_getattr(_interp, args)
        }

        fn _extract_mock_name(args) -> Result<Value> {
            mock::extract_mock_name_fn(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            mock::ncm_repr(_interp, args)
        }

        fn __dir__(args) -> Result<Value> {
            mock::ncm_dir(_interp, args)
        }

        fn __setattr__(args) -> Result<Value> {
            mock::ncm_setattr(_interp, args)
        }

        fn __delattr__(args) -> Result<Value> {
            mock::ncm_delattr(_interp, args)
        }

        fn _format_mock_call_signature(args) -> Result<Value> {
            mock::format_mock_call_signature_fn(_interp, args)
        }

        fn _format_mock_failure_message(args) -> Result<Value> {
            mock::format_mock_failure_message_fn(_interp, args)
        }

        fn _get_call_signature_from_name(args) -> Result<Value> {
            mock::get_call_signature_from_name_fn(_interp, args)
        }

        fn _call_matcher(args) -> Result<Value> {
            mock::call_matcher_fn(_interp, args)
        }

        fn assert_not_called(args) -> Result<Value> {
            mock::assert_not_called(_interp, args)
        }

        fn assert_called(args) -> Result<Value> {
            mock::assert_called(_interp, args)
        }

        fn assert_called_once(args) -> Result<Value> {
            mock::assert_called_once(_interp, args)
        }

        fn assert_called_with(args) -> Result<Value> {
            mock::assert_called_with(_interp, args)
        }

        fn assert_called_once_with(args) -> Result<Value> {
            mock::assert_called_once_with(_interp, args)
        }

        fn assert_has_calls(args) -> Result<Value> {
            mock::assert_has_calls(_interp, args)
        }

        fn assert_any_call(args) -> Result<Value> {
            mock::assert_any_call(_interp, args)
        }

        fn _get_child_mock(args) -> Result<Value> {
            mock::get_child_mock(_interp, args)
        }

        fn _calls_repr(args) -> Result<Value> {
            mock::calls_repr(_interp, args)
        }
    }

    class CallableMixin("Base") {
        fn __init__(args) -> Result<Value> {
            mock::callable_init(_interp, args)
        }

        fn _mock_check_sig(args) -> Result<Value> {
            let _ = _interp;
            mock::mock_check_sig(args)
        }

        fn __call__(args) -> Result<Value> {
            mock::callable_call(_interp, args)
        }

        fn _mock_call(args) -> Result<Value> {
            mock::mock_call(_interp, args)
        }

        fn _increment_mock_call(args) -> Result<Value> {
            mock::increment_mock_call_fn(_interp, args)
        }

        fn _execute_mock_call(args) -> Result<Value> {
            mock::execute_mock_call_fn(_interp, args)
        }
    }

    class Mock("CallableMixin", "NonCallableMock") {}

    class MagicMixin("Base") {
        fn __init__(args) -> Result<Value> {
            magic::magic_mixin_init(_interp, args)
        }

        fn _mock_set_magics(args) -> Result<Value> {
            magic::mock_set_magics(_interp, args)
        }
    }

    class NonCallableMagicMock("MagicMixin", "NonCallableMock") {
        fn mock_add_spec(args) -> Result<Value> {
            mock::mock_add_spec(_interp, args, "NonCallableMagicMock.mock_add_spec", true)
        }
    }

    class AsyncMagicMixin("MagicMixin") {}

    class MagicMock("MagicMixin", "Mock") {
        fn mock_add_spec(args) -> Result<Value> {
            mock::mock_add_spec(_interp, args, "MagicMock.mock_add_spec", true)
        }
    }

    class MagicProxy("Base") {
        fn __init__(args) -> Result<Value> {
            magic::magic_proxy_init(_interp, args)
        }

        fn create_mock(args) -> Result<Value> {
            magic::magic_proxy_create_mock(_interp, args)
        }

        fn __get__(args) -> Result<Value> {
            magic::magic_proxy_get(_interp, args)
        }
    }

    class AsyncMockMixin("Base") {
        #[getter("await_count")]
        fn await_count_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::delegating_get(_interp, &self_value(&self_val), "await_count")
        }

        #[setter("await_count")]
        fn await_count_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::delegating_set(_interp, &self_value(&self_val), "await_count", value.0)?;
            Ok(Value::none())
        }

        #[getter("await_args")]
        fn await_args_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::delegating_get(_interp, &self_value(&self_val), "await_args")
        }

        #[setter("await_args")]
        fn await_args_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::delegating_set(_interp, &self_value(&self_val), "await_args", value.0)?;
            Ok(Value::none())
        }

        #[getter("await_args_list")]
        fn await_args_list_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            mock::delegating_get(_interp, &self_value(&self_val), "await_args_list")
        }

        #[setter("await_args_list")]
        fn await_args_list_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            mock::delegating_set(_interp, &self_value(&self_val), "await_args_list", value.0)?;
            Ok(Value::none())
        }

        fn __init__(args) -> Result<Value> {
            async_mock::async_mixin_init(_interp, args)
        }

        fn _execute_mock_call(args) -> Result<Value> {
            async_mock::async_execute_mock_call(_interp, args)
        }

        fn assert_awaited(args) -> Result<Value> {
            async_mock::assert_awaited(_interp, args)
        }

        fn assert_awaited_once(args) -> Result<Value> {
            async_mock::assert_awaited_once(_interp, args)
        }

        fn assert_awaited_with(args) -> Result<Value> {
            async_mock::assert_awaited_with(_interp, args)
        }

        fn assert_awaited_once_with(args) -> Result<Value> {
            async_mock::assert_awaited_once_with(_interp, args)
        }

        fn assert_any_await(args) -> Result<Value> {
            async_mock::assert_any_await(_interp, args)
        }

        fn assert_has_awaits(args) -> Result<Value> {
            async_mock::assert_has_awaits(_interp, args)
        }

        fn assert_not_awaited(args) -> Result<Value> {
            async_mock::assert_not_awaited(_interp, args)
        }

        fn reset_mock(args) -> Result<Value> {
            async_mock::async_reset_mock(_interp, args)
        }
    }

    class AsyncMock("AsyncMockMixin", "AsyncMagicMixin", "Mock") {}

    class _SpecState {
        fn __init__(args) -> Result<Value> {
            mock::spec_state_init(_interp, args)
        }
    }

    class PropertyMock("Mock") {
        fn _get_child_mock(args) -> Result<Value> {
            autospec::property_get_child_mock(_interp, args)
        }

        fn __get__(args) -> Result<Value> {
            autospec::property_get(_interp, args)
        }

        fn __set__(args) -> Result<Value> {
            autospec::property_set(_interp, args)
        }
    }

    class _AsyncIterator {
        fn __init__(args) -> Result<Value> {
            async_mock::async_iterator_init(_interp, args)
        }

        fn __anext__(args) -> Result<Value> {
            async_mock::async_iterator_anext(_interp, args)
        }
    }

    // -----------------------------------------------------------------------
    // Patchers
    // -----------------------------------------------------------------------

    class _patch {
        fn __init__(args) -> Result<Value> {
            patch::patch_init(_interp, args)
        }

        fn copy(args) -> Result<Value> {
            patch::patch_copy(_interp, args)
        }

        fn __call__(args) -> Result<Value> {
            patch::patcher_call(_interp, args, "_patch.__call__", "func")
        }

        fn decorate_class(args) -> Result<Value> {
            patch::patch_decorate_class(_interp, args)
        }

        fn decoration_helper(args) -> Result<Value> {
            patch::patch_decoration_helper(_interp, args)
        }

        fn decorate_callable(args) -> Result<Value> {
            patch::patch_decorate(_interp, args, false)
        }

        fn decorate_async_callable(args) -> Result<Value> {
            patch::patch_decorate(_interp, args, true)
        }

        fn get_original(args) -> Result<Value> {
            patch::patch_get_original(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            patch::patch_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            patch::patch_exit(_interp, args)
        }

        fn start(args) -> Result<Value> {
            patch::patcher_start(_interp, args, "_patch.start")
        }

        fn stop(args) -> Result<Value> {
            patch::patcher_stop(_interp, args, "_patch.stop")
        }
    }

    class _patch_dict {
        fn __init__(args) -> Result<Value> {
            patch::patch_dict_init(_interp, args)
        }

        fn __call__(args) -> Result<Value> {
            patch::patcher_call(_interp, args, "_patch_dict.__call__", "f")
        }

        fn decorate_callable(args) -> Result<Value> {
            patch::patch_dict_decorate(_interp, args, false)
        }

        fn decorate_async_callable(args) -> Result<Value> {
            patch::patch_dict_decorate(_interp, args, true)
        }

        fn decorate_class(args) -> Result<Value> {
            patch::patch_dict_decorate_class(_interp, args)
        }

        fn __enter__(args) -> Result<Value> {
            patch::patch_dict_enter(_interp, args)
        }

        fn _patch_dict(args) -> Result<Value> {
            patch::patch_dict_patch(_interp, args)
        }

        fn _unpatch_dict(args) -> Result<Value> {
            patch::patch_dict_unpatch(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            patch::patch_dict_exit(_interp, args)
        }

        fn start(args) -> Result<Value> {
            patch::patcher_start(_interp, args, "_patch_dict.start")
        }

        fn stop(args) -> Result<Value> {
            patch::patcher_stop(_interp, args, "_patch_dict.stop")
        }
    }

    // -----------------------------------------------------------------------
    // Hidden native closure classes (removed from the namespace at load)
    // -----------------------------------------------------------------------

    class _MockFunction {
        fn __call__(args) -> Result<Value> {
            functions::function_call(_interp, args)
        }

        fn __get__(args) -> Result<Value> {
            let _ = _interp;
            functions::function_get(args)
        }

        fn __repr__(args) -> Result<Value> {
            functions::function_repr(_interp, args)
        }

        #[getter("__name__")]
        fn fn_get_name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::meta_getter(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], "__name__")
        }

        #[setter("__name__")]
        fn fn_set_name(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            let _ = _interp;
            functions::meta_setter(
                &[
                    ExpandedCallArg { name: None, value: self_value(&self_val) },
                    ExpandedCallArg { name: None, value: value.0 },
                ],
                "__name__",
            )
        }

        #[getter("__qualname__")]
        fn fn_get_qualname(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::meta_getter(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], "__qualname__")
        }

        #[setter("__qualname__")]
        fn fn_set_qualname(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            let _ = _interp;
            functions::meta_setter(
                &[
                    ExpandedCallArg { name: None, value: self_value(&self_val) },
                    ExpandedCallArg { name: None, value: value.0 },
                ],
                "__qualname__",
            )
        }

        #[getter("__module__")]
        fn fn_get_module(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::meta_getter(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], "__module__")
        }

        #[setter("__module__")]
        fn fn_set_module(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            let _ = _interp;
            functions::meta_setter(
                &[
                    ExpandedCallArg { name: None, value: self_value(&self_val) },
                    ExpandedCallArg { name: None, value: value.0 },
                ],
                "__module__",
            )
        }

        #[getter("__doc__")]
        fn fn_get_doc(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::meta_getter(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], "__doc__")
        }

        #[setter("__doc__")]
        fn fn_set_doc(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            let _ = _interp;
            functions::meta_setter(
                &[
                    ExpandedCallArg { name: None, value: self_value(&self_val) },
                    ExpandedCallArg { name: None, value: value.0 },
                ],
                "__doc__",
            )
        }

        #[getter("__annotations__")]
        fn fn_get_annotations(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::meta_getter(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], "__annotations__")
        }

        #[setter("__annotations__")]
        fn fn_set_annotations(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            let _ = _interp;
            functions::meta_setter(
                &[
                    ExpandedCallArg { name: None, value: self_value(&self_val) },
                    ExpandedCallArg { name: None, value: value.0 },
                ],
                "__annotations__",
            )
        }

        #[getter("__type_params__")]
        fn fn_get_type_params(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::meta_getter(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], "__type_params__")
        }

        #[setter("__type_params__")]
        fn fn_set_type_params(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            let _ = _interp;
            functions::meta_setter(
                &[
                    ExpandedCallArg { name: None, value: self_value(&self_val) },
                    ExpandedCallArg { name: None, value: value.0 },
                ],
                "__type_params__",
            )
        }

        #[getter("__defaults__")]
        fn fn_get_defaults(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::meta_getter(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], "__defaults__")
        }

        #[setter("__defaults__")]
        fn fn_set_defaults(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            let _ = _interp;
            functions::meta_setter(
                &[
                    ExpandedCallArg { name: None, value: self_value(&self_val) },
                    ExpandedCallArg { name: None, value: value.0 },
                ],
                "__defaults__",
            )
        }

        #[getter("__kwdefaults__")]
        fn fn_get_kwdefaults(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::meta_getter(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], "__kwdefaults__")
        }

        #[setter("__kwdefaults__")]
        fn fn_set_kwdefaults(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
            let _ = _interp;
            functions::meta_setter(
                &[
                    ExpandedCallArg { name: None, value: self_value(&self_val) },
                    ExpandedCallArg { name: None, value: value.0 },
                ],
                "__kwdefaults__",
            )
        }
    }

    class _MockMethod {
        fn __call__(args) -> Result<Value> {
            functions::method_call(_interp, args)
        }

        fn __getattr__(args) -> Result<Value> {
            functions::method_getattr(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            functions::method_repr(_interp, args)
        }

        #[getter("__func__")]
        fn method_func(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::method_part(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], false)
        }

        #[getter("__self__")]
        fn method_self(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            functions::method_part(&[ExpandedCallArg { name: None, value: self_value(&self_val) }], true)
        }

        #[getter("__module__")]
        fn method_module(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let (func, _) = functions::method_part_pair(&self_value(&self_val))?;
            _interp.get_attr(&func, "__module__")
        }

        #[getter("__doc__")]
        fn method_doc(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            functions::method_doc(_interp, &[ExpandedCallArg { name: None, value: self_value(&self_val) }])
        }
    }

    class _DecorationHelper {
        fn __enter__(args) -> Result<Value> {
            patch::decoration_helper_enter(_interp, args)
        }

        fn __exit__(args) -> Result<Value> {
            patch::decoration_helper_exit(_interp, args)
        }
    }
}
