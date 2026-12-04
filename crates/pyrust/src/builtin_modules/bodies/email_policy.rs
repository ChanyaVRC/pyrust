// `email.policy` module — 100% native Rust port of CPython 3.12.3's
// `Lib/email/policy.py` (issues #3211, #3619); no Python source is injected.
//
// The surface is the source's: `__all__`, the imports (`re`, `sys`, `Policy`,
// `Compat32`, `compat32`, `_extend_docstrings` from `email._policybase`,
// `_has_surrogates`, `HeaderRegistry`, `raw_data_manager`, `EmailMessage`),
// `linesep_splitter`, the `EmailPolicy` class and the `default`, `strict`,
// `SMTP`, `HTTP` and `SMTPUTF8` instances, with CPython's docstrings,
// signatures (`__text_signature__`) and namespace order.  `Policy`,
// `Compat32` and `compat32` are re-exported from the native
// `email._policybase` (`bodies/email_policybase.rs`), as in CPython.
//
// CPython 3.12.3's `Policy` has no `verify_generated_headers` attribute (it
// arrived in a later 3.12 maintenance release with the header-injection fix),
// so neither has this port.
//
// Header objects: `EmailPolicy` stores and returns the header objects of the
// native `email.headerregistry`; a header is folded by `fold_header_value`
// (`email_policy/fold.rs`), which folds the unstructured header text with
// `email.header.Header` because PyRust has no `email._header_value_parser`.
//
// Layout of `bodies/email_policy/`: `api` (the methods and the module state),
// `fold` (the header folding shared with `email.headerregistry`), `support`
// (Python operations shared with `email._policybase`), `docs` (CPython's
// docstrings), `tests` (Rust unit tests).
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/policy.py>

#[path = "email_policy/api.rs"]
mod api;
#[path = "email_policy/docs.rs"]
pub(crate) mod docs;
#[path = "email_policy/fold.rs"]
pub(crate) mod fold;
#[path = "email_policy/refold.rs"]
pub(crate) mod refold;
#[path = "email_policy/support.rs"]
pub(crate) mod support;
#[cfg(test)]
#[path = "email_policy/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::email_parseaddr::support::{call, call_kw, module_attr, s};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyBool, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, PySet, Value, ValueKind};

/// `__all__`.
const ALL: [&str; 8] = [
    "Compat32",
    "compat32",
    "Policy",
    "EmailPolicy",
    "default",
    "strict",
    "SMTP",
    "HTTP",
];

/// Module attributes in CPython's namespace order.
const MODULE_ORDER: [&str; 20] = [
    "__doc__",
    "__package__",
    "re",
    "sys",
    "Policy",
    "Compat32",
    "compat32",
    "_extend_docstrings",
    "_has_surrogates",
    "HeaderRegistry",
    "raw_data_manager",
    "EmailMessage",
    "__all__",
    "linesep_splitter",
    "EmailPolicy",
    "default",
    "strict",
    "SMTP",
    "HTTP",
    "SMTPUTF8",
];

/// The docstring of a native `email.policy` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    if !registry_key.starts_with("email.policy.") {
        return None;
    }
    docs::callable_doc(registry_key)
}

/// `__text_signature__` of the class methods (what `inspect.signature`
/// reports for the source's `def`s).
pub(crate) fn native_attr(registry_key: &str, name: &str) -> Option<Value> {
    if name != "__text_signature__" || !registry_key.starts_with("email.policy.") {
        return None;
    }
    docs::text_signature(registry_key).map(Value::string)
}

/// `policy.clone(**kw)`.
fn clone_with(interp: &mut Interpreter, policy: &Value, kw: &[(&str, Value)]) -> Result<Value> {
    let clone = interp.get_attr(policy, "clone")?;
    call_kw(interp, clone, &[], kw)
}

