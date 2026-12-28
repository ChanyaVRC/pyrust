//! CPython 3.12.3 `NamedTuple` (`_make_nmtuple`, `NamedTupleMeta.__new__`,
//! the functional form) and `TypedDict` (`_TypedDictMeta`, the functional
//! form).
//!
//! PyRust keeps `typing.NamedTuple` / `typing.TypedDict` as marker classes:
//! the runtime's class-construction adapter routes `class P(NamedTuple)` /
//! `class M(TypedDict)` to `_build_namedtuple_class` /
//! `_build_typeddict_class`, and calls of the markers to
//! `_namedtuple_functional` / `_typeddict_functional`.

use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyKey, PySet, Value, ValueKind};

use super::args::{self, bind};
use super::generation::{self, NativeClass};
use super::support::{
    ClassRc, call, call_builtin, call_kw, call_method, caller_module, caller_module_or_main,
    getattr_opt, global, mapping_items, new_dict, tuple_items, type_error,
};

// ── NamedTuple ───────────────────────────────────────────────────────────────

/// Attributes prohibited to set in NamedTuple class syntax.
const PROHIBITED: &[&str] = &[
    "__new__",
    "__init__",
    "__slots__",
    "__getnewargs__",
    "_fields",
    "_field_defaults",
    "_make",
    "_replace",
    "_asdict",
    "_source",
];

const SPECIAL: &[&str] = &["__module__", "__name__", "__annotations__"];

/// The module-level `typing._prohibited` and `typing._special` frozensets.
pub(super) fn namedtuple_name_sets(interp: &mut Interpreter) -> Result<[(&'static str, Value); 2]> {
    let names = |names: &[&str]| names.iter().map(|name| Value::string(*name)).collect();
    Ok([
        ("_prohibited", frozenset_of(interp, names(PROHIBITED))?),
        ("_special", frozenset_of(interp, names(SPECIAL))?),
    ])
}

/// `_make_nmtuple(name, types, module, defaults=())`.
fn make_nmtuple(
    interp: &mut Interpreter,
    name: Value,
    types: Vec<(Value, Value)>,
    module: Value,
    defaults: Vec<Value>,
) -> Result<Value> {
    let fields: Vec<Value> = types.iter().map(|(n, _)| n.clone()).collect();
    let annotations = new_dict();
    for (field, tp) in types {
        let field_text = super::support::str_of(interp, &field)?;
        let msg = format!("field {field_text} annotation must be a type");
        let checked = super::special_aliases::type_check(interp, tp, &msg)?;
        crate::builtin_modules::operator::setitem_value(
            interp,
            annotations.clone(),
            field,
            checked,
        )?;
    }
    let collections = interp.load_module("collections")?;
    let namedtuple = interp.get_attr(&collections, "namedtuple")?;
    let nm_tpl = call_kw(
        interp,
        namedtuple,
        &[name, Value::list(fields)],
        &[("defaults", Value::list(defaults)), ("module", module)],
    )?;
    interp.assign_attr(nm_tpl.clone(), "__annotations__", annotations.clone())?;
    // `nm_tpl.__new__.__annotations__ = types`: the generated `__new__` is a
    // native function whose attributes only its own module can store.
    if let Some(new) = getattr_opt(interp, &nm_tpl, "__new__")? {
        crate::builtin_modules::collections::set_generated_new_annotations(&new, annotations);
    }
    Ok(nm_tpl)
}

/// `NamedTuple(typename, fields=None, /, **kwargs)`.
pub(super) fn namedtuple_functional(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::NAMEDTUPLE, args)?;
    let typename = bound.or_none(0);
    let fields = bound.take(1);
    let kwargs = std::mem::take(&mut bound.var_kw);
    let fields: Vec<(Value, Value)> = match fields {
        None => kwargs
            .into_iter()
            .map(|(name, value)| (Value::string(name), value))
            .collect(),
        Some(_) if !kwargs.is_empty() => {
            return Err(type_error(
                "Either list of fields or keywords can be provided to NamedTuple, not both",
            ));
        }
        Some(fields) => {
            let mut pairs = Vec::new();
            for item in interp.collect_iterable(&fields)? {
                let parts = interp.collect_iterable(&item)?;
                let [name, tp] = <[Value; 2]>::try_from(parts).map_err(|parts| {
                    let msg = if parts.len() < 2 {
                        format!(
                            "not enough values to unpack (expected 2, got {})",
                            parts.len()
                        )
                    } else {
                        "too many values to unpack (expected 2)".to_string()
                    };
                    PyError::named("ValueError", msg)
                })?;
                pairs.push((name, tp));
            }
            pairs
        }
    };
    let module = caller_module_or_main(interp)?;
    let nt = make_nmtuple(interp, typename, fields, module, Vec::new())?;
    let marker = global("NamedTuple")?;
    interp.assign_attr(nt.clone(), "__orig_bases__", Value::tuple(vec![marker]))?;
    Ok(nt)
}

