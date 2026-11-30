//! `_process_class` and its helpers: field collection (`_get_field`, the
//! `ClassVar` / `InitVar` / `KW_ONLY` tests including string annotations),
//! the method-installation rules, the `__hash__` action table, the class
//! `__doc__` signature, and `_add_slots`.

use std::rc::Rc;

use indexmap::IndexMap;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyKey, Value};

use super::args::{self, bind};
use super::field::{field_with_default, new_params};
use super::methods::{self, ClassSpec, InitField, InitSpec, Method, make_method};
use super::support::{
    ClassRc, FieldKind, Generation, as_class, call, call_method, class_name, class_qualname,
    generation, getattr_opt, getattr_or, is_instance_of, own_class_attr, repr_of, set_attr, str_of,
    sys_module, text_of, truthy, try_except, type_error, type_of, types_attr, value_error,
};

/// The decorator parameters of one `dataclass()` call.
#[derive(Clone)]
pub(super) struct Options {
    /// The raw values, in `_DataclassParams.__slots__` order.
    pub(super) values: Vec<Value>,
}

impl Options {
    pub(super) const INIT: usize = 0;
    pub(super) const REPR: usize = 1;
    pub(super) const EQ: usize = 2;
    pub(super) const ORDER: usize = 3;
    pub(super) const UNSAFE_HASH: usize = 4;
    pub(super) const FROZEN: usize = 5;
    pub(super) const MATCH_ARGS: usize = 6;
    pub(super) const KW_ONLY: usize = 7;
    pub(super) const SLOTS: usize = 8;
    pub(super) const WEAKREF_SLOT: usize = 9;

    /// The CPython defaults (`init=True, repr=True, eq=True, order=False,
    /// unsafe_hash=False, frozen=False, match_args=True, kw_only=False,
    /// slots=False, weakref_slot=False`), replaced by `given` where passed.
    pub(super) fn with(given: Vec<Option<Value>>) -> Self {
        const DEFAULTS: [bool; 10] = [
            true, true, true, false, false, false, true, false, false, false,
        ];
        let values = DEFAULTS
            .iter()
            .zip(given.into_iter().chain(std::iter::repeat(None)))
            .map(|(default, value)| value.unwrap_or_else(|| Value::bool_(*default)))
            .collect();
        Options { values }
    }

    fn flag(&self, interp: &mut Interpreter, index: usize) -> Result<bool> {
        truthy(interp, &self.values[index])
    }
}

/// One field's attributes, read once.
struct FieldInfo {
    name: String,
    kind: Option<FieldKind>,
    init: bool,
    kw_only: bool,
    repr: bool,
    compare: bool,
    hash: Value,
    default: Value,
    default_factory: Value,
    ty: Value,
}

fn read_field(
    interp: &mut Interpreter,
    generation: &Generation,
    field: &Value,
) -> Result<FieldInfo> {
    let name = interp.get_attr(field, "name")?;
    let name = str_of(interp, &name)?;
    let kind_value = interp.get_attr(field, "_field_type")?;
    let init = interp.get_attr(field, "init")?;
    let kw_only = interp.get_attr(field, "kw_only")?;
    let repr = interp.get_attr(field, "repr")?;
    let compare = interp.get_attr(field, "compare")?;
    Ok(FieldInfo {
        name,
        kind: generation.kind_of(&kind_value),
        init: truthy(interp, &init)?,
        kw_only: truthy(interp, &kw_only)?,
        repr: truthy(interp, &repr)?,
        compare: truthy(interp, &compare)?,
        hash: interp.get_attr(field, "hash")?,
        default: interp.get_attr(field, "default")?,
        default_factory: interp.get_attr(field, "default_factory")?,
        ty: interp.get_attr(field, "type")?,
    })
}

// ---------------------------------------------------------------------------
// ClassVar / InitVar / KW_ONLY detection
// ---------------------------------------------------------------------------

/// Which marker `_is_type` looks for.
#[derive(Clone, Copy)]
enum Marker {
    ClassVar,
    InitVar,
    KwOnly,
}

/// `_is_classvar(a_type, typing)`: `typing.ClassVar` or `ClassVar[...]`.
///
/// PyRust represents `ClassVar[T]` as a `types.GenericAlias` whose origin is
/// `typing.ClassVar` (CPython: a `typing._GenericAlias`); both are accepted.
pub(super) fn is_classvar(
    interp: &mut Interpreter,
    a_type: &Value,
    typing: &Value,
) -> Result<bool> {
    let classvar = interp.get_attr(typing, "ClassVar")?;
    if a_type.is_identical_to(&classvar) {
        return Ok(true);
    }
    let ty = type_of(a_type);
    let typing_alias = getattr_opt(interp, typing, "_GenericAlias")?;
    let types_alias = types_attr(interp, "GenericAlias")?;
    let is_alias = typing_alias.is_some_and(|alias| ty.is_identical_to(&alias))
        || ty.is_identical_to(&types_alias);
    if !is_alias {
        return Ok(false);
    }
    let origin = interp.get_attr(a_type, "__origin__")?;
    Ok(origin.is_identical_to(&classvar))
}

/// `_is_initvar(a_type, dataclasses)`.
pub(super) fn is_initvar(
    interp: &mut Interpreter,
    a_type: &Value,
    dataclasses: &Value,
) -> Result<bool> {
    let initvar = interp.get_attr(dataclasses, "InitVar")?;
    Ok(a_type.is_identical_to(&initvar) || type_of(a_type).is_identical_to(&initvar))
}

/// `_is_kw_only(a_type, dataclasses)`.
pub(super) fn is_kw_only(
    interp: &mut Interpreter,
    a_type: &Value,
    dataclasses: &Value,
) -> Result<bool> {
    let kw_only = interp.get_attr(dataclasses, "KW_ONLY")?;
    Ok(a_type.is_identical_to(&kw_only))
}

