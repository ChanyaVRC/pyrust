//! Member and class introspection: `getmembers`, `getmembers_static`,
//! `classify_class_attrs`, `getmro`, `unwrap`, `getattr_static` (with its
//! `_static_getmro` / `_check_instance` / `_check_class` / `_shadowed_dict`
//! helpers), `walktree` and `getclasstree`.
//!
//! PyRust differences handled here: a class `__dict__` reports the default
//! `__dict__` attribute descriptor as `None` (CPython: a `getset_descriptor`
//! whose `__objclass__` is the class), so `None` there does not shadow the
//! instance dictionary; an instance `__dict__` is a dict view that
//! `dict.get` does not accept, so it is read through its own `get`.

use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyKey, Value, ValueKind};

use super::predicates::{
    is_classmethod, is_property, is_staticmethod, isbuiltin, isclass, isdatadescriptor,
    isgetsetdescriptor, ismemberdescriptor, isroutine,
};
use super::support::{
    builtin, call, call_builtin, call_method, call_method_kw, collect, contains, getattr_opt,
    getattr_or, getitem, global, global_attr, hasattr, is, isinstance_builtin, isinstance_types,
    repr_of, sentinel, setitem, truthy, try_except, type_is_types, type_of, value_error,
};

// ---------------------------------------------------------------------------
// getmembers
// ---------------------------------------------------------------------------

/// The attribute getter `_getmembers` uses.
pub(super) enum Getter {
    /// `getattr` (`getmembers`).
    Getattr,
    /// `getattr_static` (`getmembers_static`).
    Static,
    /// Any other callable (`_getmembers(object, predicate, getter)`).
    Other(Value),
}

fn get_member(
    interp: &mut Interpreter,
    getter: &Getter,
    object: &Value,
    key: &Value,
) -> Result<Value> {
    match getter {
        Getter::Getattr => match key.as_str() {
            Some(name) => interp.get_attr(object, name),
            None => call_builtin(interp, "getattr", &[object.clone(), key.clone()]),
        },
        Getter::Static => getattr_static(interp, object, key, None),
        Getter::Other(callee) => call(interp, callee.clone(), &[object.clone(), key.clone()]),
    }
}

/// `key in base.__dict__` and the value, through the class's `__dict__`.
fn class_dict_lookup(interp: &mut Interpreter, base: &Value, key: &Value) -> Result<Option<Value>> {
    let dict = interp.get_attr(base, "__dict__")?;
    if contains(interp, &dict, key)? {
        return Ok(Some(getitem(interp, &dict, key.clone())?));
    }
    Ok(None)
}

/// `_getmembers(object, predicate, getter)`.
pub(super) fn getmembers_impl(
    interp: &mut Interpreter,
    object: &Value,
    predicate: &Value,
    getter: &Getter,
) -> Result<Value> {
    let mut results: Vec<(Value, Value)> = Vec::new();
    let processed = call_builtin(interp, "set", &[])?;
    let names_value = call_builtin(interp, "dir", std::slice::from_ref(object))?;
    let mut names = collect(interp, &names_value)?;
    let mro = if isclass(interp, object)? {
        let mro = getmro(interp, object)?;
        // add any DynamicClassAttributes to the list of names if object is a
        // class; this may result in duplicate entries if, for example, a
        // virtual attribute with the same name as a DynamicClassAttribute
        // exists
        let extra = try_except(interp, "AttributeError", |interp| {
            let mut extra = Vec::new();
            let bases = interp.get_attr(object, "__bases__")?;
            for base in collect(interp, &bases)? {
                let dict = interp.get_attr(&base, "__dict__")?;
                let items = call_method(interp, &dict, "items", &[])?;
                for item in collect(interp, &items)? {
                    let pair = collect(interp, &item)?;
                    if pair.len() == 2
                        && isinstance_types(interp, &pair[1], "DynamicClassAttribute")?
                    {
                        extra.push(pair[0].clone());
                    }
                }
            }
            Ok(extra)
        })?;
        if let Ok(extra) = extra {
            names.extend(extra);
        }
        collect(interp, &mro)?
    } else {
        Vec::new()
    };
    for key in names {
        // First try to get the value via getattr.  Some descriptors don't
        // like calling their __get__ (see bug #1785), so fall back to
        // looking in the __dict__.
        let found = try_except(interp, "AttributeError", |interp| {
            let value = get_member(interp, getter, object, &key)?;
            // handle the duplicate key
            if contains(interp, &processed, &key)? {
                return Err(PyError::named("AttributeError", String::new()));
            }
            Ok(value)
        })?;
        let value = match found {
            Ok(value) => value,
            Err(_) => {
                let mut fallback = None;
                for base in &mro {
                    if let Some(value) = class_dict_lookup(interp, base, &key)? {
                        fallback = Some(value);
                        break;
                    }
                }
                match fallback {
                    Some(value) => value,
                    // could be a (currently) missing slot member, or a buggy
                    // __dir__; discard and move on
                    None => continue,
                }
            }
        };
        let keep = if truthy(interp, predicate)? {
            let result = call(interp, predicate.clone(), std::slice::from_ref(&value))?;
            truthy(interp, &result)?
        } else {
            true
        };
        if keep {
            results.push((key.clone(), value));
        }
        call_method(interp, &processed, "add", &[key])?;
    }
    sort_pairs(interp, results)
}

