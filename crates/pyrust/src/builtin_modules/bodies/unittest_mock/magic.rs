//! Magic-method support: the CPython 3.12.3 magic-name tables,
//! `MagicMixin` / `MagicProxy`, `_set_return_value` and the default
//! `__eq__` / `__ne__` / `__iter__` / `__aiter__` side effects.

use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyKey, PySet, Value};

use super::functions::{Closure, make_function};
use super::support::{
    Sig, attr, bare_instance, bind, builtin, call_method, dict_get, dict_item, dict_set, getattr,
    getattr_opt, is_default, method0, self_and_rest, setattr, state, str_of, to_vec, type_rc,
};

/// `magic_methods` (the string CPython splits into `_magics`).
pub(super) const MAGIC_METHODS: &str = "lt le gt ge eq ne getitem setitem delitem len contains iter hash str sizeof enter exit divmod rdivmod neg pos abs invert complex int float index round trunc floor ceil bool next fspath aiter ";

/// `numerics`.
pub(super) const NUMERICS: &str =
    "add sub mul matmul truediv floordiv mod lshift rshift and xor or pow";

/// `_magics`: every `__name__` from `magic_methods`, `numerics`, `inplace`
/// and `right`.
pub(super) const MAGICS: &[&str] = &[
    "__abs__",
    "__add__",
    "__aiter__",
    "__and__",
    "__bool__",
    "__ceil__",
    "__complex__",
    "__contains__",
    "__delitem__",
    "__divmod__",
    "__enter__",
    "__eq__",
    "__exit__",
    "__float__",
    "__floor__",
    "__floordiv__",
    "__fspath__",
    "__ge__",
    "__getitem__",
    "__gt__",
    "__hash__",
    "__iadd__",
    "__iand__",
    "__ifloordiv__",
    "__ilshift__",
    "__imatmul__",
    "__imod__",
    "__imul__",
    "__index__",
    "__int__",
    "__invert__",
    "__ior__",
    "__ipow__",
    "__irshift__",
    "__isub__",
    "__iter__",
    "__itruediv__",
    "__ixor__",
    "__le__",
    "__len__",
    "__lshift__",
    "__lt__",
    "__matmul__",
    "__mod__",
    "__mul__",
    "__ne__",
    "__neg__",
    "__next__",
    "__or__",
    "__pos__",
    "__pow__",
    "__radd__",
    "__rand__",
    "__rdivmod__",
    "__rfloordiv__",
    "__rlshift__",
    "__rmatmul__",
    "__rmod__",
    "__rmul__",
    "__ror__",
    "__round__",
    "__rpow__",
    "__rrshift__",
    "__rshift__",
    "__rsub__",
    "__rtruediv__",
    "__rxor__",
    "__setitem__",
    "__sizeof__",
    "__str__",
    "__sub__",
    "__truediv__",
    "__trunc__",
    "__xor__",
];

/// `_non_defaults`.
pub(super) const NON_DEFAULTS: &[&str] = &[
    "__delete__",
    "__dir__",
    "__format__",
    "__get__",
    "__getformat__",
    "__getinitargs__",
    "__getnewargs__",
    "__getnewargs_ex__",
    "__getstate__",
    "__missing__",
    "__reduce__",
    "__reduce_ex__",
    "__repr__",
    "__reversed__",
    "__set__",
    "__setstate__",
    "__subclasses__",
];

/// `_async_method_magics`.
pub(super) const ASYNC_METHOD_MAGICS: &[&str] = &["__aenter__", "__aexit__", "__anext__"];

/// `_sync_async_magics`.
pub(super) const SYNC_ASYNC_MAGICS: &[&str] = &["__aiter__"];

/// `_unsupported_magics`.
pub(super) const UNSUPPORTED_MAGICS: &[&str] = &[
    "__del__",
    "__getattr__",
    "__init__",
    "__instancecheck__",
    "__new__",
    "__prepare__",
    "__setattr__",
    "__subclasscheck__",
];

/// `_all_sync_magics = _magics | _non_defaults`.
pub(super) static ALL_SYNC_MAGICS: SyncMagics = SyncMagics;

/// Membership view over `_magics | _non_defaults`.
pub(super) struct SyncMagics;

impl SyncMagics {
    pub(super) fn contains(&self, name: &&str) -> bool {
        MAGICS.contains(name) || NON_DEFAULTS.contains(name)
    }
}

