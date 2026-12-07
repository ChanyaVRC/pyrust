// `importlib.metadata._adapters` — 100% native-Rust port of CPython 3.12.3's
// `Lib/importlib/metadata/_adapters.py` (issue #3975).

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::Result;
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, PySet, Value, ValueKind};

const MULTIPLE_USE_KEYS: &[&str] = &[
    "Classifier",
    "Obsoletes-Dist",
    "Platform",
    "Project-URL",
    "Provides-Dist",
    "Provides-Extra",
    "Requires-Dist",
    "Requires-External",
    "Supported-Platform",
    "Dynamic",
];

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let functools_mod = interp.load_module("functools")?;
    let warnings_mod = interp.load_module("warnings")?;
    let re_mod = interp.load_module("re")?;
    let textwrap_mod = interp.load_module("textwrap")?;
    let email_mod = interp.load_module("email")?;
    let email_msg_mod = interp.load_module("email.message")?;
    let email_msg_cls = interp.get_attr(&email_msg_mod, "Message")?;

    let text_mod = interp.load_module("importlib.metadata._text")?;
    let folded_case = interp.get_attr(&text_mod, "FoldedCase")?;

    // Build `_warn = functools.partial(warnings.warn, ..., DeprecationWarning, stacklevel=2)`.
    let partial_fn = interp.get_attr(&functools_mod, "partial")?;
    let warn_fn = interp.get_attr(&warnings_mod, "warn")?;
    let dep_warn = crate::interpreter::lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    let warn_partial = interp.call_function_expanded(
        partial_fn,
        &[
            ExpandedCallArg {
                name: None,
                value: warn_fn,
            },
            ExpandedCallArg {
                name: None,
                value: Value::string(
                    "Implicit None on return values is deprecated and will raise KeyErrors.",
                ),
            },
            ExpandedCallArg {
                name: None,
                value: dep_warn,
            },
            ExpandedCallArg {
                name: Some("stacklevel".to_string()),
                value: Value::int(2),
            },
        ],
    )?;

    // Build `Message.multiple_use_keys` set of `FoldedCase` instances and link `email.message.Message` base.
    let muk_set = Value::set(PySet::default());
    let add_fn = interp.get_attr(&muk_set, "add")?;
    for &k in MULTIPLE_USE_KEYS {
        let fc = call_pos(interp, folded_case.clone(), &[Value::string(k)])?;
        call_pos(interp, add_fn.clone(), &[fc])?;
    }

    let msg_opt = module.borrow().get_attr_value("Message");
    if let (Some(msg_val), ValueKind::PyClass(base_rc)) = (msg_opt, email_msg_cls.kind())
        && let ValueKind::PyClass(msg_rc) = msg_val.kind()
    {
        link_class_bases(msg_rc, vec![Rc::clone(base_rc)]);
        msg_rc
            .borrow_mut()
            .attrs
            .insert("multiple_use_keys".to_string(), muk_set);
        msg_rc.borrow_mut().bump_mutation_version();
    }

    let mut m = module.borrow_mut();
    m.insert_attr("functools".to_string(), functools_mod);
    m.insert_attr("warnings".to_string(), warnings_mod);
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("textwrap".to_string(), textwrap_mod);
    m.insert_attr("email".to_string(), email_mod);
    m.insert_attr("FoldedCase".to_string(), folded_case);
    m.insert_attr("_warn".to_string(), warn_partial);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("importlib.metadata"),
    }

    class Message {
        fn __new__(#[positional_only] cls: PyValueRef<'_>, orig: PyValue) -> Result<Value> {
            let email_msg_mod = _interp.load_module("email.message")?;
            let base_cls = _interp.get_attr(&email_msg_mod, "Message")?;
            let obj_new = _interp.get_attr(&base_cls, "__new__")?;
            let res = call_pos(_interp, obj_new, std::slice::from_ref(cls.0))?;
            if let Ok(orig_vars) = _interp.get_attr(&orig.0, "__dict__")
                && let Ok(items_fn) = _interp.get_attr(&orig_vars, "items")
                && let Ok(items_val) = call_pos(_interp, items_fn, &[])
                && let Ok(pairs) = _interp.collect_iterable(&items_val)
            {
                for pair in pairs {
                    if let Ok(kv) = _interp.collect_iterable(&pair)
                        && kv.len() == 2
                        && let Some(k) = kv[0].as_str()
                    {
                        let _ = _interp.assign_attr(res.clone(), k, kv[1].clone());
                    }
                }
            }
            Ok(res)
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: Vec<Value>,
            #[varkwargs] _kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            let repair_fn = _interp.get_attr(self_val.0, "_repair_headers")?;
            let headers = call_pos(_interp, repair_fn, &[])?;
            _interp.assign_attr(self_val.0.clone(), "_headers", headers)?;
            Ok(Value::none())
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let email_msg_mod = _interp.load_module("email.message")?;
            let base_cls = _interp.get_attr(&email_msg_mod, "Message")?;
            let base_iter = _interp.get_attr(&base_cls, "__iter__")?;
            call_pos(_interp, base_iter, std::slice::from_ref(self_val.0))
        }

        fn __getitem__(#[positional_only] self_val: PyValueRef<'_>, item: PyValue) -> Result<Value> {
            let email_msg_mod = _interp.load_module("email.message")?;
            let base_cls = _interp.get_attr(&email_msg_mod, "Message")?;
            let base_gi = _interp.get_attr(&base_cls, "__getitem__")?;
            let res = call_pos(_interp, base_gi, &[self_val.0.clone(), item.0])?;
            if res.is_none()
                && let Ok(adapt_mod) = _interp.load_module("importlib.metadata._adapters")
                && let Ok(warn_fn) = _interp.get_attr(&adapt_mod, "_warn")
            {
                let _ = call_pos(_interp, warn_fn, &[]);
            }
            Ok(res)
        }

        fn _repair_headers(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let textwrap_mod = _interp.load_module("textwrap")?;
            let dedent_fn = _interp.get_attr(&textwrap_mod, "dedent")?;
            let raw_headers = _interp
                .get_attr(self_val.0, "_headers")
                .unwrap_or_else(|_| Value::list(Vec::new()));
            let pairs = _interp.collect_iterable(&raw_headers)?;
            let mut out: Vec<Value> = Vec::with_capacity(pairs.len() + 1);
            for pair in pairs {
                let items = _interp.collect_iterable(&pair)?;
                if items.len() == 2 {
                    let key = items[0].clone();
                    let val = if let Some(s) = items[1].as_str() {
                        if !s.is_empty() && s.contains('\n') {
                            call_pos(_interp, dedent_fn.clone(), &[Value::string(format!("        {s}"))])?
                        } else {
                            items[1].clone()
                        }
                    } else {
                        items[1].clone()
                    };
                    out.push(Value::tuple(vec![key, val]));
                }
            }
            if let Ok(payload_attr) = _interp.get_attr(self_val.0, "_payload")
                && _interp.truthy_value(&payload_attr)?
            {
                let get_payload = _interp.get_attr(self_val.0, "get_payload")?;
                let payload = call_pos(_interp, get_payload, &[])?;
                out.push(Value::tuple(vec![Value::string("Description"), payload]));
            }
            Ok(Value::list(out))
        }

        #[getter]
        fn json(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let text_mod = _interp.load_module("importlib.metadata._text")?;
            let folded_cls = _interp.get_attr(&text_mod, "FoldedCase")?;
            let muk = _interp.get_attr(self_val.0, "multiple_use_keys")?;
            let muk_contains = _interp.get_attr(&muk, "__contains__")?;
            let get_all = _interp.get_attr(self_val.0, "get_all")?;
            let keys = _interp.collect_iterable(self_val.0)?;

            let mut out = PyDict::default();
            for k in keys {
                let fk = call_pos(_interp, folded_cls.clone(), &[k])?;
                let is_multi = call_pos(_interp, muk_contains.clone(), std::slice::from_ref(&fk))?;
                let raw_k = call_pos(_interp, Value::builtin_function("str"), &[fk])?;
                let raw_k_str = raw_k.as_str().unwrap_or_default().to_string();
                let mut val = if _interp.truthy_value(&is_multi)? {
                    call_pos(_interp, get_all.clone(), &[Value::string(&raw_k_str)])?
                } else {
                    let gi = _interp.get_attr(self_val.0, "__getitem__")?;
                    call_pos(_interp, gi, &[Value::string(&raw_k_str)])?
                };
                let lower_k = raw_k_str.to_ascii_lowercase();
                if lower_k == "keywords"
                    && let Some(vs) = val.as_str()
                {
                    let parts: Vec<Value> = vs.split_whitespace().map(Value::string).collect();
                    val = Value::list(parts);
                }
                let tk = lower_k.replace('-', "_");
                out.insert(PyKey::str_from(&tk), val);
            }
            Ok(Value::dict(out))
        }
    }
}
