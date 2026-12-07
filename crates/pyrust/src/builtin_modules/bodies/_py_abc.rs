// `_py_abc` module — native Rust implementation of CPython 3.12.3's pure-Python
// reference ABC implementation (`Lib/_py_abc.py`), issue #3974.
//
// Exposes `ABCMeta`, `get_cache_token`, and `WeakSet`. Unlike `_abc` / `abc`,
// classes created with `_py_abc.ABCMeta` store their registry and caches in
// live `_weakrefset.WeakSet` attributes (`_abc_registry`, `_abc_cache`,
// `_abc_negative_cache`) and an integer `_abc_negative_cache_version` backed by
// `ABCMeta._abc_invalidation_counter`, matching CPython 3.12.3 `Lib/_py_abc.py`.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, c3_linearize_classes, class_is_subclass_of, render_value_repr,
    type_class_singleton, value_class, value_type_name_str, values_are_identical,
};
use crate::value::{PyClass, PyModule, Value, ValueKind};

type ClassRc = Rc<RefCell<PyClass>>;

const PY_ABC_META_NEW_FN: &str = "_py_abc.ABCMeta.__new__";

const ABC_META_DOC: &str = "Metaclass for defining Abstract Base Classes (ABCs).\n\n    \
Use this metaclass to create an ABC.  An ABC can be subclassed\n    \
directly, and then acts as a mix-in class.  You can also register\n    \
unrelated concrete classes (even built-in classes) and unrelated\n    \
ABCs as 'virtual subclasses' -- these and their descendants will\n    \
be considered subclasses of the registering ABC by the built-in\n    \
issubclass() function, but the registering ABC won't show up in\n    \
their MRO (Method Resolution Order) nor will method\n    \
implementations defined by the registering ABC be callable (not\n    \
even via super()).\n    ";

#[inline]
fn positional(value: Value) -> ExpandedCallArg {
    ExpandedCallArg { name: None, value }
}

fn optional_attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<Option<Value>> {
    match interp.get_attr(target, name) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.class_name_is("AttributeError") => Ok(None),
        Err(error) => Err(error),
    }
}

fn py_abc_meta_class(interp: &mut Interpreter) -> Result<Value> {
    let mod_val = interp.load_module("_py_abc")?;
    interp.get_attr(&mod_val, "ABCMeta")
}

fn current_invalidation_counter(interp: &mut Interpreter) -> Result<Value> {
    let meta = py_abc_meta_class(interp)?;
    interp.get_attr(&meta, "_abc_invalidation_counter")
}

fn bump_invalidation_counter(interp: &mut Interpreter) -> Result<()> {
    let meta = py_abc_meta_class(interp)?;
    let current = interp.get_attr(&meta, "_abc_invalidation_counter")?;
    let next = if let Some(n) = current.as_int() {
        Value::int(n.saturating_add(1))
    } else {
        let add = interp.get_attr(&current, "__add__")?;
        interp.call_function_expanded(add, &[positional(Value::int(1))])?
    };
    interp.assign_attr(meta, "_abc_invalidation_counter", next)
}

fn new_weakset(interp: &mut Interpreter) -> Result<Value> {
    let ws_mod = interp.load_module("_weakrefset")?;
    let ws_cls = interp.get_attr(&ws_mod, "WeakSet")?;
    interp.call_function_expanded(ws_cls, &[])
}

fn weakset_contains(interp: &mut Interpreter, ws: &Value, item: &Value) -> Result<bool> {
    let contains = interp.get_attr(ws, "__contains__")?;
    let res = interp.call_function_expanded(contains, &[positional(item.clone())])?;
    interp.truthy_value(&res)
}

fn weakset_add(interp: &mut Interpreter, ws: &Value, item: &Value) -> Result<()> {
    let add = interp.get_attr(ws, "add")?;
    interp.call_function_expanded(add, &[positional(item.clone())])?;
    Ok(())
}

fn weakset_clear(interp: &mut Interpreter, ws: &Value) -> Result<()> {
    let clear = interp.get_attr(ws, "clear")?;
    interp.call_function_expanded(clear, &[])?;
    Ok(())
}

fn is_class(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if matches!(
        value.kind(),
        ValueKind::PyClass(_) | ValueKind::BuiltinFunction(_)
    ) {
        return Ok(true);
    }
    let result = interp.call_function_expanded(
        Value::builtin_function("isinstance"),
        &[
            positional(value.clone()),
            positional(Value::py_class(type_class_singleton())),
        ],
    )?;
    interp.truthy_value(&result)
}