fn predicate(
    interp: &mut Interpreter,
    marker: Marker,
    obj: &Value,
    a_module: &Value,
) -> Result<bool> {
    match marker {
        Marker::ClassVar => is_classvar(interp, obj, a_module),
        Marker::InitVar => is_initvar(interp, obj, a_module),
        Marker::KwOnly => is_kw_only(interp, obj, a_module),
    }
}

/// Python's `str.isspace()` for one character.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `\w` for one character of a `str` pattern.
fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// `_MODULE_IDENTIFIER_RE.match(annotation)`, with
/// `_MODULE_IDENTIFIER_RE = re.compile(r'^(?:\s*(\w+)\s*\.)?\s*(\w+)')`:
/// `(group(1), group(2))`.
pub(super) fn module_identifier(text: &str) -> Option<(Option<&str>, &str)> {
    let skip = |from: usize, pred: fn(char) -> bool| -> usize {
        text[from..]
            .char_indices()
            .find(|&(_, c)| !pred(c))
            .map_or(text.len(), |(i, _)| from + i)
    };
    let start = skip(0, is_space);
    let first_end = skip(start, is_word);
    if first_end == start {
        return None;
    }
    let dot = skip(first_end, is_space);
    if text[dot..].starts_with('.') {
        let second = skip(dot + 1, is_space);
        let second_end = skip(second, is_word);
        if second_end > second {
            return Some((Some(&text[start..first_end]), &text[second..second_end]));
        }
    }
    Some((None, &text[start..first_end]))
}

/// `module.__dict__`.
fn module_dict(interp: &mut Interpreter, module: &Value) -> Result<Value> {
    interp.get_attr(module, "__dict__")
}

/// `ns.get(name)`.
fn ns_get(interp: &mut Interpreter, ns: &Value, name: &str) -> Result<Value> {
    if let Some(dict) = ns.as_dict() {
        return Ok(dict
            .get(&PyKey::str_from(name))
            .cloned()
            .unwrap_or_else(Value::none));
    }
    call_method(interp, ns, "get", &[Value::string(name)])
}

/// `_is_type(annotation, cls, a_module, a_type, is_type_predicate)`: does
/// the string annotation refer to `a_type` of `a_module`?
fn is_type(
    interp: &mut Interpreter,
    annotation: &str,
    cls: &Value,
    a_module: &Value,
    a_type: &Value,
    marker: Marker,
) -> Result<bool> {
    let Some((module_name, ident)) = module_identifier(annotation) else {
        return Ok(false);
    };
    let ns = match module_name {
        None => {
            // No module name, assume the class's module did
            // "from dataclasses import InitVar".
            let cls_module = interp.get_attr(cls, "__module__")?;
            let module = sys_module(interp, &cls_module)?;
            Some(module_dict(interp, &module)?)
        }
        Some(module_name) => {
            // Look up module_name in the class's module.
            let cls_module = interp.get_attr(cls, "__module__")?;
            let module = sys_module(interp, &cls_module)?;
            if truthy(interp, &module)? {
                let dict = module_dict(interp, &module)?;
                let bound = ns_get(interp, &dict, module_name)?;
                if bound.is_identical_to(a_module) {
                    let type_module = interp.get_attr(a_type, "__module__")?;
                    let module = sys_module(interp, &type_module)?;
                    Some(module_dict(interp, &module)?)
                } else {
                    None
                }
            } else {
                None
            }
        }
    };
    let Some(ns) = ns else {
        return Ok(false);
    };
    if !truthy(interp, &ns)? {
        return Ok(false);
    }
    let obj = ns_get(interp, &ns, ident)?;
    predicate(interp, marker, &obj, a_module)
}

/// `sys.modules['dataclasses']` (CPython's `sys.modules[__name__]`).
fn dataclasses_module(interp: &mut Interpreter, generation: &Generation) -> Result<Value> {
    let module = sys_module(interp, &Value::string("dataclasses"))?;
    if module.is_none() {
        return Ok(Value::py_module(Rc::clone(&generation.module)));
    }
    Ok(module)
}

// ---------------------------------------------------------------------------
// _get_field
// ---------------------------------------------------------------------------