/// `NamedTupleMeta.__new__(cls, typename, bases, ns)` for the class syntax.
pub(super) fn build_namedtuple_class(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let typename = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let bases = args
        .get(1)
        .map(|a| a.value.clone())
        .unwrap_or_else(|| Value::tuple(vec![]));
    let ns = args
        .get(2)
        .map(|a| a.value.clone())
        .unwrap_or_else(new_dict);
    let generic = generation::stable_generic_class();
    let mut is_generic = false;
    for base in tuple_items(&bases) {
        if matches!(base.kind(), ValueKind::PyClass(class) if Rc::ptr_eq(class, &generic)) {
            is_generic = true;
        }
        let allowed = match base.kind() {
            ValueKind::PyClass(class) => {
                pyrust_builtins::typing_marker::classify(class)
                    == Some(pyrust_builtins::typing_marker::TypingMarkerKind::NamedTuple)
                    || Rc::ptr_eq(class, &generic)
            }
            _ => false,
        };
        if !allowed {
            return Err(type_error(
                "can only inherit from a NamedTuple type and Generic",
            ));
        }
    }
    let ns_items = mapping_items(interp, &ns)?;
    let annotations = ns_items
        .iter()
        .find(|(key, _)| key.as_str() == Some("__annotations__"))
        .map(|(_, value)| value.clone())
        .unwrap_or_else(new_dict);
    let types = mapping_items(interp, &annotations)?;
    let has_key = |name: &Value| ns_items.iter().any(|(key, _)| key == name);
    let mut default_names: Vec<Value> = Vec::new();
    for (field_name, _) in &types {
        if has_key(field_name) {
            default_names.push(field_name.clone());
        } else if !default_names.is_empty() {
            let mut names = Vec::with_capacity(default_names.len());
            for name in &default_names {
                names.push(super::support::str_of(interp, name)?);
            }
            let field = super::support::str_of(interp, field_name)?;
            return Err(type_error(format!(
                "Non-default namedtuple field {field} cannot follow default field{} {}",
                if default_names.len() > 1 { "s" } else { "" },
                names.join(", ")
            )));
        }
    }
    let defaults: Vec<Value> = default_names
        .iter()
        .filter_map(|name| {
            ns_items
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        })
        .collect();
    let module = ns_items
        .iter()
        .find(|(key, _)| key.as_str() == Some("__module__"))
        .map(|(_, value)| value.clone())
        .unwrap_or_else(|| Value::string("__main__"));
    let nm_tpl = make_nmtuple(interp, typename, types, module, defaults)?;
    // `nm_tpl.__bases__ = (tuple, Generic)` and
    // `nm_tpl.__class_getitem__ = classmethod(_generic_class_getitem)`.
    if is_generic && let ValueKind::PyClass(class) = nm_tpl.kind() {
        let class = Rc::clone(class);
        {
            let mut borrow = class.borrow_mut();
            borrow.extra_bases.push(Rc::clone(&generic));
            borrow.attrs.insert(
                "__class_getitem__".to_string(),
                Value::builtin_function("typing._generic_cgi"),
            );
            borrow.bump_mutation_version();
        }
        generic
            .borrow()
            .subclasses
            .borrow_mut()
            .push(Rc::downgrade(&class));
    }
    let fields = interp.get_attr(&nm_tpl, "_fields")?;
    let fields = tuple_items(&fields);
    // Update from the user namespace without overriding special namedtuple
    // attributes.
    for (key, value) in ns_items {
        let Some(name) = key.as_str().map(str::to_owned) else {
            continue;
        };
        // PyRust's class namespace carries the `type.__new__` slots that a
        // CPython class body never contains.
        if name == "__dict__" || name == "__weakref__" {
            continue;
        }
        if PROHIBITED.contains(&name.as_str()) {
            return Err(PyError::attribute_error(
                format!("Cannot overwrite NamedTuple attribute {name}"),
                None,
                None,
            ));
        }
        if SPECIAL.contains(&name.as_str()) || fields.iter().any(|field| field == &key) {
            continue;
        }
        // A class body without a docstring has no `__doc__`; keep the
        // generated one (`Point(x, y)`).
        if name == "__doc__" && value.is_none() {
            continue;
        }
        interp.assign_attr(nm_tpl.clone(), &name, value)?;
    }
    if !ns_has(interp, &ns, "__orig_bases__")? {
        let marker = global("NamedTuple")?;
        interp.assign_attr(nm_tpl.clone(), "__orig_bases__", Value::tuple(vec![marker]))?;
    }
    // `nm_tpl.__init_subclass__()`: `Generic`'s `__parameters__` bookkeeping.
    if is_generic && let ValueKind::PyClass(class) = nm_tpl.kind() {
        let class = Rc::clone(class);
        super::aliases::init_generic_subclass(interp, &class)?;
    }
    Ok(nm_tpl)
}

