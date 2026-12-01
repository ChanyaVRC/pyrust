// `email._policybase` module — 100% native Rust port of CPython 3.12.3's
// `Lib/email/_policybase.py` (issue #3619); no Python source is injected.
//
// The surface is the source's: `__all__`, the imports (`abc`, `header`,
// `_charset`, `_has_surrogates`), `_PolicyBase`, `_append_doc`,
// `_extend_docstrings`, the abstract `Policy` (an `abc.ABCMeta` class whose
// five header/folding methods are abstract), `Compat32` and the `compat32`
// instance, with CPython's docstrings, signatures (`__text_signature__`) and
// namespace order.  The docstrings are the ones CPython holds after
// `_extend_docstrings` has run.
//
// The shared pieces live in `email_policy/` (`docs`, `support`).
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/_policybase.py>

#[path = "email_policybase/api.rs"]
pub(crate) mod api;

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::email_policy::docs;
use crate::builtin_modules::email_policy::support::{call, module_attr, s};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, PySet, Value, ValueKind};

/// `__all__`.
const ALL: [&str; 3] = ["Policy", "Compat32", "compat32"];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 13] = [
    "__doc__",
    "__package__",
    "abc",
    "header",
    "_charset",
    "_has_surrogates",
    "__all__",
    "_PolicyBase",
    "_append_doc",
    "_extend_docstrings",
    "Policy",
    "Compat32",
    "compat32",
];

/// The abstract methods of `Policy`.
const ABSTRACT_METHODS: [&str; 5] = [
    "header_source_parse",
    "header_store_parse",
    "header_fetch_parse",
    "fold",
    "fold_binary",
];

/// The docstring of a native `email._policybase` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    if !registry_key.starts_with("email._policybase.") {
        return None;
    }
    docs::callable_doc(registry_key)
}

/// `__text_signature__` of the module functions and class methods (what
/// `inspect.signature` reports for the source's `def`s).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    if name != "__text_signature__" || !registry_key.starts_with("email._policybase.") {
        return None;
    }
    docs::text_signature(registry_key).map(Value::string)
}

struct AbstractMethodState {
    func: Value,
    bound_cls: Value,
    name: String,
    qualname: String,
    doc: Value,
}

struct BoundAbstractMethodState {
    func: Value,
    instance: Value,
}