/// `_get_field(cls, a_name, a_type, default_kw_only)`.
pub(super) fn get_field(
    interp: &mut Interpreter,
    cls: &Value,
    a_name: &Value,
    a_type: &Value,
    default_kw_only: &Value,
) -> Result<Value> {
    let generation = generation()?;
    let name = str_of(interp, a_name)?;
    // If the default value isn't derived from Field, then it's only a
    // normal default value.  Convert it to a Field().
    let default = getattr_or(interp, cls, &name, generation.missing.clone())?;
    let field = if is_instance_of(&default, &generation.field_class) {
        default
    } else {
        let member = types_attr(interp, "MemberDescriptorType")?;
        let default = if super::support::isinstance(interp, &default, &member)? {
            // This is a field in __slots__, so it has no default value.
            generation.missing.clone()
        } else {
            default
        };
        field_with_default(interp, default)?
    };
    set_attr(interp, &field, "name", a_name.clone())?;
    set_attr(interp, &field, "type", a_type.clone())?;
    let mut kind = FieldKind::Field;
    set_attr(
        interp,
        &field,
        "_field_type",
        generation.field_marker.clone(),
    )?;

    let annotation = if super::support::isinstance_builtin(interp, a_type, "str")? {
        text_of(a_type)
    } else {
        None
    };

    // If typing has not been imported, then it's impossible for any
    // annotation to be a ClassVar.
    let typing = sys_module(interp, &Value::string("typing"))?;
    if truthy(interp, &typing)? {
        let mut classvar = is_classvar(interp, a_type, &typing)?;
        if !classvar && let Some(text) = &annotation {
            let marker = interp.get_attr(&typing, "ClassVar")?;
            classvar = is_type(interp, text, cls, &typing, &marker, Marker::ClassVar)?;
        }
        if classvar {
            kind = FieldKind::ClassVar;
            set_attr(
                interp,
                &field,
                "_field_type",
                generation.classvar_marker.clone(),
            )?;
        }
    }

    if kind == FieldKind::Field {
        let dataclasses = dataclasses_module(interp, &generation)?;
        let mut initvar = is_initvar(interp, a_type, &dataclasses)?;
        if !initvar && let Some(text) = &annotation {
            let marker = interp.get_attr(&dataclasses, "InitVar")?;
            initvar = is_type(interp, text, cls, &dataclasses, &marker, Marker::InitVar)?;
        }
        if initvar {
            kind = FieldKind::InitVar;
            set_attr(
                interp,
                &field,
                "_field_type",
                generation.initvar_marker.clone(),
            )?;
        }
    }

    let field_name = interp.get_attr(&field, "name")?;
    let field_name = super::support::format_of(interp, &field_name)?;

    // Special restrictions for ClassVar and InitVar.
    if kind != FieldKind::Field {
        let factory = interp.get_attr(&field, "default_factory")?;
        if !generation.is_missing(&factory) {
            return Err(type_error(format!(
                "field {field_name} cannot have a default factory"
            )));
        }
    }

    // kw_only validation and assignment.
    let kw_only = interp.get_attr(&field, "kw_only")?;
    if kind == FieldKind::ClassVar {
        if !generation.is_missing(&kw_only) {
            return Err(type_error(format!(
                "field {field_name} is a ClassVar but specifies kw_only"
            )));
        }
    } else if generation.is_missing(&kw_only) {
        set_attr(interp, &field, "kw_only", default_kw_only.clone())?;
    }

    // For real fields, disallow mutable defaults.  Use unhashable as a proxy
    // indicator for mutability.  Read the __hash__ attribute from the class,
    // not the instance.
    if kind == FieldKind::Field {
        let default = interp.get_attr(&field, "default")?;
        let class = interp.get_attr(&default, "__class__")?;
        let hash = interp.get_attr(&class, "__hash__")?;
        if hash.is_none() {
            let type_text = super::support::type_text(interp, &default)?;
            return Err(value_error(format!(
                "mutable default {type_text} for field {field_name} is not allowed: use default_factory"
            )));
        }
    }
    Ok(field)
}

// ---------------------------------------------------------------------------
// _set_new_attribute / _set_qualname
// ---------------------------------------------------------------------------

fn own_dict_contains(cls: &Value, name: &str) -> bool {
    as_class(cls).is_some_and(|class| class.borrow().attrs.contains_key(name))
}

/// `_set_new_attribute(cls, name, value)` for a generated method (whose
/// `__qualname__` `_set_qualname` sets): `true` when `cls` already defines
/// `name`.
fn set_new_method(
    interp: &mut Interpreter,
    cls: &Value,
    cls_qualname: &str,
    method: Method,
    spec: &Rc<ClassSpec>,
) -> Result<bool> {
    let name = method.attr_name();
    if own_dict_contains(cls, name) {
        return Ok(true);
    }
    let function = make_method(method, name, &format!("{cls_qualname}.{name}"), spec)?;
    set_attr(interp, cls, name, function)?;
    Ok(false)
}

/// `_set_qualname(cls, value)`.
pub(super) fn set_qualname(interp: &mut Interpreter, cls: &Value, value: &Value) -> Result<()> {
    let function_type = types_attr(interp, "FunctionType")?;
    if super::support::isinstance(interp, value, &function_type)?
        || value.as_function_rc().is_some()
    {
        let qualname = class_qualname(interp, cls)?;
        let name = interp.get_attr(value, "__name__")?;
        let name = str_of(interp, &name)?;
        if let Some(rc) = value.as_function_rc()
            && matches!(rc.kind, crate::value::UserFunctionKind::Builtin(_))
        {
            rc.set_user_qualname(format!("{qualname}.{name}"));
        } else {
            set_attr(
                interp,
                value,
                "__qualname__",
                Value::string(format!("{qualname}.{name}")),
            )?;
        }
    }
    Ok(())
}

/// `_set_new_attribute(cls, name, value)`.
pub(super) fn set_new_attribute(
    interp: &mut Interpreter,
    cls: &Value,
    name: &str,
    value: Value,
) -> Result<bool> {
    let in_dict = match as_class(cls) {
        Some(class) => class.borrow().attrs.contains_key(name),
        None => {
            let dict = interp.get_attr(cls, "__dict__")?;
            crate::builtin_modules::bz2::support::compare(
                interp,
                &Value::string(name),
                crate::ast::BinaryOp::In,
                &dict,
            )?
        }
    };
    if in_dict {
        return Ok(true);
    }
    set_qualname(interp, cls, &value)?;
    set_attr(interp, cls, name, value)?;
    Ok(false)
}

// ---------------------------------------------------------------------------
// _process_class
// ---------------------------------------------------------------------------

/// `inspect.get_annotations(cls)`: the class's own annotations.
fn class_annotations(interp: &mut Interpreter, cls: &Value) -> Result<Vec<(Value, Value)>> {
    let ann = match as_class(cls) {
        Some(class) => own_class_attr(&class, "__annotations__"),
        None => {
            let dict = getattr_opt(interp, cls, "__dict__")?;
            match dict {
                Some(dict) if !dict.is_none() => {
                    let value = call_method(
                        interp,
                        &dict,
                        "get",
                        &[Value::string("__annotations__"), Value::none()],
                    )?;
                    (!value.is_none()).then_some(value)
                }
                _ => None,
            }
        }
    };
    let Some(ann) = ann.filter(|ann| !ann.is_none()) else {
        return Ok(Vec::new());
    };
    if !super::support::isinstance_builtin(interp, &ann, "dict")? {
        let text = repr_of(interp, cls)?;
        return Err(value_error(format!(
            "{text}.__annotations__ is neither a dict nor None"
        )));
    }
    let items = call_method(interp, &ann, "items", &[])?;
    let mut pairs = Vec::new();
    for item in interp.collect_iterable(&items)? {
        let pair = interp.collect_iterable(&item)?;
        if let [key, value] = pair.as_slice() {
            pairs.push((key.clone(), value.clone()));
        }
    }
    Ok(pairs)
}