fn ns_has(interp: &mut Interpreter, ns: &Value, key: &str) -> Result<bool> {
    let found = call_method(interp, ns, "__contains__", &[Value::string(key)])?;
    interp.truthy_value(&found)
}

// ── TypedDict ────────────────────────────────────────────────────────────────

fn typeddict_meta() -> Result<ClassRc> {
    generation::current_native_class(NativeClass::TypedDictMeta)
        .ok_or_else(|| PyError::runtime("typing: _TypedDictMeta is not initialised".into()))
}

fn is_typeddict_base_marker(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::PyClass(class)
        if pyrust_builtins::typing_marker::classify(class)
            == Some(pyrust_builtins::typing_marker::TypingMarkerKind::TypedDict))
}

/// A `set` of the `str` keys in `value` (a set or frozenset).
fn key_set(interp: &mut Interpreter, value: &Value) -> Result<Vec<Value>> {
    if value.is_none() {
        return Ok(Vec::new());
    }
    interp.collect_iterable(value)
}

fn remove(set: &mut Vec<Value>, key: &Value) {
    set.retain(|existing| existing != key);
}

fn add(set: &mut Vec<Value>, key: Value) {
    if !set.iter().any(|existing| existing == &key) {
        set.push(key);
    }
}

fn frozenset_of(interp: &mut Interpreter, keys: Vec<Value>) -> Result<Value> {
    let mut set = PySet::default();
    let mut simple = true;
    for key in &keys {
        match key.to_key() {
            Some(key) => {
                set.insert(key);
            }
            None => simple = false,
        }
    }
    if simple {
        return Ok(pyrust_builtins::frozenset::frozenset(set));
    }
    call_builtin(interp, "frozenset", &[Value::list(keys)])
}

/// `_TypedDictMeta.__new__(cls, name, bases, ns, total=True)`.
pub(super) fn typeddict_meta_new(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::TYPEDDICT_META_NEW, args)?;
    let _cls = bound.or_none(0);
    let name = bound.or_none(1);
    let bases = bound.or_none(2);
    let ns = bound.or_none(3);
    let total = bound.or(4, || Value::bool_(true));
    build_typeddict(interp, name, tuple_items(&bases), ns, total)
}