/// `name in _all_magics`.
pub(super) fn is_all_magic(name: &str) -> bool {
    MAGICS.contains(&name)
        || NON_DEFAULTS.contains(&name)
        || ASYNC_METHOD_MAGICS.contains(&name)
        || SYNC_ASYNC_MAGICS.contains(&name)
}

/// `name in _unsupported_magics`.
pub(super) fn is_unsupported_magic(name: &str) -> bool {
    UNSUPPORTED_MAGICS.contains(&name)
}

/// A Python `set` of `str`s.
pub(super) fn str_set(names: &[&[&str]]) -> Result<Value> {
    let set = Value::set(PySet::default());
    for group in names {
        for name in *group {
            set.set_add(PyKey::str_from(name))?;
        }
    }
    Ok(set)
}

/// `_return_values`, as installed on the module.
pub(super) fn return_values_dict() -> Result<Value> {
    let d = super::support::new_dict();
    let not_impl = Value::not_implemented();
    for name in ["__lt__", "__gt__", "__le__", "__ge__"] {
        super::support::dict_put(&d, name, not_impl.clone())?;
    }
    super::support::dict_put(&d, "__int__", Value::int(1))?;
    super::support::dict_put(&d, "__contains__", Value::bool_(false))?;
    super::support::dict_put(&d, "__len__", Value::int(0))?;
    super::support::dict_put(&d, "__exit__", Value::bool_(false))?;
    super::support::dict_put(&d, "__complex__", Value::complex(0.0, 1.0))?;
    super::support::dict_put(&d, "__float__", Value::float(1.0))?;
    super::support::dict_put(&d, "__bool__", Value::bool_(true))?;
    super::support::dict_put(&d, "__index__", Value::int(1))?;
    super::support::dict_put(&d, "__aexit__", Value::bool_(false))?;
    Ok(d)
}

// ---------------------------------------------------------------------------
// _get_method / _set_return_value
// ---------------------------------------------------------------------------

/// `_get_method(name, func)`: turn a callable into a real function.
pub(super) fn get_method(name: &str, func: Value) -> Result<Value> {
    make_function(
        Closure::Method { func },
        name,
        "_get_method.<locals>.method",
    )
}

pub(super) fn get_method_fn(args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_get_method", &["name", "func"]);
    let b = bind(&SIG, args)?;
    let name = str_of(&b.req(0)).unwrap_or_default();
    get_method(&name, b.req(1))
}

/// `_set_return_value(mock, method, name)`.
pub(super) fn set_return_value(
    interp: &mut Interpreter,
    mock: &Value,
    method: &Value,
    name: &str,
) -> Result<()> {
    let return_values = super::support::global("_return_values")?;
    let fixed = match dict_item(&return_values, name) {
        Some(v) => Some(v),
        None if return_values.as_dict().is_none() => {
            let default = state()?.default.clone();
            let v = method0(
                interp,
                &return_values,
                "get",
                &[Value::string(name), default],
            )?;
            (!is_default(&v)?).then_some(v)
        }
        None => None,
    };
    if let Some(fixed) = fixed.filter(|v| !is_default(v).unwrap_or(false)) {
        return setattr(interp, method, "return_value", fixed);
    }

    let calculated = match name {
        "__hash__" => Some(builtin(
            interp,
            "object.__hash__",
            std::slice::from_ref(mock),
        )?),
        "__str__" => Some(builtin(
            interp,
            "object.__str__",
            std::slice::from_ref(mock),
        )?),
        "__sizeof__" => Some(builtin(
            interp,
            "object.__sizeof__",
            std::slice::from_ref(mock),
        )?),
        "__fspath__" => {
            let type_name = super::support::type_name(mock);
            let mock_name = method0(interp, mock, "_extract_mock_name", &[])?;
            let mock_name = super::support::to_str(interp, &mock_name)?;
            let id = super::support::id_of(interp, mock)?;
            let id = super::support::to_str(interp, &id)?;
            Some(Value::string(format!("{type_name}/{mock_name}/{id}")))
        }
        _ => None,
    };
    if let Some(value) = calculated {
        return setattr(interp, method, "return_value", value);
    }

    let effector = match name {
        "__eq__" => Some((
            Closure::Eq { mock: mock.clone() },
            "__eq__",
            "_get_eq.<locals>.__eq__",
        )),
        "__ne__" => Some((
            Closure::Ne { mock: mock.clone() },
            "__ne__",
            "_get_ne.<locals>.__ne__",
        )),
        "__iter__" => Some((
            Closure::Iter { mock: mock.clone() },
            "__iter__",
            "_get_iter.<locals>.__iter__",
        )),
        "__aiter__" => Some((
            Closure::AsyncIter { mock: mock.clone() },
            "__aiter__",
            "_get_async_iter.<locals>.__aiter__",
        )),
        _ => None,
    };
    if let Some((closure, fn_name, qualname)) = effector {
        let effect = make_function(closure, fn_name, qualname)?;
        setattr(interp, method, "side_effect", effect)?;
    }
    Ok(())
}