/// The `fields.values()` of a base's `__dataclass_fields__`.
fn field_values(interp: &mut Interpreter, fields: &Value) -> Result<Vec<Value>> {
    if let Some(dict) = fields.as_dict() {
        return Ok(dict.values().cloned().collect());
    }
    let values = call_method(interp, fields, "values", &[])?;
    interp.collect_iterable(&values)
}

/// `_process_class(cls, init, repr, eq, order, unsafe_hash, frozen,
/// match_args, kw_only, slots, weakref_slot)`.
pub(super) fn process_class(
    interp: &mut Interpreter,
    cls: Value,
    options: &Options,
) -> Result<Value> {
    let generation = generation()?;
    // `cls.__module__ in sys.modules` picks the generated functions'
    // globals (and so their `__module__`) in CPython.
    let cls_module = interp.get_attr(&cls, "__module__")?;
    let module = sys_module(interp, &cls_module)?;
    let functions_module = if module.is_none() {
        Value::none()
    } else {
        getattr_or(interp, &module, "__name__", Value::none())?
    };

    let params = new_params(interp, &options.values)?;
    set_attr(interp, &cls, "__dataclass_params__", params)?;

    // Find our base classes in reverse MRO order, and exclude ourselves.
    let mut fields: IndexMap<String, Value> = IndexMap::new();
    let mut any_frozen_base = false;
    let mut has_dataclass_bases = false;
    let mro = interp.get_attr(&cls, "__mro__")?;
    let mro = interp.collect_iterable(&mro)?;
    for base in mro.iter().skip(1).rev() {
        let Some(base_fields) = getattr_opt(interp, base, "__dataclass_fields__")? else {
            continue;
        };
        if base_fields.is_none() {
            continue;
        }
        has_dataclass_bases = true;
        for field in field_values(interp, &base_fields)? {
            let name = interp.get_attr(&field, "name")?;
            let name = str_of(interp, &name)?;
            fields.insert(name, field);
        }
        let base_params = interp.get_attr(base, "__dataclass_params__")?;
        let frozen = interp.get_attr(&base_params, "frozen")?;
        if truthy(interp, &frozen)? {
            any_frozen_base = true;
        }
    }

    // Annotations defined specifically in this class (not in base classes).
    let cls_annotations = class_annotations(interp, &cls)?;

    let mut cls_fields = Vec::new();
    let mut kw_only_seen = false;
    let mut kw_only = options.values[Options::KW_ONLY].clone();
    let dataclasses = dataclasses_module(interp, &generation)?;
    for (name, ty) in &cls_annotations {
        let mut marker = is_kw_only(interp, ty, &dataclasses)?;
        if !marker
            && super::support::isinstance_builtin(interp, ty, "str")?
            && let Some(text) = text_of(ty)
        {
            let kw_only_value = interp.get_attr(&dataclasses, "KW_ONLY")?;
            marker = is_type(
                interp,
                &text,
                &cls,
                &dataclasses,
                &kw_only_value,
                Marker::KwOnly,
            )?;
        }
        if marker {
            // Switch the default to kw_only=True, and ignore this
            // annotation: it's not a real field.
            if kw_only_seen {
                let text = repr_of(interp, name)?;
                return Err(type_error(format!(
                    "{text} is KW_ONLY, but KW_ONLY has already been specified"
                )));
            }
            kw_only_seen = true;
            kw_only = Value::bool_(true);
        } else {
            cls_fields.push(get_field(interp, &cls, name, ty, &kw_only)?);
        }
    }

    for field in &cls_fields {
        let name = interp.get_attr(field, "name")?;
        let name = str_of(interp, &name)?;
        fields.insert(name.clone(), field.clone());
        // If the class attribute (which is the default value for this field)
        // exists and is of type 'Field', replace it with the real default.
        let current = getattr_or(interp, &cls, &name, Value::none())?;
        if is_instance_of(&current, &generation.field_class) {
            let default = interp.get_attr(field, "default")?;
            if generation.is_missing(&default) {
                interp.delete_attr(cls.clone(), &name)?;
            } else {
                set_attr(interp, &cls, &name, default)?;
            }
        }
    }

    // Do we have any Field members that don't also have annotations?
    if let Some(class) = as_class(&cls) {
        let entries: Vec<(String, Value)> = class
            .borrow()
            .attrs
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        for (name, value) in entries {
            if is_instance_of(&value, &generation.field_class)
                && !cls_annotations
                    .iter()
                    .any(|(key, _)| key.as_str() == Some(name.as_str()))
            {
                return Err(type_error(format!(
                    "{} is a field but has no type annotation",
                    Value::string(&name).repr_raw()
                )));
            }
        }
    }

    let frozen = options.flag(interp, Options::FROZEN)?;
    // Check rules that apply if we are derived from any dataclasses.
    if has_dataclass_bases {
        if any_frozen_base && !frozen {
            return Err(type_error(
                "cannot inherit non-frozen dataclass from a frozen one",
            ));
        }
        if !any_frozen_base && frozen {
            return Err(type_error(
                "cannot inherit frozen dataclass from a non-frozen one",
            ));
        }
    }

    // Remember all of the fields on our class (including bases).  This also
    // marks this class as being a dataclass.
    let fields_dict = super::support::new_dict();
    for (name, field) in &fields {
        interp.dict_set_value(&fields_dict, Value::string(name), field.clone())?;
    }
    set_attr(interp, &cls, "__dataclass_fields__", fields_dict)?;

    // Was this class defined with an explicit __hash__?
    let class_hash = as_class(&cls).and_then(|class| own_class_attr(&class, "__hash__"));
    let has_explicit_hash = match &class_hash {
        None => false,
        Some(hash) => !(hash.is_none() && own_dict_contains(&cls, "__eq__")),
    };

    let init = options.flag(interp, Options::INIT)?;
    let repr = options.flag(interp, Options::REPR)?;
    let eq = options.flag(interp, Options::EQ)?;
    let order = options.flag(interp, Options::ORDER)?;
    let unsafe_hash = options.flag(interp, Options::UNSAFE_HASH)?;
    let match_args = options.flag(interp, Options::MATCH_ARGS)?;
    let slots = options.flag(interp, Options::SLOTS)?;
    let weakref_slot = options.flag(interp, Options::WEAKREF_SLOT)?;

    // If we're generating ordering methods, we must be generating the eq
    // methods.
    if order && !eq {
        return Err(value_error("eq must be true if order is true"));
    }

    let mut infos = Vec::with_capacity(fields.len());
    for field in fields.values() {
        infos.push(read_field(interp, &generation, field)?);
    }

    // Include InitVars and regular fields (so, not ClassVars).
    let all_init: Vec<&FieldInfo> = infos
        .iter()
        .filter(|f| matches!(f.kind, Some(FieldKind::Field | FieldKind::InitVar)))
        .collect();
    let std_init: Vec<&FieldInfo> = all_init
        .iter()
        .copied()
        .filter(|f| f.init && !f.kw_only)
        .collect();
    let kw_only_init: Vec<&FieldInfo> = all_init
        .iter()
        .copied()
        .filter(|f| f.init && f.kw_only)
        .collect();

    let init_spec = if init {
        let has_post_init = super::support::hasattr(interp, &cls, "__post_init__")?;
        Some(init_spec(
            &generation,
            &all_init,
            &std_init,
            &kw_only_init,
            frozen,
            has_post_init,
            fields.contains_key("self"),
            slots,
        )?)
    } else {
        None
    };

    // Get the fields as a list, and include only real fields.
    let field_list: Vec<&FieldInfo> = infos
        .iter()
        .filter(|f| f.kind == Some(FieldKind::Field))
        .collect();
    let mut hash_fields = Vec::new();
    for f in &field_list {
        let included = if f.hash.is_none() {
            f.compare
        } else {
            truthy(interp, &f.hash)?
        };
        if included {
            hash_fields.push(f.name.clone());
        }
    }
    let spec = Rc::new(ClassSpec {
        class: as_class(&cls).map_or_else(std::rc::Weak::new, |class| Rc::downgrade(&class)),
        module: functions_module,
        init: init_spec,
        repr_fields: field_list
            .iter()
            .filter(|f| f.repr)
            .map(|f| f.name.clone())
            .collect(),
        compare_fields: field_list
            .iter()
            .filter(|f| f.compare)
            .map(|f| f.name.clone())
            .collect(),
        hash_fields,
        frozen_fields: field_list.iter().map(|f| f.name.clone()).collect(),
        plain_reads: std::cell::RefCell::new(None),
        init_writes: std::cell::RefCell::new(None),
    });

    let cls_qualname = class_qualname(interp, &cls)?;
    if init && !own_dict_contains(&cls, "__init__") {
        let function = make_method(
            Method::Init,
            "__init__",
            &format!("{cls_qualname}.__init__"),
            &spec,
        )?;
        if let Some(init) = spec.init.as_ref() {
            init_function_attrs(&generation, &function, init)?;
        }
        set_attr(interp, &cls, "__init__", function)?;
    }

    if repr && !own_dict_contains(&cls, "__repr__") {
        let inner = make_method(
            Method::ReprInner,
            "__repr__",
            "__create_fn__.<locals>.__repr__",
            &spec,
        )?;
        let wrapper = make_method(
            Method::Repr,
            "__repr__",
            &format!("{cls_qualname}.__repr__"),
            &spec,
        )?;
        methods::add_function_attrs(&wrapper, vec![("__wrapped__", inner)])?;
        set_attr(interp, &cls, "__repr__", wrapper)?;
    }

    if eq {
        set_new_method(interp, &cls, &cls_qualname, Method::Eq, &spec)?;
    }

    if order {
        for method in Method::ORDER {
            if set_new_method(interp, &cls, &cls_qualname, method, &spec)? {
                let name = class_name(interp, &cls)?;
                return Err(type_error(format!(
                    "Cannot overwrite attribute {} in class {name}. Consider using functools.total_ordering",
                    method.attr_name()
                )));
            }
        }
    }

    if frozen {
        for method in [Method::SetAttr, Method::DelAttr] {
            if set_new_method(interp, &cls, &cls_qualname, method, &spec)? {
                let name = class_name(interp, &cls)?;
                return Err(type_error(format!(
                    "Cannot overwrite attribute {} in class {name}",
                    method.attr_name()
                )));
            }
        }
    }

    // Decide if/how we're going to create a hash function.
    match (unsafe_hash, eq, frozen, has_explicit_hash) {
        (false, true, false, false) => set_attr(interp, &cls, "__hash__", Value::none())?,
        (false, true, true, false) | (true, _, _, false) => {
            let function = make_method(
                Method::Hash,
                "__hash__",
                &format!("{cls_qualname}.__hash__"),
                &spec,
            )?;
            set_attr(interp, &cls, "__hash__", function)?;
        }
        (true, _, _, true) => {
            let name = class_name(interp, &cls)?;
            return Err(type_error(format!(
                "Cannot overwrite attribute __hash__ in class {name}"
            )));
        }
        _ => {}
    }

    let doc = interp.get_attr(&cls, "__doc__")?;
    if !truthy(interp, &doc)? {
        // Create a class doc-string.
        let text_sig = text_signature(interp, &cls)?;
        let name = interp.get_attr(&cls, "__name__")?;
        let doc = interp.eval_binary(name, crate::ast::BinaryOp::Add, Value::string(text_sig))?;
        set_attr(interp, &cls, "__doc__", doc)?;
    }

    if match_args {
        let names: Vec<Value> = std_init.iter().map(|f| Value::string(&f.name)).collect();
        set_new_attribute(interp, &cls, "__match_args__", Value::tuple(names))?;
    }

    // It's an error to specify weakref_slot if slots is False.
    if weakref_slot && !slots {
        return Err(type_error("weakref_slot is True but slots is False"));
    }
    let cls = if slots {
        add_slots(interp, cls, frozen, weakref_slot)?
    } else {
        cls
    };

    let abc = interp.load_module("abc")?;
    call_method(
        interp,
        &abc,
        "update_abstractmethods",
        std::slice::from_ref(&cls),
    )?;
    Ok(cls)
}