fn build_typeddict(
    interp: &mut Interpreter,
    name: Value,
    bases: Vec<Value>,
    ns: Value,
    total: Value,
) -> Result<Value> {
    let meta = typeddict_meta()?;
    let generic = generation::stable_generic_class();
    // The marker stands for CPython's `_TypedDict` base.
    let bases: Vec<Value> = bases
        .into_iter()
        .filter(|base| !is_typeddict_base_marker(base))
        .collect();
    for base in &bases {
        let ok = match base.kind() {
            ValueKind::PyClass(class) => {
                Rc::ptr_eq(class, &generic) || super::decorators::is_typeddict_value(base)
            }
            _ => false,
        };
        if !ok {
            return Err(type_error(
                "cannot inherit from both a TypedDict type and a non-TypedDict base class",
            ));
        }
    }
    let generic_value = Value::py_class(Rc::clone(&generic));
    let mut is_generic = false;
    for base in &bases {
        if super::support::issubclass(interp, base, &generic_value)? {
            is_generic = true;
        }
    }
    let dict_class = {
        let builtins = interp.load_module("builtins")?;
        interp.get_attr(&builtins, "dict")?
    };
    let mut tp_bases = Vec::new();
    if is_generic {
        tp_bases.push(generic_value);
    }
    tp_bases.push(dict_class);
    let tp_dict = call(
        interp,
        Value::builtin_function("type.__new__"),
        &[
            Value::py_class(meta),
            name,
            Value::tuple(tp_bases),
            ns.clone(),
        ],
    )?;
    if getattr_opt(interp, &tp_dict, "__orig_bases__")?.is_none() {
        let orig = if bases.is_empty() {
            Value::tuple(vec![global("TypedDict")?])
        } else {
            Value::tuple(bases.clone())
        };
        interp.assign_attr(tp_dict.clone(), "__orig_bases__", orig)?;
    }
    let module = interp.get_attr(&tp_dict, "__module__")?;
    let own_raw = call_method(
        interp,
        &ns,
        "get",
        &[Value::string("__annotations__"), new_dict()],
    )?;
    let msg = "TypedDict('Name', {f0: t0, f1: t1, ...}); each t must be a type";
    let mut own: Vec<(Value, Value)> = Vec::new();
    for (key, tp) in mapping_items(interp, &own_raw)? {
        let checked =
            super::special_aliases::type_check_with(interp, tp, msg, true, &module, false)?;
        own.push((key, checked));
    }
    let annotations = new_dict();
    let mut required: Vec<Value> = Vec::new();
    let mut optional: Vec<Value> = Vec::new();
    for base in &bases {
        let base_dict = interp.get_attr(base, "__dict__")?;
        let base_ann = call_method(
            interp,
            &base_dict,
            "get",
            &[Value::string("__annotations__"), new_dict()],
        )?;
        call_method(interp, &annotations, "update", &[base_ann])?;
        let base_required = call_method(
            interp,
            &base_dict,
            "get",
            &[Value::string("__required_keys__"), Value::none()],
        )?;
        for key in key_set(interp, &base_required)? {
            remove(&mut optional, &key);
            add(&mut required, key);
        }
        let base_optional = call_method(
            interp,
            &base_dict,
            "get",
            &[Value::string("__optional_keys__"), Value::none()],
        )?;
        for key in key_set(interp, &base_optional)? {
            remove(&mut required, &key);
            add(&mut optional, key);
        }
    }
    let total_flag = interp.truthy_value(&total)?;
    for (key, tp) in &own {
        crate::builtin_modules::operator::setitem_value(
            interp,
            annotations.clone(),
            key.clone(),
            tp.clone(),
        )?;
        let mut annotation_type = tp.clone();
        let mut origin = super::hints::origin_of(interp, &annotation_type)?;
        if matches!(origin.kind(), ValueKind::PyClass(class)
            if generation::is_exact_native_class(NativeClass::Annotated, class))
        {
            let annotation_args = super::hints::args_of(interp, &annotation_type)?;
            if let Some(first) = tuple_items(&annotation_args).into_iter().next() {
                annotation_type = first;
                origin = super::hints::origin_of(interp, &annotation_type)?;
            }
        }
        let is_required = if super::forms::is_special_form_named(&origin, "Required") {
            true
        } else if super::forms::is_special_form_named(&origin, "NotRequired") {
            false
        } else {
            total_flag
        };
        if is_required {
            add(&mut required, key.clone());
            remove(&mut optional, key);
        } else {
            add(&mut optional, key.clone());
            remove(&mut required, key);
        }
    }
    interp.assign_attr(tp_dict.clone(), "__annotations__", annotations)?;
    let required = frozenset_of(interp, required)?;
    interp.assign_attr(tp_dict.clone(), "__required_keys__", required)?;
    let optional = frozenset_of(interp, optional)?;
    interp.assign_attr(tp_dict.clone(), "__optional_keys__", optional)?;
    if getattr_opt(interp, &tp_dict, "__total__")?.is_none() {
        interp.assign_attr(tp_dict.clone(), "__total__", total)?;
    }
    Ok(tp_dict)
}