/// `results.sort(key=lambda pair: pair[0])` as a list of 2-tuples.
fn sort_pairs(interp: &mut Interpreter, mut results: Vec<(Value, Value)>) -> Result<Value> {
    let plain = results.iter().all(|(key, _)| {
        key.as_str()
            .is_some_and(|text| text.is_ascii() || !pyrust_core::str_has_surrogates(text))
    });
    if plain {
        results.sort_by(|a, b| a.0.as_str().cmp(&b.0.as_str()));
        return Ok(Value::list(
            results
                .into_iter()
                .map(|(key, value)| Value::tuple(vec![key, value]))
                .collect(),
        ));
    }
    let list = Value::list(
        results
            .into_iter()
            .map(|(key, value)| Value::tuple(vec![key, value]))
            .collect(),
    );
    let operator = interp.load_module("operator")?;
    let itemgetter = interp.get_attr(&operator, "itemgetter")?;
    let first = call(interp, itemgetter, &[Value::int(0)])?;
    call_method_kw(interp, &list, "sort", &[], &[("key", first)])?;
    Ok(list)
}

// ---------------------------------------------------------------------------
// classify_class_attrs
// ---------------------------------------------------------------------------

/// `Attribute(name, kind, defining_class, object)` through the module
/// global.
fn attribute(interp: &mut Interpreter, fields: [Value; 4]) -> Result<Value> {
    let class = global("Attribute")?;
    call(interp, class, &fields)
}