/// The `__defaults__`, `__kwdefaults__` and `__annotations__` of the
/// generated `__init__`.
fn init_function_attrs(generation: &Generation, function: &Value, init: &InitSpec) -> Result<()> {
    let param_default = |name: &str| -> Option<(Value, Value)> {
        let field = init.fields.iter().find(|f| f.name == name)?;
        let default = match (&field.default, &field.factory) {
            (Some(default), _) => Some(default.clone()),
            (None, Some(_)) => Some(generation.has_default_factory.clone()),
            (None, None) => None,
        };
        Some((field.ty.clone(), default.unwrap_or_else(Value::unset)))
    };
    let mut defaults = Vec::new();
    let annotations = super::support::new_dict();
    for name in &init.params[1..] {
        if let Some((ty, default)) = param_default(name) {
            annotations.dict_insert(PyKey::str_from(name), ty)?;
            if !default.is_unset() {
                defaults.push(default);
            }
        }
    }
    let kwdefaults = super::support::new_dict();
    let mut any_kwdefault = false;
    for name in &init.kwonly {
        if let Some((ty, default)) = param_default(name) {
            annotations.dict_insert(PyKey::str_from(name), ty)?;
            if !default.is_unset() {
                kwdefaults.dict_insert(PyKey::str_from(name), default)?;
                any_kwdefault = true;
            }
        }
    }
    annotations.dict_insert(PyKey::str_from("return"), Value::none())?;
    let defaults = if defaults.is_empty() {
        Value::none()
    } else {
        Value::tuple(defaults)
    };
    let kwdefaults = if any_kwdefault {
        kwdefaults
    } else {
        Value::none()
    };
    methods::add_function_attrs(
        function,
        vec![
            ("__defaults__", defaults),
            ("__kwdefaults__", kwdefaults),
            ("__annotations__", annotations),
        ],
    )
}