/// `_TypedDictMeta.__call__ = dict`.
pub(super) fn typeddict_meta_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let dict = interp.get_attr(&builtins, "dict")?;
    interp.call_function_expanded(dict, &args[1..])
}

pub(super) fn typeddict_meta_check(
    _interp: &mut Interpreter,
    _args: &[ExpandedCallArg],
) -> Result<Value> {
    Err(type_error(
        "TypedDict does not support instance and class checks",
    ))
}

/// The class syntax `class M(TypedDict, total=...)`, routed here by the
/// runtime's class-construction adapter with the class namespace.
pub(super) fn build_typeddict_class(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let positionals: Vec<Value> = args
        .iter()
        .filter(|a| a.name.is_none())
        .map(|a| a.value.clone())
        .collect();
    let total = args
        .iter()
        .find(|a| a.name.as_deref() == Some("total"))
        .map(|a| a.value.clone())
        .unwrap_or_else(|| Value::bool_(true));
    let name = positionals.first().cloned().unwrap_or_else(Value::none);
    let bases = positionals
        .get(1)
        .cloned()
        .unwrap_or_else(|| Value::tuple(vec![]));
    let ns = positionals.get(2).cloned().unwrap_or_else(new_dict);
    build_typeddict(interp, name, tuple_items(&bases), ns, total)
}

/// `TypedDict(typename, fields=None, /, *, total=True, **kwargs)`.
pub(super) fn typeddict_functional(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::TYPEDDICT, args)?;
    let typename = bound.or_none(0);
    let fields = bound.take(1);
    let total = bound.or(2, || Value::bool_(true));
    let kwargs = std::mem::take(&mut bound.var_kw);
    let has_kwargs = !kwargs.is_empty();
    let fields = match fields {
        None => {
            let dict = new_dict();
            for (name, value) in kwargs {
                dict.dict_insert(PyKey::str_from(&name), value)?;
            }
            dict
        }
        Some(_) if has_kwargs => {
            return Err(type_error(
                "TypedDict takes either a dict or keyword arguments, but not both",
            ));
        }
        Some(fields) => fields,
    };
    if has_kwargs {
        let warnings = interp.load_module("warnings")?;
        let warn = interp.get_attr(&warnings, "warn")?;
        let category = crate::interpreter::lookup_exc_class("DeprecationWarning")
            .map(Value::py_class)
            .unwrap_or_else(Value::none);
        call_kw(
            interp,
            warn,
            &[
                Value::string(
                    "The kwargs-based syntax for TypedDict definitions is deprecated in \
                     Python 3.11, will be removed in Python 3.13, and may not be \
                     understood by third-party type checkers.",
                ),
                category,
            ],
            &[("stacklevel", Value::int(1))],
        )?;
    }
    let ns = new_dict();
    let annotations = call_builtin(interp, "dict", &[fields])?;
    ns.dict_insert(PyKey::str_from("__annotations__"), annotations)?;
    if let Some(module) = caller_module(interp)? {
        ns.dict_insert(PyKey::str_from("__module__"), module)?;
    }
    let td = build_typeddict(interp, typename, Vec::new(), ns, total)?;
    interp.assign_attr(
        td.clone(),
        "__orig_bases__",
        Value::tuple(vec![global("TypedDict")?]),
    )?;
    Ok(td)
}