fn is_subclass(interp: &mut Interpreter, class: &Value, classinfo: &Value) -> Result<bool> {
    let result = interp.call_function_expanded(
        Value::builtin_function("issubclass"),
        &[positional(class.clone()), positional(classinfo.clone())],
    )?;
    interp.truthy_value(&result)
}

fn is_direct_subclass(interp: &mut Interpreter, subclass: &Value, class: &ClassRc) -> Result<bool> {
    if let ValueKind::PyClass(sub_rc) = subclass.kind() {
        return Ok(class_is_subclass_of(sub_rc, class));
    }
    let Some(mro) = optional_attr(interp, subclass, "__mro__")? else {
        return Ok(false);
    };
    Ok(interp
        .collect_iterable(&mro)?
        .iter()
        .any(|entry| matches!(entry.kind(), ValueKind::PyClass(e) if Rc::ptr_eq(e, class))))
}

fn values_eq(interp: &mut Interpreter, lhs: &Value, rhs: &Value) -> Result<bool> {
    if let (Some(a), Some(b)) = (lhs.as_int(), rhs.as_int()) {
        return Ok(a == b);
    }
    let eq = interp.get_attr(lhs, "__eq__")?;
    let res = interp.call_function_expanded(eq, &[positional(rhs.clone())])?;
    interp.truthy_value(&res)
}

fn values_lt(interp: &mut Interpreter, lhs: &Value, rhs: &Value) -> Result<bool> {
    if let (Some(a), Some(b)) = (lhs.as_int(), rhs.as_int()) {
        return Ok(a < b);
    }
    let lt = interp.get_attr(lhs, "__lt__")?;
    let res = interp.call_function_expanded(lt, &[positional(rhs.clone())])?;
    interp.truthy_value(&res)
}

fn call_subclasscheck(interp: &mut Interpreter, cls: &Value, subclass: Value) -> Result<Value> {
    let hook = interp.get_attr(cls, "__subclasscheck__")?;
    interp.call_function_expanded(hook, &[positional(subclass)])
}

fn py_abc_meta_new(
    interp: &mut Interpreter,
    mcls: &Value,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let ValueKind::PyClass(metaclass) = mcls.kind() else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "ABCMeta.__new__(X): X is not a type object ({})",
                value_type_name_str(mcls)
            ),
        ));
    };

    let defining_class = c3_linearize_classes(metaclass).into_iter().find(|class| {
        matches!(
            class.borrow().attrs.get("__new__").map(Value::kind),
            Some(ValueKind::BuiltinFunction(name)) if name == PY_ABC_META_NEW_FN
        )
    });
    let next_new = match defining_class {
        Some(defining_class) => interp.get_attr(
            &Value::super_proxy_class(defining_class, Rc::clone(metaclass)),
            "__new__",
        )?,
        None => Value::builtin_function("type.__new__"),
    };
    let mut call_args: Vec<ExpandedCallArg> = Vec::with_capacity(1 + args.len() + kwargs.len());
    call_args.push(positional(mcls.clone()));
    call_args.extend(args.iter().cloned().map(positional));
    call_args.extend(kwargs.into_iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name),
        value,
    }));
    let class_value = interp.call_function_expanded(next_new, &call_args)?;

    if let ValueKind::PyClass(class_rc) = class_value.kind() {
        let class_rc = Rc::clone(class_rc);
        crate::builtin_modules::abc::compute_protocol_abstract_methods(interp, &class_rc)?;
        let registry = new_weakset(interp)?;
        let cache = new_weakset(interp)?;
        let neg_cache = new_weakset(interp)?;
        let counter = current_invalidation_counter(interp)?;
        interp.assign_attr(class_value.clone(), "_abc_registry", registry)?;
        interp.assign_attr(class_value.clone(), "_abc_cache", cache)?;
        interp.assign_attr(class_value.clone(), "_abc_negative_cache", neg_cache)?;
        interp.assign_attr(class_value.clone(), "_abc_negative_cache_version", counter)?;
    }
    Ok(class_value)
}

fn py_abc_register(interp: &mut Interpreter, cls: &Value, subclass: &Value) -> Result<Value> {
    if !is_class(interp, subclass)? {
        return Err(PyError::named("TypeError", "Can only register classes"));
    }
    if is_subclass(interp, subclass, cls)? {
        return Ok(subclass.clone());
    }
    if is_subclass(interp, cls, subclass)? {
        return Err(PyError::named(
            "RuntimeError",
            "Refusing to create an inheritance cycle",
        ));
    }
    let registry = interp.get_attr(cls, "_abc_registry")?;
    weakset_add(interp, &registry, subclass)?;
    bump_invalidation_counter(interp)?;
    Ok(subclass.clone())
}