#[allow(clippy::too_many_arguments)]
fn init_spec(
    generation: &Generation,
    all_init: &[&FieldInfo],
    std_init: &[&FieldInfo],
    kw_only_init: &[&FieldInfo],
    frozen: bool,
    has_post_init: bool,
    self_is_field: bool,
    slots: bool,
) -> Result<InitSpec> {
    // Make sure we don't have fields without defaults following fields with
    // defaults.
    let has_default = |f: &FieldInfo| {
        !(generation.is_missing(&f.default) && generation.is_missing(&f.default_factory))
    };
    let mut seen_default = false;
    for f in std_init {
        if has_default(f) {
            seen_default = true;
        } else if seen_default {
            return Err(type_error(format!(
                "non-default argument {} follows default argument",
                Value::string(&f.name).repr_raw()
            )));
        }
    }
    let self_name = if self_is_field {
        "__dataclass_self__"
    } else {
        "self"
    };
    let mut params = vec![self_name.to_string()];
    params.extend(std_init.iter().map(|f| f.name.clone()));
    let defaults = std_init.iter().filter(|f| has_default(f)).count();
    let kwonly: Vec<String> = kw_only_init.iter().map(|f| f.name.clone()).collect();
    let kwonly_required = kw_only_init.iter().map(|f| !has_default(f)).collect();
    let fields = all_init
        .iter()
        .map(|f| {
            let slot = if !f.init {
                None
            } else if f.kw_only {
                kwonly
                    .iter()
                    .position(|name| *name == f.name)
                    .map(|i| params.len() + i)
            } else {
                params
                    .iter()
                    .skip(1)
                    .position(|name| *name == f.name)
                    .map(|i| i + 1)
            };
            InitField {
                name: f.name.clone(),
                ty: f.ty.clone(),
                initvar: f.kind == Some(FieldKind::InitVar),
                init: f.init,
                default: (!generation.is_missing(&f.default)).then(|| f.default.clone()),
                factory: (!generation.is_missing(&f.default_factory))
                    .then(|| f.default_factory.clone()),
                slot,
            }
        })
        .collect();
    Ok(InitSpec {
        params,
        defaults,
        kwonly,
        kwonly_required,
        fields,
        frozen,
        has_post_init,
        slots,
    })
}

// ---------------------------------------------------------------------------
// The class __doc__ signature
// ---------------------------------------------------------------------------

/// `inspect.formatannotation(annotation)`.
fn format_annotation(interp: &mut Interpreter, annotation: &Value) -> Result<String> {
    let module = getattr_opt(interp, annotation, "__module__")?;
    if module.as_ref().and_then(Value::as_str) == Some("typing") {
        let text = repr_of(interp, annotation)?;
        return Ok(strip_typing_prefixes(&text));
    }
    let generic_alias = types_attr(interp, "GenericAlias")?;
    if super::support::isinstance(interp, annotation, &generic_alias)? {
        return str_of(interp, annotation);
    }
    if super::support::isinstance_builtin(interp, annotation, "type")? {
        let module = interp.get_attr(annotation, "__module__")?;
        let qualname = interp.get_attr(annotation, "__qualname__")?;
        let qualname = str_of(interp, &qualname)?;
        if module.as_str() == Some("builtins") {
            return Ok(qualname);
        }
        let module = str_of(interp, &module)?;
        return Ok(format!("{module}.{qualname}"));
    }
    repr_of(interp, annotation)
}