fn call_with_args_kwargs(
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
    for (name, value) in kw {
        expanded.push(ExpandedCallArg {
            name: Some(name.clone()),
            value: value.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn class_of(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .attrs
        .get(name)
        .cloned()
        .ok_or_else(|| PyError::runtime(format!("email._policybase: missing {name}")))
}

/// Wrap `Policy.name` (a native function) in an abstract-method descriptor.
fn wrap_abstract(
    interp: &mut Interpreter,
    abstract_cls: &Value,
    bound_cls: &Value,
    name: &str,
    func: Value,
) -> Result<Value> {
    let key = format!("email._policybase.Policy.{name}");
    let doc = docs::callable_doc(&key)
        .flatten()
        .map_or_else(Value::none, Value::string);
    call(
        interp,
        abstract_cls.clone(),
        &[
            func,
            bound_cls.clone(),
            s(name),
            s(&format!("Policy.{name}")),
            doc,
        ],
    )
}

/// Bind what `Lib/email/_policybase.py` gets from its imports and
/// module-level statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    api::install(module);
    // import abc
    let abc = interp.load_module("abc")?;
    // from email import header; from email import charset as _charset
    let header = interp.load_module("email.header")?;
    let charset = interp.load_module("email.charset")?;
    // from email.utils import _has_surrogates
    let has_surrogates = module_attr(interp, "email.utils", "_has_surrogates")?;

    let abc_meta_value = interp.get_attr(&abc, "ABCMeta")?;
    let update_abstractmethods = interp.get_attr(&abc, "update_abstractmethods")?;
    let ValueKind::PyClass(abc_meta) = abc_meta_value.kind() else {
        return Err(PyError::runtime(
            "email._policybase: abc.ABCMeta is not a class".into(),
        ));
    };

    // `class Policy(_PolicyBase, metaclass=abc.ABCMeta)` and its
    // `@abc.abstractmethod` methods.
    let abstract_cls = class_of(module, "_AbstractMethod")?;
    let bound_cls = class_of(module, "_BoundAbstractMethod")?;
    let policy = class_of(module, "Policy")?;
    let compat32_class = class_of(module, "Compat32")?;
    for class_value in [&policy, &compat32_class] {
        let ValueKind::PyClass(class) = class_value.kind() else {
            continue;
        };
        let mut class = class.borrow_mut();
        class.metatype = Some(Rc::clone(abc_meta));
        class.attrs.insert(
            "__abstractmethods__".to_string(),
            pyrust_builtins::frozenset::frozenset(PySet::default()),
        );
        class.attrs.insert(
            "_abc_impl".to_string(),
            crate::builtin_modules::abc::new_abc_impl(),
        );
        class.bump_mutation_version();
    }
    if let ValueKind::PyClass(base) = policy.kind() {
        for name in ABSTRACT_METHODS {
            let func = base.borrow().attrs.get(name).cloned();
            let Some(func) = func else { continue };
            let wrapped = wrap_abstract(interp, &abstract_cls, &bound_cls, name, func)?;
            base.borrow_mut().attrs.insert(name.to_string(), wrapped);
        }
    }
    for class_value in [&policy, &compat32_class] {
        call(
            interp,
            update_abstractmethods.clone(),
            std::slice::from_ref(class_value),
        )?;
    }

    // compat32 = Compat32()
    let compat32 = call(interp, compat32_class, &[])?;

    let mut m = module.borrow_mut();
    m.attrs.shift_remove("_AbstractMethod");
    m.attrs.shift_remove("_BoundAbstractMethod");
    let all = Value::list(ALL.iter().map(|name| Value::string(*name)).collect());
    for (name, value) in [
        ("__doc__", Value::string(docs::POLICYBASE_MODULE_DOC)),
        ("abc", abc),
        ("header", header),
        ("_charset", charset),
        ("_has_surrogates", has_surrogates),
        ("__all__", all),
        ("compat32", compat32),
    ] {
        m.insert_attr(name.to_string(), value);
    }
    let attrs = &mut m.attrs;
    for name in MODULE_ORDER.iter().rev() {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.shift_insert(0, (*name).to_string(), value);
        }
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("email"),
    }

    fn _append_doc(doc: PyValue, added_doc: PyValue) -> Result<Value> {
        api::append_doc(_interp, &doc.0, &added_doc.0)
    }

    fn _extend_docstrings(cls: PyValue) -> Result<Value> {
        api::extend_docstrings(_interp, &cls.0)
    }

    #[native_state(AbstractMethodState)]
    class _AbstractMethod {
        constants {
            "__isabstractmethod__" => Value::bool_(true),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            func: PyValue,
            bound_cls: PyValue,
            name: PyValue,
            qualname: PyValue,
            doc: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                AbstractMethodState {
                    func: func.0,
                    bound_cls: bound_cls.0,
                    name: name.0.as_str().unwrap_or_default().to_string(),
                    qualname: qualname.0.as_str().unwrap_or_default().to_string(),
                    doc: doc.0,
                },
            )?;
            Ok(Value::none())
        }

        fn __get__(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            #[default(OptionalArg::Omitted)] _objtype: OptValueRef<'_>,
        ) -> Result<Value> {
            if obj.0.is_none() {
                return Ok(self_val.0.clone());
            }
            let (func, bound_cls) =
                with_state(self_val.0, |st| Ok((st.func.clone(), st.bound_cls.clone())))?;
            call(_interp, bound_cls, &[func, obj.0])
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let func = with_state(self_val.0, |st| Ok(st.func.clone()))?;
            call_with_args_kwargs(_interp, func, args, &kwargs)
        }

        #[getter]
        fn __name__(#[state] st: &AbstractMethodState) -> Result<Value> {
            Ok(Value::string(&st.name))
        }

        #[getter]
        fn __qualname__(#[state] st: &AbstractMethodState) -> Result<Value> {
            Ok(Value::string(&st.qualname))
        }

        #[getter]
        fn __doc__(#[state] st: &AbstractMethodState) -> Result<Value> {
            Ok(st.doc.clone())
        }
    }

    #[native_state(BoundAbstractMethodState)]
    class _BoundAbstractMethod {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            func: PyValue,
            instance: PyValue,
        ) -> Result<Value> {
            set_state(
                self_val.0,
                BoundAbstractMethodState {
                    func: func.0,
                    instance: instance.0,
                },
            )?;
            Ok(Value::none())
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let (func, inst) =
                with_state(self_val.0, |st| Ok((st.func.clone(), st.instance.clone())))?;
            let mut full_pos = Vec::with_capacity(args.len() + 1);
            full_pos.push(inst);
            full_pos.extend_from_slice(args);
            call_with_args_kwargs(_interp, func, &full_pos, &kwargs)
        }
    }

    class _PolicyBase {
        constants {
            "__doc__" => Value::string(docs::POLICY_BASE_DOC),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varkwargs] kw: IndexMap<String, Value>,
        ) -> Result<Value> {
            api::policy_init(_interp, self_val.0, &kw)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            api::policy_repr(_interp, self_val.0)
        }

        fn clone(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varkwargs] kw: IndexMap<String, Value>,
        ) -> Result<Value> {
            api::policy_clone(_interp, self_val.0, &kw)
        }

        fn __setattr__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            _value: PyValue,
        ) -> Result<Value> {
            api::policy_setattr(_interp, self_val.0, &name.0)
        }

        fn __add__(#[positional_only] self_val: PyValueRef<'_>, other: PyValue) -> Result<Value> {
            api::policy_add(_interp, self_val.0, &other.0)
        }
    }

    class Policy : "_PolicyBase" {
        constants {
            "__doc__" => Value::string(docs::POLICY_DOC),
            "raise_on_defect" => Value::bool_(false),
            "linesep" => Value::string("\n"),
            "cte_type" => Value::string("8bit"),
            "max_line_length" => Value::int(78),
            "mangle_from_" => Value::bool_(false),
            "message_factory" => Value::none(),
        }

        fn handle_defect(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
            defect: PyValue,
        ) -> Result<Value> {
            api::handle_defect(_interp, self_val.0, &obj.0, &defect.0)
        }

        fn register_defect(
            #[positional_only] _self_val: PyValueRef<'_>,
            obj: PyValue,
            defect: PyValue,
        ) -> Result<Value> {
            api::register_defect(_interp, &obj.0, &defect.0)
        }

        fn header_max_count(
            #[positional_only] _self_val: PyValueRef<'_>,
            _name: PyValue,
        ) -> Result<Value> {
            Ok(Value::none())
        }

        fn header_source_parse(
            #[positional_only] _self_val: PyValueRef<'_>,
            _sourcelines: PyValue,
        ) -> Result<Value> {
            Err(api::not_implemented())
        }

        fn header_store_parse(
            #[positional_only] _self_val: PyValueRef<'_>,
            _name: PyValue,
            _value: PyValue,
        ) -> Result<Value> {
            Err(api::not_implemented())
        }

        fn header_fetch_parse(
            #[positional_only] _self_val: PyValueRef<'_>,
            _name: PyValue,
            _value: PyValue,
        ) -> Result<Value> {
            Err(api::not_implemented())
        }

        fn fold(
            #[positional_only] _self_val: PyValueRef<'_>,
            _name: PyValue,
            _value: PyValue,
        ) -> Result<Value> {
            Err(api::not_implemented())
        }

        fn fold_binary(
            #[positional_only] _self_val: PyValueRef<'_>,
            _name: PyValue,
            _value: PyValue,
        ) -> Result<Value> {
            Err(api::not_implemented())
        }
    }

    class Compat32 : "Policy" {
        constants {
            "__doc__" => Value::string(docs::COMPAT32_DOC),
            "mangle_from_" => Value::bool_(true),
        }

        fn _sanitize_header(
            #[positional_only] _self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            api::sanitize_header(_interp, &name.0, &value.0)
        }

        fn header_source_parse(
            #[positional_only] _self_val: PyValueRef<'_>,
            sourcelines: PyValue,
        ) -> Result<Value> {
            api::header_source_parse(_interp, &sourcelines.0)
        }

        fn header_store_parse(
            #[positional_only] _self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            Ok(Value::tuple(vec![name.0, value.0]))
        }

        fn header_fetch_parse(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            let sanitize = _interp.get_attr(self_val.0, "_sanitize_header")?;
            call(_interp, sanitize, &[name.0, value.0])
        }

        fn fold(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            api::compat32_fold_entry(_interp, self_val.0, &name.0, &value.0)
        }

        fn fold_binary(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            api::compat32_fold_binary(_interp, self_val.0, &name.0, &value.0)
        }

        fn _fold(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
            sanitize: PyValue,
        ) -> Result<Value> {
            let sanitize = _interp.truthy_value(&sanitize.0)?;
            api::compat32_fold(_interp, self_val.0, &name.0, &value.0, sanitize)
        }
    }
}