fn py_abc_instancecheck(interp: &mut Interpreter, cls: &Value, instance: &Value) -> Result<Value> {
    let subclass = interp.get_attr(instance, "__class__")?;
    let cache = interp.get_attr(cls, "_abc_cache")?;
    if weakset_contains(interp, &cache, &subclass)? {
        return Ok(Value::bool_(true));
    }
    let subtype = value_class(instance);
    if values_are_identical(&subtype, &subclass) {
        let neg_version = interp.get_attr(cls, "_abc_negative_cache_version")?;
        let counter = current_invalidation_counter(interp)?;
        if values_eq(interp, &neg_version, &counter)? {
            let neg_cache = interp.get_attr(cls, "_abc_negative_cache")?;
            if weakset_contains(interp, &neg_cache, &subclass)? {
                return Ok(Value::bool_(false));
            }
        }
        return call_subclasscheck(interp, cls, subclass);
    }
    let r1 = call_subclasscheck(interp, cls, subclass)?;
    if interp.truthy_value(&r1)? {
        return Ok(Value::bool_(true));
    }
    let r2 = call_subclasscheck(interp, cls, subtype)?;
    Ok(Value::bool_(interp.truthy_value(&r2)?))
}

fn py_abc_subclasscheck(interp: &mut Interpreter, cls: &Value, subclass: &Value) -> Result<Value> {
    if !is_class(interp, subclass)? {
        return Err(PyError::named(
            "TypeError",
            "issubclass() arg 1 must be a class",
        ));
    }
    let cache = interp.get_attr(cls, "_abc_cache")?;
    if weakset_contains(interp, &cache, subclass)? {
        return Ok(Value::bool_(true));
    }
    let neg_version = interp.get_attr(cls, "_abc_negative_cache_version")?;
    let counter = current_invalidation_counter(interp)?;
    if values_lt(interp, &neg_version, &counter)? {
        let fresh_neg = new_weakset(interp)?;
        interp.assign_attr(cls.clone(), "_abc_negative_cache", fresh_neg)?;
        interp.assign_attr(cls.clone(), "_abc_negative_cache_version", counter)?;
    } else {
        let neg_cache = interp.get_attr(cls, "_abc_negative_cache")?;
        if weakset_contains(interp, &neg_cache, subclass)? {
            return Ok(Value::bool_(false));
        }
    }

    // Check the subclass hook.
    let hook = interp.get_attr(cls, "__subclasshook__")?;
    let ok = interp.call_function_expanded(hook, &[positional(subclass.clone())])?;
    match ok.kind() {
        ValueKind::Bool(verdict) => {
            if verdict {
                let cache = interp.get_attr(cls, "_abc_cache")?;
                weakset_add(interp, &cache, subclass)?;
            } else {
                let neg_cache = interp.get_attr(cls, "_abc_negative_cache")?;
                weakset_add(interp, &neg_cache, subclass)?;
            }
            return Ok(Value::bool_(verdict));
        }
        ValueKind::NotImplemented => {}
        _ => {
            return Err(PyError::named("AssertionError", ""));
        }
    }

    // Direct subclass check.
    if let ValueKind::PyClass(class_rc) = cls.kind()
        && is_direct_subclass(interp, subclass, class_rc)?
    {
        let cache = interp.get_attr(cls, "_abc_cache")?;
        weakset_add(interp, &cache, subclass)?;
        return Ok(Value::bool_(true));
    }

    // Registered virtual subclasses (recursive).
    let registry = interp.get_attr(cls, "_abc_registry")?;
    let registered = interp.collect_iterable(&registry)?;
    for rcls in registered {
        if is_subclass(interp, subclass, &rcls)? {
            let cache = interp.get_attr(cls, "_abc_cache")?;
            weakset_add(interp, &cache, subclass)?;
            return Ok(Value::bool_(true));
        }
    }

    // Subclasses of subclasses (recursive).
    let subclasses_fn = interp.get_attr(cls, "__subclasses__")?;
    let subclasses = interp.call_function_expanded(subclasses_fn, &[])?;
    let items = interp.collect_iterable(&subclasses)?;
    for scls in items {
        if is_subclass(interp, subclass, &scls)? {
            let cache = interp.get_attr(cls, "_abc_cache")?;
            weakset_add(interp, &cache, subclass)?;
            return Ok(Value::bool_(true));
        }
    }

    let neg_cache = interp.get_attr(cls, "_abc_negative_cache")?;
    weakset_add(interp, &neg_cache, subclass)?;
    Ok(Value::bool_(false))
}