#[cfg(test)]
pub(super) fn strip_typing_prefixes_for_tests(text: &str) -> String {
    strip_typing_prefixes(text)
}

/// `re.sub(r'[\w\.]+', lambda m: m.group().removeprefix('typing.'), text)`.
fn strip_typing_prefixes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut String| {
        out.push_str(token.strip_prefix("typing.").unwrap_or(token));
        token.clear();
    };
    for c in text.chars() {
        if is_word(c) || c == '.' {
            token.push(c);
        } else {
            flush(&mut token, &mut out);
            out.push(c);
        }
    }
    flush(&mut token, &mut out);
    out
}

/// Whether the metaclass of `cls` overrides `type.__call__`.
fn metaclass_overrides_call(interp: &mut Interpreter, cls: &Value) -> Result<bool> {
    let meta = type_of(cls);
    let Some(meta) = as_class(&meta) else {
        return Ok(true);
    };
    let type_class = crate::interpreter::type_class_singleton();
    if Rc::ptr_eq(&meta, &type_class) {
        return Ok(false);
    }
    for class in super::support::mro_classes(interp, &meta)? {
        if Rc::ptr_eq(&class, &type_class) || class.borrow().name == "object" {
            continue;
        }
        if class.borrow().attrs.contains_key("__call__") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The generated `__init__` `inspect.signature(cls)` would read, if the
/// signature is the generated one.
fn native_signature_spec(
    interp: &mut Interpreter,
    cls: &Value,
) -> Result<Option<Option<Rc<ClassSpec>>>> {
    let Some(class) = as_class(cls) else {
        return Ok(None);
    };
    if metaclass_overrides_call(interp, cls)? {
        return Ok(None);
    }
    let object = crate::interpreter::object_class_singleton();
    for base in super::support::mro_classes(interp, &class)? {
        if Rc::ptr_eq(&base, &object) {
            break;
        }
        let new = own_class_attr(&base, "__new__");
        let init = own_class_attr(&base, "__init__");
        if new.is_some() {
            return Ok(None);
        }
        if let Some(init) = init {
            return Ok(methods::generated_init_spec(&init).map(Some));
        }
        // A builtin base (`int`, `list`, ...) has its own constructor.
        if crate::interpreter::is_primitive_class(&base) {
            return Ok(None);
        }
    }
    Ok(Some(None))
}

/// `str(inspect.signature(cls)).replace(' -> None', '')`, or `''` when the
/// signature cannot be determined.
fn text_signature(interp: &mut Interpreter, cls: &Value) -> Result<String> {
    match native_signature_spec(interp, cls)? {
        Some(Some(spec)) => {
            let Some(init) = spec.init.as_ref() else {
                return python_text_signature(interp, cls);
            };
            let generation = generation()?;
            let mut parts = Vec::new();
            let mut star = false;
            let positional = init.params.iter().skip(1).map(|name| (name, false));
            let keyword = init.kwonly.iter().map(|name| (name, true));
            for (name, is_kwonly) in positional.chain(keyword) {
                if is_kwonly && !star {
                    parts.push("*".to_string());
                    star = true;
                }
                let field = init
                    .fields
                    .iter()
                    .find(|f| f.name == *name)
                    .ok_or_else(|| PyError::runtime("dataclasses: init field missing".into()))?;
                let mut text = format!("{name}: {}", format_annotation(interp, &field.ty)?);
                if let Some(default) = &field.default {
                    text.push_str(" = ");
                    text.push_str(&repr_of(interp, default)?);
                } else if field.factory.is_some() {
                    text.push_str(" = ");
                    text.push_str(&repr_of(interp, &generation.has_default_factory)?);
                }
                parts.push(text);
            }
            let text = format!("({}) -> None", parts.join(", "));
            Ok(text.replace(" -> None", ""))
        }
        Some(None) => Ok("()".to_string()),
        None => python_text_signature(interp, cls),
    }
}

/// `str(inspect.signature(cls)).replace(' -> None', '')` through the
/// `inspect` module, `''` on `TypeError` / `ValueError`.
fn python_text_signature(interp: &mut Interpreter, cls: &Value) -> Result<String> {
    let inspect = interp.load_module("inspect")?;
    let signature = interp.get_attr(&inspect, "signature")?;
    let result = try_except(interp, "TypeError", |interp| {
        try_except(interp, "ValueError", |interp| {
            call(interp, signature, std::slice::from_ref(cls))
        })
    })?;
    match result {
        Ok(Ok(sig)) => Ok(str_of(interp, &sig)?.replace(" -> None", "")),
        _ => Ok(String::new()),
    }
}

// ---------------------------------------------------------------------------
// _add_slots
// ---------------------------------------------------------------------------

/// `_get_slots(cls)`.
fn get_slots(interp: &mut Interpreter, class: &ClassRc) -> Result<Vec<Value>> {
    match own_class_attr(class, "__slots__") {
        // A class which does not define __slots__ at all is equivalent to a
        // class defining __slots__ = ('__dict__', '__weakref__').
        None => Ok(vec![
            Value::string("__dict__"),
            Value::string("__weakref__"),
        ]),
        Some(slot) if slot.is_none() => Ok(vec![
            Value::string("__dict__"),
            Value::string("__weakref__"),
        ]),
        Some(slot) if super::support::isinstance_builtin(interp, &slot, "str")? => Ok(vec![slot]),
        Some(iterable) => {
            if super::support::hasattr(interp, &iterable, "__next__")? {
                let name = class.borrow().name.clone();
                return Err(type_error(format!(
                    "Slots of '{name}' cannot be determined"
                )));
            }
            interp.collect_iterable(&iterable)
        }
    }
}

/// `_add_slots(cls, is_frozen, weakref_slot)`: recreate `cls` with
/// `__slots__`.
pub(super) fn add_slots(
    interp: &mut Interpreter,
    cls: Value,
    is_frozen: bool,
    weakref_slot: bool,
) -> Result<Value> {
    let class = as_class(&cls).ok_or_else(|| type_error("_add_slots() requires a class"))?;
    // Make sure __slots__ isn't already set.
    if class.borrow().attrs.contains_key("__slots__") {
        let name = class_name(interp, &cls)?;
        return Err(type_error(format!("{name} already specifies __slots__")));
    }

    // Create a new dict for our new class.
    let mut cls_dict: IndexMap<String, Value> = class
        .borrow()
        .attrs
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let mut field_names = Vec::new();
    for field in super::convert::fields_of(interp, &cls)? {
        let name = interp.get_attr(&field, "name")?;
        field_names.push(str_of(interp, &name)?);
    }
    // Make sure slots don't overlap with those in base classes.
    let mro = super::support::mro_classes(interp, &class)?;
    let mut inherited: Vec<String> = Vec::new();
    if mro.len() > 2 {
        for base in &mro[1..mro.len() - 1] {
            for slot in get_slots(interp, base)? {
                inherited.push(str_of(interp, &slot)?);
            }
        }
    }
    let mut slots: Vec<Value> = Vec::new();
    for name in field_names
        .iter()
        .map(String::as_str)
        .chain(weakref_slot.then_some("__weakref__"))
    {
        if !inherited.iter().any(|slot| slot == name) {
            slots.push(Value::string(name));
        }
    }
    cls_dict.insert("__slots__".to_string(), Value::tuple(slots));
    for name in &field_names {
        // Remove our attributes, if present.
        cls_dict.shift_remove(name);
    }
    // Remove __dict__ itself.
    cls_dict.shift_remove("__dict__");
    // Clear existing `__weakref__` descriptor, it belongs to a previous type.
    cls_dict.shift_remove("__weakref__");

    // And finally create the class.
    let qualname = getattr_opt(interp, &cls, "__qualname__")?;
    let name = interp.get_attr(&cls, "__name__")?;
    let bases = interp.get_attr(&cls, "__bases__")?;
    let dict = super::support::new_dict();
    for (key, value) in &cls_dict {
        interp.dict_set_value(&dict, Value::string(key), value.clone())?;
    }
    let metaclass = type_of(&cls);
    let new_cls = call(interp, metaclass, &[name, bases, dict])?;
    if let Some(qualname) = qualname.filter(|q| !q.is_none()) {
        set_attr(interp, &new_cls, "__qualname__", qualname)?;
    }

    if is_frozen {
        // Need this for pickling frozen classes with slots.
        if !cls_dict.contains_key("__getstate__") {
            let function = methods::state_function(methods::GETSTATE_FN, "_dataclass_getstate");
            set_attr(interp, &new_cls, "__getstate__", function)?;
        }
        if !cls_dict.contains_key("__setstate__") {
            let function = methods::state_function(methods::SETSTATE_FN, "_dataclass_setstate");
            set_attr(interp, &new_cls, "__setstate__", function)?;
        }
    }
    Ok(new_cls)
}

// ---------------------------------------------------------------------------
// Python-level entry points
// ---------------------------------------------------------------------------

/// `_process_class(...)` called from Python.
pub(super) fn process_class_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::PROCESS_CLASS, args)?;
    let cls = bound.or_none(0);
    let values = (1..=10).map(|i| bound.or_none(i)).collect();
    process_class(interp, cls, &Options { values })
}