pub(super) fn set_return_value_fn(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_set_return_value", &["mock", "method", "name"]);
    let b = bind(&SIG, args)?;
    let name = str_of(&b.req(2)).unwrap_or_default();
    set_return_value(interp, &b.req(0), &b.req(1), &name)?;
    Ok(Value::none())
}

/// `_get_eq(self)` / `_get_ne` / `_get_iter` / `_get_async_iter` as module
/// functions returning the closure.
pub(super) fn side_effect_factory(args: &[ExpandedCallArg], which: &'static str) -> Result<Value> {
    let sig = Sig::new(which, &["self"]);
    let mock = bind(&sig, args)?.req(0);
    let (closure, name, qualname) = match which {
        "_get_eq" => (Closure::Eq { mock }, "__eq__", "_get_eq.<locals>.__eq__"),
        "_get_ne" => (Closure::Ne { mock }, "__ne__", "_get_ne.<locals>.__ne__"),
        "_get_iter" => (
            Closure::Iter { mock },
            "__iter__",
            "_get_iter.<locals>.__iter__",
        ),
        _ => (
            Closure::AsyncIter { mock },
            "__aiter__",
            "_get_async_iter.<locals>.__aiter__",
        ),
    };
    make_function(closure, name, qualname)
}

/// `self.<magic>._mock_return_value` for a configured magic method.
fn magic_return_value(interp: &mut Interpreter, mock: &Value, name: &str) -> Result<Value> {
    let method = getattr(interp, mock, name)?;
    attr(interp, &method, "_mock_return_value")
}

/// `_get_eq.<locals>.__eq__(other)`.
pub(super) fn eq_side_effect(
    interp: &mut Interpreter,
    mock: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_get_eq.<locals>.__eq__", &["other"]);
    let other = bind(&SIG, args)?.req(0);
    let ret_val = magic_return_value(interp, mock, "__eq__")?;
    if !is_default(&ret_val)? {
        return Ok(ret_val);
    }
    if mock.is_identical_to(&other) {
        return Ok(Value::bool_(true));
    }
    Ok(Value::not_implemented())
}

/// `_get_ne.<locals>.__ne__(other)`.
pub(super) fn ne_side_effect(
    interp: &mut Interpreter,
    mock: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_get_ne.<locals>.__ne__", &["other"]);
    let other = bind(&SIG, args)?.req(0);
    let ret_val = magic_return_value(interp, mock, "__ne__")?;
    if !is_default(&ret_val)? {
        return super::support::default();
    }
    if mock.is_identical_to(&other) {
        return Ok(Value::bool_(false));
    }
    Ok(Value::not_implemented())
}

/// `_get_iter.<locals>.__iter__()`.
pub(super) fn iter_side_effect(
    interp: &mut Interpreter,
    mock: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_get_iter.<locals>.__iter__", &[]);
    bind(&SIG, args)?;
    let ret_val = magic_return_value(interp, mock, "__iter__")?;
    if is_default(&ret_val)? {
        return builtin(interp, "iter", &[Value::list(Vec::new())]);
    }
    // if ret_val was already an iterator, then calling iter on it should
    // return the iterator unchanged
    builtin(interp, "iter", &[ret_val])
}

/// `_get_async_iter.<locals>.__aiter__()`.
pub(super) fn aiter_side_effect(
    interp: &mut Interpreter,
    mock: &Value,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_get_async_iter.<locals>.__aiter__", &[]);
    bind(&SIG, args)?;
    let ret_val = magic_return_value(interp, mock, "__aiter__")?;
    let source = if is_default(&ret_val)? {
        Value::list(Vec::new())
    } else {
        ret_val
    };
    let it = builtin(interp, "iter", &[source])?;
    super::async_mock::new_async_iterator(interp, it)
}