fn py_abc_dump_registry(
    interp: &mut Interpreter,
    cls: &Value,
    file: Option<Value>,
) -> Result<Value> {
    let module_name = match optional_attr(interp, cls, "__module__")? {
        Some(m) => match m.as_str() {
            Some(s) => s.to_string(),
            None => render_value_repr(interp, &m)?,
        },
        None => String::new(),
    };
    let qualname = match optional_attr(interp, cls, "__qualname__")? {
        Some(q) => match q.as_str() {
            Some(s) => s.to_string(),
            None => render_value_repr(interp, &q)?,
        },
        None => String::new(),
    };
    let counter = current_invalidation_counter(interp)?;
    let counter_str = render_value_repr(interp, &counter)?;
    let ws_mod = interp.load_module("_weakrefset")?;
    let ws_cls = interp.get_attr(&ws_mod, "WeakSet")?;

    let mut lines = vec![
        format!("Class: {module_name}.{qualname}"),
        format!("Inv. counter: {counter_str}"),
    ];
    if let ValueKind::PyClass(class_rc) = cls.kind() {
        let abc_keys: Vec<String> = class_rc
            .borrow()
            .attrs
            .keys()
            .filter(|k| k.starts_with("_abc_"))
            .cloned()
            .collect();
        for name in abc_keys {
            let mut value = interp.get_attr(cls, &name)?;
            let is_ws = interp.call_function_expanded(
                Value::builtin_function("isinstance"),
                &[positional(value.clone()), positional(ws_cls.clone())],
            )?;
            if interp.truthy_value(&is_ws)? {
                value = interp
                    .call_function_expanded(Value::builtin_function("set"), &[positional(value)])?;
            }
            let rendered = render_value_repr(interp, &value)?;
            lines.push(format!("{name}: {rendered}"));
        }
    }

    let print = Value::builtin_function("print");
    for line in lines {
        let mut call_args = vec![positional(Value::string(line))];
        if let Some(f) = &file {
            call_args.push(ExpandedCallArg {
                name: Some("file".into()),
                value: f.clone(),
            });
        }
        interp.call_function_expanded(print.clone(), &call_args)?;
    }
    Ok(Value::none())
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let ws_mod = interp.load_module("_weakrefset")?;
    let ws_cls = interp.get_attr(&ws_mod, "WeakSet")?;
    module
        .borrow_mut()
        .insert_attr("WeakSet".to_string(), ws_cls);
    Ok(())
}

pyrust_module! {
    /// Returns the current ABC cache token.
    fn get_cache_token() -> Result<Value> {
        current_invalidation_counter(_interp)
    }

    class ABCMeta("type") {
        constants {
            "__doc__" => Value::string(ABC_META_DOC),
            "_abc_invalidation_counter" => Value::int(0),
        }

        fn __new__(
            #[positional_only] mcls: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            py_abc_meta_new(_interp, mcls.0, args, kwargs)
        }

        fn register(
            #[positional_only] cls: PyValueRef<'_>,
            subclass: PyValue,
        ) -> Result<Value> {
            py_abc_register(_interp, cls.0, &subclass.0)
        }

        fn _dump_registry(
            #[positional_only] cls: PyValueRef<'_>,
            #[default(None)] file: Option<PyValue>,
        ) -> Result<Value> {
            py_abc_dump_registry(
                _interp,
                cls.0,
                file.map(|f| f.0).filter(|f| !f.is_none()),
            )
        }

        fn _abc_registry_clear(#[positional_only] cls: PyValueRef<'_>) -> Result<Value> {
            let registry = _interp.get_attr(cls.0, "_abc_registry")?;
            weakset_clear(_interp, &registry)?;
            Ok(Value::none())
        }

        fn _abc_caches_clear(#[positional_only] cls: PyValueRef<'_>) -> Result<Value> {
            let cache = _interp.get_attr(cls.0, "_abc_cache")?;
            let neg_cache = _interp.get_attr(cls.0, "_abc_negative_cache")?;
            weakset_clear(_interp, &cache)?;
            weakset_clear(_interp, &neg_cache)?;
            Ok(Value::none())
        }

        fn __instancecheck__(
            #[positional_only] cls: PyValueRef<'_>,
            instance: PyValue,
        ) -> Result<Value> {
            py_abc_instancecheck(_interp, cls.0, &instance.0)
        }

        fn __subclasscheck__(
            #[positional_only] cls: PyValueRef<'_>,
            subclass: PyValue,
        ) -> Result<Value> {
            py_abc_subclasscheck(_interp, cls.0, &subclass.0)
        }
    }
}
