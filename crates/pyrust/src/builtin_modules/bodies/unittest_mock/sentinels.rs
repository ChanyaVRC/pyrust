//! `_SentinelObject` / `_Sentinel` (`sentinel`, `DEFAULT`, `_missing`,
//! `_deleted`).

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    Sig, State, bare_attribute_error, bare_instance, bind, dict_get, dict_put, dict_set, new_dict,
    str_of, to_str,
};

/// A fresh `_SentinelObject(name)`.
pub(super) fn new_sentinel_object(st: &State, name: &str) -> Value {
    let obj = bare_instance(&st.sentinel_object_cls);
    dict_set(&obj, "name", Value::string(name));
    obj
}

/// `_SentinelObject.__init__(self, name)`.
pub(super) fn sentinel_object_init(args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_SentinelObject.__init__", &["self", "name"]);
    let b = bind(&SIG, args)?;
    dict_set(&b.req(0), "name", b.req(1));
    Ok(Value::none())
}

/// `'sentinel.%s' % self.name` (`__repr__` and `__reduce__`).
pub(super) fn sentinel_object_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
) -> Result<Value> {
    let sig = Sig::new(qualname, &["self"]);
    let b = bind(&sig, args)?;
    let name = interp.get_attr(&b.req(0), "name")?;
    let text = to_str(interp, &name)?;
    Ok(Value::string(format!("sentinel.{text}")))
}

/// `_Sentinel.__init__(self)`.
pub(super) fn sentinel_init(args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_Sentinel.__init__", &["self"]);
    let b = bind(&SIG, args)?;
    dict_set(&b.req(0), "_sentinels", new_dict());
    Ok(Value::none())
}

/// `_Sentinel.__getattr__(self, name)`:
/// `self._sentinels.setdefault(name, _SentinelObject(name))`.
pub(super) fn sentinel_getattr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig::new("_Sentinel.__getattr__", &["self", "name"]);
    let b = bind(&SIG, args)?;
    let this = b.req(0);
    let name_val = b.req(1);
    let name = str_of(&name_val).unwrap_or_default();
    if name == "__bases__" {
        // Without this help(unittest.mock) raises an exception
        return Err(bare_attribute_error(interp)?);
    }
    let registry = match dict_get(&this, "_sentinels") {
        Some(registry) => registry,
        None => interp.get_attr(&this, "_sentinels")?,
    };
    let st = super::support::state()?;
    if let Some(existing) = registry
        .as_dict()
        .and_then(|d| d.get(&crate::value::PyKey::str_from(&name)).cloned())
    {
        return Ok(existing);
    }
    let created = new_sentinel_object(&st, &name);
    if registry.as_dict().is_some() {
        dict_put(&registry, &name, created.clone())?;
        return Ok(created);
    }
    super::support::method0(interp, &registry, "setdefault", &[name_val, created])
}

/// `_Sentinel.__reduce__(self)`.
pub(super) fn sentinel_reduce(args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig::new("_Sentinel.__reduce__", &["self"]);
    bind(&SIG, args)?;
    Ok(Value::string("sentinel"))
}

/// The module-level `sentinel` and its `DEFAULT` / `MISSING` / `DELETED`.
pub(super) fn make_sentinel(sentinel_cls: &super::support::ClassRc) -> Value {
    let sentinel = bare_instance(sentinel_cls);
    dict_set(&sentinel, "_sentinels", new_dict());
    sentinel
}

/// `sentinel.<name>` for the module-level registry (during module setup).
pub(super) fn registered(
    sentinel: &Value,
    object_cls: &super::support::ClassRc,
    name: &str,
) -> Result<Value> {
    let registry = dict_get(sentinel, "_sentinels").unwrap_or_else(new_dict);
    let obj = bare_instance(object_cls);
    dict_set(&obj, "name", Value::string(name));
    dict_put(&registry, name, obj.clone())?;
    Ok(obj)
}