// ---------------------------------------------------------------------------
// MagicMixin / MagicProxy
// ---------------------------------------------------------------------------

/// `MagicMixin.__init__(self, /, *args, **kw)`.
pub(super) fn magic_mixin_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (this, pos, kw) = self_and_rest("MagicMixin.__init__", args)?;
    let st = state()?;
    // make magic work for kwargs in init
    call_method(interp, &this, "_mock_set_magics", &[], &[])?;
    super::mock::super_init(interp, &st.magic_mixin, &this, &pos, &kw)?;
    // fix magic broken by upper level init
    call_method(interp, &this, "_mock_set_magics", &[], &[])?;
    Ok(Value::none())
}

/// `MagicMixin._mock_set_magics(self)`.
pub(super) fn mock_set_magics(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("MagicMixin._mock_set_magics", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let st = state()?;
    let orig: Vec<&str> = MAGICS
        .iter()
        .chain(ASYNC_METHOD_MAGICS.iter())
        .copied()
        .collect();
    let mut these: Vec<&str> = orig.clone();

    let methods = getattr_opt(interp, &this, "_mock_methods")?.unwrap_or_else(Value::none);
    if !methods.is_none() {
        let wanted: Vec<String> = to_vec(interp, &methods)?
            .iter()
            .filter_map(str_of)
            .collect();
        these = orig
            .iter()
            .copied()
            .filter(|m| wanted.iter().any(|w| w == m))
            .collect();
        let remove: Vec<&str> = orig
            .iter()
            .copied()
            .filter(|m| !these.contains(m))
            .collect();
        for entry in remove {
            let present = type_rc(&this).is_some_and(|ty| ty.borrow().attrs.contains_key(entry));
            if present {
                // remove unneeded magic methods
                super::support::delattr(interp, &this, entry)?;
            }
        }
    }

    // don't overwrite existing attributes if called a second time
    let Some(ty) = type_rc(&this) else {
        return Ok(Value::none());
    };
    let missing: Vec<&str> = these
        .into_iter()
        .filter(|m| !ty.borrow().attrs.contains_key(*m))
        .collect();
    if missing.is_empty() {
        return Ok(Value::none());
    }
    {
        let mut cls = ty.borrow_mut();
        for entry in missing {
            let proxy = bare_instance(&st.magic_proxy);
            dict_set(&proxy, "name", Value::string(entry));
            dict_set(&proxy, "parent", this.clone());
            cls.attrs.insert(entry.to_string(), proxy);
        }
        cls.bump_mutation_version();
    }
    pyrust_core::bump_class_epoch();
    Ok(Value::none())
}

/// `MagicProxy.__init__(self, name, parent)`.
pub(super) fn magic_proxy_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("MagicProxy.__init__", &["self", "name", "parent"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    setattr(interp, &this, "name", b.req(1))?;
    setattr(interp, &this, "parent", b.req(2))?;
    Ok(Value::none())
}

/// `MagicProxy.create_mock(self)`.
pub(super) fn magic_proxy_create_mock(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("MagicProxy.create_mock", &["self"]);
    let this = bind(&SIG, args)?.req(0);
    let entry = attr(interp, &this, "name")?;
    let parent = attr(interp, &this, "parent")?;
    let m = call_method(
        interp,
        &parent,
        "_get_child_mock",
        &[],
        &[
            ("name".to_string(), entry.clone()),
            ("_new_name".to_string(), entry.clone()),
            ("_new_parent".to_string(), parent.clone()),
        ],
    )?;
    let name = str_of(&entry).unwrap_or_default();
    setattr(interp, &parent, &name, m.clone())?;
    set_return_value(interp, &parent, &m, &name)?;
    Ok(m)
}

/// `MagicProxy.__get__(self, obj, _type=None)`.
pub(super) fn magic_proxy_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("MagicProxy.__get__", &["self", "obj", "_type"]).defaults(1);
    let this = bind(&SIG, args)?.req(0);
    let st = state()?;
    if super::support::type_rc(&this).is_some_and(|t| Rc::ptr_eq(&t, &st.magic_proxy))
        && dict_get(&this, "create_mock").is_none()
    {
        return magic_proxy_create_mock(
            interp,
            &[ExpandedCallArg {
                name: None,
                value: this,
            }],
        );
    }
    call_method(interp, &this, "create_mock", &[], &[])
}