/// Bind what `Lib/email/policy.py` gets from its imports and module-level
/// statements, and put the namespace in CPython's order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    api::install(module);
    // import re, sys
    let re = interp.load_module("re")?;
    let sys = interp.load_module("sys")?;
    // from email._policybase import Policy, Compat32, compat32,
    //     _extend_docstrings
    let policy = module_attr(interp, "email._policybase", "Policy")?;
    let compat32_class = module_attr(interp, "email._policybase", "Compat32")?;
    let compat32 = module_attr(interp, "email._policybase", "compat32")?;
    let extend_docstrings = module_attr(interp, "email._policybase", "_extend_docstrings")?;
    // from email.utils import _has_surrogates
    let has_surrogates = module_attr(interp, "email.utils", "_has_surrogates")?;
    // from email.headerregistry import HeaderRegistry as HeaderRegistry
    let header_registry = module_attr(interp, "email.headerregistry", "HeaderRegistry")?;
    // from email.contentmanager import raw_data_manager
    let raw_data_manager = module_attr(interp, "email.contentmanager", "raw_data_manager")?;
    // from email.message import EmailMessage
    let email_message = module_attr(interp, "email.message", "EmailMessage")?;

    let compile = interp.get_attr(&re, "compile")?;
    let linesep_splitter = call(interp, compile, &[s(r"\n|\r")])?;

    // `@_extend_docstrings class EmailPolicy(Policy)` with the class
    // attributes `message_factory`, `header_factory` and `content_manager`.
    let abc = interp.load_module("abc")?;
    let abc_meta_value = interp.get_attr(&abc, "ABCMeta")?;
    let update_abstractmethods = interp.get_attr(&abc, "update_abstractmethods")?;
    let email_policy = module
        .borrow()
        .attrs
        .get("EmailPolicy")
        .cloned()
        .ok_or_else(|| PyError::runtime("email.policy: missing EmailPolicy".into()))?;
    let (ValueKind::PyClass(email_policy_class), ValueKind::PyClass(policy_class)) =
        (email_policy.kind(), policy.kind())
    else {
        return Err(PyError::runtime(
            "email.policy: Policy / EmailPolicy are not classes".into(),
        ));
    };
    let ValueKind::PyClass(abc_meta) = abc_meta_value.kind() else {
        return Err(PyError::runtime(
            "email.policy: abc.ABCMeta is not a class".into(),
        ));
    };
    crate::builtin_modules::macros::link_class_bases(
        email_policy_class,
        vec![Rc::clone(policy_class)],
    );
    let header_factory = call(interp, header_registry.clone(), &[])?;
    {
        let mut class = email_policy_class.borrow_mut();
        class.metatype = Some(Rc::clone(abc_meta));
        class.attrs.insert(
            "__abstractmethods__".to_string(),
            pyrust_builtins::frozenset::frozenset(PySet::default()),
        );
        class.attrs.insert(
            "_abc_impl".to_string(),
            crate::builtin_modules::abc::new_abc_impl(),
        );
        class
            .attrs
            .insert("message_factory".to_string(), email_message.clone());
        class
            .attrs
            .insert("header_factory".to_string(), header_factory);
        class
            .attrs
            .insert("content_manager".to_string(), raw_data_manager.clone());
        class.bump_mutation_version();
    }
    call(
        interp,
        update_abstractmethods,
        std::slice::from_ref(&email_policy),
    )?;

    // The globals the methods read must exist before the first instance.
    {
        let mut m = module.borrow_mut();
        let all = Value::list(ALL.iter().map(|name| Value::string(*name)).collect());
        for (name, value) in [
            ("__doc__", Value::string(docs::POLICY_MODULE_DOC)),
            ("re", re),
            ("sys", sys),
            ("Policy", policy),
            ("Compat32", compat32_class),
            ("compat32", compat32),
            ("_extend_docstrings", extend_docstrings),
            ("_has_surrogates", has_surrogates),
            ("HeaderRegistry", header_registry),
            ("raw_data_manager", raw_data_manager),
            ("EmailMessage", email_message),
            ("__all__", all),
            ("linesep_splitter", linesep_splitter),
        ] {
            m.insert_attr(name.to_string(), value);
        }
    }

    // default = EmailPolicy()
    // # Make the default policy use the class default header_factory
    // del default.header_factory
    let default = call(interp, email_policy.clone(), &[])?;
    interp.delete_attr(default.clone(), "header_factory")?;
    let strict = clone_with(interp, &default, &[("raise_on_defect", Value::bool_(true))])?;
    let smtp = clone_with(interp, &default, &[("linesep", s("\r\n"))])?;
    let http = clone_with(
        interp,
        &default,
        &[("linesep", s("\r\n")), ("max_line_length", Value::none())],
    )?;
    let smtputf8 = clone_with(interp, &smtp, &[("utf8", Value::bool_(true))])?;

    let mut m = module.borrow_mut();
    for (name, value) in [
        ("default", default),
        ("strict", strict),
        ("SMTP", smtp),
        ("HTTP", http),
        ("SMTPUTF8", smtputf8),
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

    class EmailPolicy {
        constants {
            "__doc__" => Value::string(docs::EMAIL_POLICY_DOC),
            "utf8" => Value::bool_(false),
            "refold_source" => Value::string("long"),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varkwargs] kw: IndexMap<String, Value>,
        ) -> Result<Value> {
            api::init(_interp, self_val.0, &kw)
        }

        fn header_max_count(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
        ) -> Result<Value> {
            api::header_max_count(_interp, self_val.0, &name.0)
        }

        fn header_source_parse(
            #[positional_only] _self_val: PyValueRef<'_>,
            sourcelines: PyValue,
        ) -> Result<Value> {
            crate::builtin_modules::email_policybase::api::header_source_parse(
                _interp,
                &sourcelines.0,
            )
        }

        fn header_store_parse(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            api::header_store_parse(_interp, self_val.0, &name.0, &value.0)
        }

        fn header_fetch_parse(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            api::header_fetch_parse(_interp, self_val.0, &name.0, &value.0)
        }

        fn fold(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            api::fold(_interp, self_val.0, &name.0, &value.0)
        }

        fn fold_binary(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            api::fold_binary(_interp, self_val.0, &name.0, &value.0)
        }

        fn _fold(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            value: PyValue,
            #[default(false.into())] refold_binary: PyBool,
        ) -> Result<Value> {
            api::fold_impl(_interp, self_val.0, &name.0, &value.0, refold_binary.0)
        }
    }
}