/// Whether `value` is identical to one of `values` (`value in tuple` for
/// classes, which compare by identity).
fn in_by_identity(interp: &mut Interpreter, value: &Value, values: &[Value]) -> Result<bool> {
    for candidate in values {
        if is(candidate, value) {
            return Ok(true);
        }
    }
    for candidate in values {
        if super::support::eq(interp, candidate, value)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `classify_class_attrs(cls)`.
pub(super) fn classify_class_attrs(interp: &mut Interpreter, cls: &Value) -> Result<Value> {
    let mro_value = getmro(interp, cls)?;
    let mro = collect(interp, &mro_value)?;
    let meta_mro_value = getmro(interp, &type_of(cls))?;
    let type_class = builtin(interp, "type")?;
    let object_class = builtin(interp, "object")?;
    // for attributes stored in the metaclass
    let mut metamro = Vec::new();
    for c in collect(interp, &meta_mro_value)? {
        if !in_by_identity(interp, &c, &[type_class.clone(), object_class.clone()])? {
            metamro.push(c);
        }
    }
    let mut class_bases = vec![cls.clone()];
    class_bases.extend(mro.iter().cloned());
    let mut all_bases = class_bases.clone();
    all_bases.extend(metamro.iter().cloned());
    let names_value = call_builtin(interp, "dir", std::slice::from_ref(cls))?;
    let mut names = collect(interp, &names_value)?;
    // add any DynamicClassAttributes to the list of names;
    // this may result in duplicate entries if, for example, a virtual
    // attribute with the same name as a DynamicClassAttribute exists.
    for base in &mro {
        let dict = interp.get_attr(base, "__dict__")?;
        let items = call_method(interp, &dict, "items", &[])?;
        for item in collect(interp, &items)? {
            let pair = collect(interp, &item)?;
            if pair.len() == 2 && isinstance_types(interp, &pair[1], "DynamicClassAttribute")? {
                let fget = interp.get_attr(&pair[1], "fget")?;
                if !fget.is_none() {
                    names.push(pair[0].clone());
                }
            }
        }
    }
    let mut result = Vec::new();
    let processed = call_builtin(interp, "set", &[])?;

    for name in names {
        // Get the object associated with the name, and where it was defined.
        // Normal objects will be looked up with both getattr and directly in
        // its class' dict (in case getattr fails [bug #1785], and also to look
        // for a docstring).
        // For DynamicClassAttributes on the second pass we only look in the
        // class's dict.
        //
        // Getting an obj from the __dict__ sometimes reveals more than
        // using getattr.  Static and class methods are dramatic examples.
        let mut homecls: Option<Value> = None;
        let mut get_obj: Option<Value> = None;
        let mut dict_obj: Option<Value> = None;
        if !contains(interp, &processed, &name)? {
            let fetched = try_except(interp, "Exception", |interp| {
                if name.as_str() == Some("__dict__") {
                    return Err(PyError::named(
                        "Exception",
                        "__dict__ is special, don't want the proxy".to_string(),
                    ));
                }
                call_builtin(interp, "getattr", &[cls.clone(), name.clone()])
            })?;
            if let Ok(fetched) = fetched {
                get_obj = Some(fetched.clone());
                let objclass = getattr_opt(interp, &fetched, "__objclass__")?;
                homecls = objclass;
                let in_bases = match &homecls {
                    Some(home) => in_by_identity(interp, home, &class_bases)?,
                    None => in_by_identity(interp, &Value::none(), &class_bases)?,
                };
                if !in_bases {
                    // if the resulting object does not live somewhere in the
                    // mro, drop it and search the mro manually
                    homecls = None;
                    let mut last_cls = None;
                    // first look in the classes
                    for srch_cls in &class_bases {
                        let getattr = builtin(interp, "getattr")?;
                        let srch_obj = call(
                            interp,
                            getattr,
                            &[srch_cls.clone(), name.clone(), Value::none()],
                        )?;
                        if is(&srch_obj, &fetched) {
                            last_cls = Some(srch_cls.clone());
                        }
                    }
                    // then check the metaclasses
                    for srch_cls in &metamro {
                        let srch_obj = try_except(interp, "AttributeError", |interp| {
                            let getattr_method = interp.get_attr(srch_cls, "__getattr__")?;
                            call(interp, getattr_method, &[cls.clone(), name.clone()])
                        })?;
                        let Ok(srch_obj) = srch_obj else {
                            continue;
                        };
                        if is(&srch_obj, &fetched) {
                            last_cls = Some(srch_cls.clone());
                        }
                    }
                    if last_cls.is_some() {
                        homecls = last_cls;
                    }
                }
            }
        }
        for base in &all_bases {
            if let Some(value) = class_dict_lookup(interp, base, &name)? {
                dict_obj = Some(value);
                let in_meta = match &homecls {
                    Some(home) => in_by_identity(interp, home, &metamro)?,
                    None => in_by_identity(interp, &Value::none(), &metamro)?,
                };
                if !in_meta {
                    homecls = Some(base.clone());
                }
                break;
            }
        }
        let Some(homecls) = homecls else {
            // unable to locate the attribute anywhere, most likely due to
            // buggy custom __dir__; discard and move on
            continue;
        };
        let mut obj = match (&get_obj, &dict_obj) {
            (Some(get_obj), _) => get_obj.clone(),
            (None, Some(dict_obj)) => dict_obj.clone(),
            (None, None) => Value::none(),
        };
        let dict_value = dict_obj.clone().unwrap_or_else(Value::none);
        // Classify the object or its descriptor.
        let kind = if is_staticmethod(interp, &dict_value)? || isbuiltin(interp, &dict_value)? {
            obj = dict_value;
            "static method"
        } else if is_classmethod(interp, &dict_value)?
            || type_is_types(interp, &dict_value, "ClassMethodDescriptorType")?
        {
            obj = dict_value;
            "class method"
        } else if is_property(interp, &dict_value)? {
            obj = dict_value;
            "property"
        } else if isroutine(interp, &obj)? {
            "method"
        } else {
            "data"
        };
        result.push(attribute(
            interp,
            [name.clone(), Value::string(kind), homecls, obj],
        )?);
        call_method(interp, &processed, "add", &[name])?;
    }
    Ok(Value::list(result))
}

// ---------------------------------------------------------------------------
// getmro / unwrap
// ---------------------------------------------------------------------------

/// `getmro(cls)`: `cls.__mro__`.
pub(super) fn getmro(interp: &mut Interpreter, cls: &Value) -> Result<Value> {
    interp.get_attr(cls, "__mro__")
}

/// `unwrap(func, *, stop=None)` with a native or Python `stop` callback.
pub(super) fn unwrap_with(
    interp: &mut Interpreter,
    func: &Value,
    stop: &mut dyn FnMut(&mut Interpreter, &Value) -> Result<bool>,
) -> Result<Value> {
    let original = func.clone();
    let mut func = func.clone();
    // Memoise by identity, keeping the objects alive so their identities
    // are not reused.
    let mut memo = vec![func.clone()];
    let recursion_limit = {
        let limit = global_attr(interp, "sys", "getrecursionlimit")?;
        let limit = call(interp, limit, &[])?;
        super::support::int_of(interp, &limit)?
    };
    loop {
        if isinstance_builtin(interp, &func, "type")? || !hasattr(interp, &func, "__wrapped__")? {
            break;
        }
        if stop(interp, &func)? {
            break;
        }
        func = interp.get_attr(&func, "__wrapped__")?;
        let seen = memo.iter().any(|m| is(m, &func));
        if seen || i64::try_from(memo.len()).unwrap_or(i64::MAX) >= recursion_limit {
            let shown = repr_of(interp, &original)?;
            return Err(value_error(format!("wrapper loop when unwrapping {shown}")));
        }
        memo.push(func.clone());
    }
    Ok(func)
}

/// `unwrap(func, *, stop=None)`.
pub(super) fn unwrap(interp: &mut Interpreter, func: &Value, stop: &Value) -> Result<Value> {
    if stop.is_none() {
        return unwrap_with(interp, func, &mut |_, _| Ok(false));
    }
    let stop = stop.clone();
    unwrap_with(interp, func, &mut |interp, f| {
        let result = call(interp, stop.clone(), std::slice::from_ref(f))?;
        truthy(interp, &result)
    })
}

// ---------------------------------------------------------------------------
// getattr_static
// ---------------------------------------------------------------------------

/// `object.__getattribute__(target, name)`.
fn object_getattribute(interp: &mut Interpreter, target: &Value, name: &str) -> Result<Value> {
    let object_class = builtin(interp, "object")?;
    let getattribute = interp.get_attr(&object_class, "__getattribute__")?;
    call(interp, getattribute, &[target.clone(), Value::string(name)])
}

/// `_static_getmro(klass)`.
pub(super) fn static_getmro(interp: &mut Interpreter, klass: &Value) -> Result<Value> {
    object_getattribute(interp, klass, "__mro__")
}

/// `_static_getmro(klass)` as a vector; a value without an `__mro__` (a
/// PyRust builtin type stand-in) has an empty MRO.
fn static_mro_items(interp: &mut Interpreter, klass: &Value) -> Result<Vec<Value>> {
    match try_except(interp, "AttributeError", |interp| {
        static_getmro(interp, klass)
    })? {
        Ok(mro) => collect(interp, &mro),
        Err(_) => Ok(Vec::new()),
    }
}

/// `_get_dunder_dict_of_class(klass)`.
pub(super) fn get_dunder_dict_of_class(interp: &mut Interpreter, klass: &Value) -> Result<Value> {
    object_getattribute(interp, klass, "__dict__")
}

/// `mapping.get(key, sentinel)` for an instance `__dict__`.
fn mapping_get(interp: &mut Interpreter, mapping: &Value, key: &Value) -> Result<Value> {
    let missing = sentinel()?;
    if let (ValueKind::Dict(dict), Some(name)) = (mapping.kind(), key.as_str()) {
        return Ok(dict.get(&PyKey::str_from(name)).cloned().unwrap_or(missing));
    }
    if matches!(mapping.kind(), ValueKind::Dict(_)) {
        let dict_class = builtin(interp, "dict")?;
        let get = interp.get_attr(&dict_class, "get")?;
        return call(interp, get, &[mapping.clone(), key.clone(), missing]);
    }
    match try_except(interp, "Exception", |interp| {
        call_method(interp, mapping, "get", &[key.clone(), missing.clone()])
    })? {
        Ok(value) => Ok(value),
        Err(_) => {
            match try_except(interp, "KeyError", |interp| {
                getitem(interp, mapping, key.clone())
            })? {
                Ok(value) => Ok(value),
                Err(_) => Ok(missing),
            }
        }
    }
}

/// `_check_instance(obj, attr)`.
pub(super) fn check_instance(interp: &mut Interpreter, obj: &Value, attr: &Value) -> Result<Value> {
    let instance_dict = match try_except(interp, "AttributeError", |interp| {
        object_getattribute(interp, obj, "__dict__")
    })? {
        Ok(dict) => dict,
        Err(_) => super::support::new_dict(),
    };
    mapping_get(interp, &instance_dict, attr)
}

/// `entry.__dict__` contains `attr`: its value.
fn entry_dict_lookup(
    interp: &mut Interpreter,
    entry: &Value,
    attr: &Value,
) -> Result<Option<Value>> {
    let dict = interp.get_attr(entry, "__dict__")?;
    if contains(interp, &dict, attr)? {
        return Ok(Some(getitem(interp, &dict, attr.clone())?));
    }
    Ok(None)
}

/// `_check_class(klass, attr)`.
pub(super) fn check_class(interp: &mut Interpreter, klass: &Value, attr: &Value) -> Result<Value> {
    let missing = sentinel()?;
    for entry in static_mro_items(interp, klass)? {
        let shadowed = shadowed_dict(interp, &type_of(&entry))?;
        if is(&shadowed, &missing)
            && let Some(value) = entry_dict_lookup(interp, &entry, attr)?
        {
            return Ok(value);
        }
    }
    Ok(missing)
}

/// Whether `class_dict` is the default `__dict__` attribute of `entry`.
fn is_default_dict_descriptor(
    interp: &mut Interpreter,
    class_dict: &Value,
    entry: &Value,
) -> Result<bool> {
    // PyRust stores `None` for the default descriptor.
    if class_dict.is_none() {
        return Ok(true);
    }
    if !isgetsetdescriptor(interp, class_dict)? {
        return Ok(false);
    }
    let name = getattr_or(interp, class_dict, "__name__", Value::none())?;
    if name.as_str() != Some("__dict__") {
        return Ok(false);
    }
    let objclass = getattr_or(interp, class_dict, "__objclass__", Value::none())?;
    Ok(is(&objclass, entry))
}

/// `_shadowed_dict_from_mro_tuple(mro)`.
pub(super) fn shadowed_dict_from_mro(interp: &mut Interpreter, mro: &[Value]) -> Result<Value> {
    for entry in mro {
        let dunder_dict = match try_except(interp, "AttributeError", |interp| {
            get_dunder_dict_of_class(interp, entry)
        })? {
            Ok(dict) => dict,
            Err(_) => continue,
        };
        let key = Value::string("__dict__");
        if contains(interp, &dunder_dict, &key)? {
            let class_dict = getitem(interp, &dunder_dict, key)?;
            if !is_default_dict_descriptor(interp, &class_dict, entry)? {
                return Ok(class_dict);
            }
        }
    }
    sentinel()
}

/// `_shadowed_dict(klass)`.
pub(super) fn shadowed_dict(interp: &mut Interpreter, klass: &Value) -> Result<Value> {
    let mro = static_mro_items(interp, klass)?;
    shadowed_dict_from_mro(interp, &mro)
}

/// `getattr_static(obj, attr, default=_sentinel)`; `None` for no default.
pub(super) fn getattr_static(
    interp: &mut Interpreter,
    obj: &Value,
    attr: &Value,
    default: Option<Value>,
) -> Result<Value> {
    let missing = sentinel()?;
    let mut instance_result = missing.clone();

    let objtype = type_of(obj);
    let type_class = builtin(interp, "type")?;
    let objtype_mro = static_mro_items(interp, &objtype)?;
    let klass = if !objtype_mro.iter().any(|entry| is(entry, &type_class)) {
        let dict_attr = shadowed_dict(interp, &objtype)?;
        if is(&dict_attr, &missing) || ismemberdescriptor(interp, &dict_attr)? {
            instance_result = check_instance(interp, obj, attr)?;
        }
        objtype
    } else {
        obj.clone()
    };

    let klass_result = check_class(interp, &klass, attr)?;

    if !is(&instance_result, &missing) && !is(&klass_result, &missing) {
        let result_type = type_of(&klass_result);
        let get = Value::string("__get__");
        let set = Value::string("__set__");
        let delete = Value::string("__delete__");
        if isdatadescriptor(interp, &klass_result)?
            || (!is(&check_class(interp, &result_type, &get)?, &missing)
                && (!is(&check_class(interp, &result_type, &set)?, &missing)
                    || !is(&check_class(interp, &result_type, &delete)?, &missing)))
        {
            return Ok(klass_result);
        }
    }

    if !is(&instance_result, &missing) {
        return Ok(instance_result);
    }
    if !is(&klass_result, &missing) {
        return Ok(klass_result);
    }

    if is(obj, &klass) {
        // for types we check the metaclass too
        for entry in static_mro_items(interp, &type_of(&klass))? {
            let shadowed = shadowed_dict(interp, &type_of(&entry))?;
            if is(&shadowed, &missing)
                && let Some(value) = entry_dict_lookup(interp, &entry, attr)?
            {
                return Ok(value);
            }
        }
    }
    if let Some(default) = default
        && !is(&default, &missing)
    {
        return Ok(default);
    }
    Err(attribute_error(interp, attr))
}

/// `raise AttributeError(attr)`.
fn attribute_error(interp: &mut Interpreter, attr: &Value) -> PyError {
    match crate::interpreter::lookup_exc_class("AttributeError") {
        Some(class) => PyError::raised(crate::interpreter::instantiate_exception(
            class,
            vec![attr.clone()],
        )),
        None => {
            let text = repr_of(interp, attr).unwrap_or_default();
            PyError::named("AttributeError", text)
        }
    }
}

/// `getattr_static(cls, name, None)` with a `str` name.
pub(super) fn getattr_static_str(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    default: Value,
) -> Result<Value> {
    getattr_static(interp, obj, &Value::string(name), Some(default))
}

// ---------------------------------------------------------------------------
// Class trees
// ---------------------------------------------------------------------------

/// `walktree(classes, children, parent)`.
pub(super) fn walktree(
    interp: &mut Interpreter,
    classes: &Value,
    children: &Value,
) -> Result<Value> {
    let mut results = Vec::new();
    let attrgetter = global("attrgetter")?;
    let key = call(
        interp,
        attrgetter,
        &[Value::string("__module__"), Value::string("__name__")],
    )?;
    call_method_kw(interp, classes, "sort", &[], &[("key", key)])?;
    for c in collect(interp, classes)? {
        let bases = interp.get_attr(&c, "__bases__")?;
        results.push(Value::tuple(vec![c.clone(), bases]));
        if contains(interp, children, &c)? {
            let sub = getitem(interp, children, c.clone())?;
            results.push(walktree(interp, &sub, children)?);
        }
    }
    Ok(Value::list(results))
}

/// `getclasstree(classes, unique=False)`.
pub(super) fn getclasstree(
    interp: &mut Interpreter,
    classes: &Value,
    unique: &Value,
) -> Result<Value> {
    let children = super::support::new_dict();
    let roots = Value::list(Vec::new());
    let unique = truthy(interp, unique)?;
    for c in collect(interp, classes)? {
        let bases = interp.get_attr(&c, "__bases__")?;
        if truthy(interp, &bases)? {
            for parent in collect(interp, &bases)? {
                if !contains(interp, &children, &parent)? {
                    setitem(interp, &children, parent.clone(), Value::list(Vec::new()))?;
                }
                let siblings = getitem(interp, &children, parent.clone())?;
                if !contains(interp, &siblings, &c)? {
                    call_method(interp, &siblings, "append", std::slice::from_ref(&c))?;
                }
                if unique && contains(interp, classes, &parent)? {
                    break;
                }
            }
        } else if !contains(interp, &roots, &c)? {
            call_method(interp, &roots, "append", std::slice::from_ref(&c))?;
        }
    }
    for parent in collect(interp, &children)? {
        if !contains(interp, classes, &parent)? {
            call_method(interp, &roots, "append", &[parent])?;
        }
    }
    walktree(interp, &roots, &children)
}