/// `_get_field(cls, a_name, a_type, default_kw_only)` called from Python.
pub(super) fn get_field_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::GET_FIELD, args)?;
    let cls = bound.or_none(0);
    let name = bound.or_none(1);
    let ty = bound.or_none(2);
    let kw_only = bound.or_none(3);
    get_field(interp, &cls, &name, &ty, &kw_only)
}

pub(super) fn is_classvar_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::IS_CLASSVAR, args)?;
    let a_type = bound.or_none(0);
    let typing = bound.or_none(1);
    Ok(Value::bool_(is_classvar(interp, &a_type, &typing)?))
}

pub(super) fn is_initvar_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::IS_INITVAR, args)?;
    let a_type = bound.or_none(0);
    let dataclasses = bound.or_none(1);
    Ok(Value::bool_(is_initvar(interp, &a_type, &dataclasses)?))
}

pub(super) fn is_kw_only_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::IS_KW_ONLY, args)?;
    let a_type = bound.or_none(0);
    let dataclasses = bound.or_none(1);
    Ok(Value::bool_(is_kw_only(interp, &a_type, &dataclasses)?))
}

pub(super) fn set_qualname_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::SET_QUALNAME, args)?;
    let cls = bound.or_none(0);
    let value = bound.or_none(1);
    set_qualname(interp, &cls, &value)?;
    Ok(value)
}

pub(super) fn set_new_attribute_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::SET_NEW_ATTRIBUTE, args)?;
    let cls = bound.or_none(0);
    let name = bound.or_none(1);
    let value = bound.or_none(2);
    let name = str_of(interp, &name)?;
    Ok(Value::bool_(set_new_attribute(interp, &cls, &name, value)?))
}

pub(super) fn add_slots_entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::ADD_SLOTS, args)?;
    let cls = bound.or_none(0);
    let is_frozen = bound.or_none(1);
    let weakref_slot = bound.or_none(2);
    let is_frozen = truthy(interp, &is_frozen)?;
    let weakref_slot = truthy(interp, &weakref_slot)?;
    add_slots(interp, cls, is_frozen, weakref_slot)
}
