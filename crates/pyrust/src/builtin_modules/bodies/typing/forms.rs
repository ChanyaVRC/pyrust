//! CPython 3.12 `_SpecialForm` (`Self`, `Never`, `NoReturn`,
//! `LiteralString`, `TypeAlias`, `Concatenate`, `Unpack`, `Required`,
//! `NotRequired`, `TypeGuard`), `Annotated` with its `_AnnotatedAlias`, and
//! the `_UnpackGenericAlias` / `_ConcatenateGenericAlias` alias families.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyInstance, Value, ValueKind};

use super::args::{self, bind};
use super::generation::{self, NativeClass};
use super::support::{ClassRc, own_attr, repr_of, str_of, tuple_items, type_error, type_repr};
use super::{aliases, special_aliases};

/// The `_SpecialForm` instances of the module, in CPython's definition order.
pub(super) const SPECIAL_FORMS: &[&str] = &[
    "NoReturn",
    "Never",
    "Self",
    "LiteralString",
    "TypeAlias",
    "Concatenate",
    "TypeGuard",
    "Unpack",
    "Required",
    "NotRequired",
];

fn receiver(args: &[ExpandedCallArg]) -> Result<Value> {
    args.first()
        .map(|argument| argument.value.clone())
        .ok_or_else(|| type_error("descriptor requires a typing object"))
}

fn positional(args: &[ExpandedCallArg], index: usize) -> Value {
    args.iter()
        .filter(|argument| argument.name.is_none())
        .nth(index)
        .map(|argument| argument.value.clone())
        .unwrap_or_else(Value::none)
}

// ── _SpecialForm ─────────────────────────────────────────────────────────────

/// A natively built `_SpecialForm` instance named `name`.
pub(super) fn make_special_form(class: &ClassRc, name: &str) -> Value {
    let mut attrs = InstanceAttrs::with_capacity(2);
    attrs.insert("_name", Value::string(name));
    attrs.insert(
        "__doc__",
        super::docs::special_form(name).map_or_else(Value::none, Value::string),
    );
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs,
    })))
}

/// The `_name` of a `_SpecialForm` instance (`"Self"`), if `value` is one.
pub(super) fn special_form_instance_name(value: &Value) -> Option<String> {
    if !generation::is_native_instance(NativeClass::SpecialForm, value) {
        return None;
    }
    own_attr(value, "_name").and_then(|name| name.as_str().map(str::to_owned))
}

/// True when `value` is the `_SpecialForm` named `name` from any import.
pub(super) fn is_special_form_named(value: &Value, name: &str) -> bool {
    special_form_instance_name(value).as_deref() == Some(name)
}

fn form_name(this: &Value) -> String {
    own_attr(this, "_name")
        .and_then(|name| name.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn form_repr(this: &Value) -> String {
    format!("typing.{}", form_name(this))
}

/// `_SpecialForm.__init__(self, getitem)`.
pub(super) fn special_form_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut bound = bind(&args::SPECIAL_FORM_INIT, args)?;
    let this = bound.or_none(0);
    let getitem = bound.or_none(1);
    let name = interp.get_attr(&getitem, "__name__")?;
    let doc = interp.get_attr(&getitem, "__doc__")?;
    interp.assign_attr(this.clone(), "_getitem", getitem)?;
    interp.assign_attr(this.clone(), "_name", name)?;
    interp.assign_attr(this, "__doc__", doc)?;
    Ok(Value::none())
}

/// `_Final.__init_subclass__(cls, /, *args, **kwds)`: only the typing module's
/// own subclasses pass `_root=True`.
pub(super) fn special_form_init_subclass(args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|arg| arg.name.as_deref() == Some("_root")) {
        return Ok(Value::none());
    }
    Err(type_error("Cannot subclass special typing classes"))
}

/// `_SpecialForm.__getattr__(self, item)`.
pub(super) fn special_form_getattr(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    let item = positional(&args[1..], 0);
    let item = item.as_str().map(str::to_owned).unwrap_or_default();
    if item == "__name__" || item == "__qualname__" {
        return Ok(own_attr(&this, "_name").unwrap_or_else(Value::none));
    }
    Err(PyError::attribute_error(item.clone(), Some(item), None))
}

pub(super) fn special_form_mro_entries(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    Err(type_error(format!("Cannot subclass {}", form_repr(&this))))
}

pub(super) fn special_form_repr(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    Ok(Value::string(form_repr(&this)))
}

pub(super) fn special_form_reduce(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    Ok(own_attr(&this, "_name").unwrap_or_else(Value::none))
}

pub(super) fn special_form_call(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    Err(type_error(format!(
        "Cannot instantiate {}",
        form_repr(&this)
    )))
}

pub(super) fn special_form_or(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    special_aliases::union_with(interp, this, positional(&args[1..], 0), false)
}

pub(super) fn special_form_ror(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    special_aliases::union_with(interp, this, positional(&args[1..], 0), true)
}

pub(super) fn special_form_instancecheck(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    Err(type_error(format!(
        "{} cannot be used with isinstance()",
        form_repr(&this)
    )))
}

pub(super) fn special_form_subclasscheck(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    Err(type_error(format!(
        "{} cannot be used with issubclass()",
        form_repr(&this)
    )))
}

/// `_SpecialForm.__getitem__(self, parameters)`: `self._getitem(self,
/// parameters)`, with the module's own forms implemented natively.
pub(super) fn special_form_getitem(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    let parameters = positional(&args[1..], 0);
    if let Some(getitem) = own_attr(&this, "_getitem") {
        return super::support::call(interp, getitem, &[this, parameters]);
    }
    let name = form_name(&this);
    let repr = form_repr(&this);
    match name.as_str() {
        "NoReturn" | "Never" | "Self" | "LiteralString" | "TypeAlias" => {
            Err(type_error(format!("{repr} is not subscriptable")))
        }
        "Required" | "NotRequired" => {
            let msg = format!("{name} accepts only a single type.");
            let item = special_aliases::type_check(interp, parameters, &msg)?;
            aliases::make_unnamed_alias(interp, this, vec![item])
        }
        "TypeGuard" => {
            let msg = format!("{repr} accepts only single type.");
            let item = special_aliases::type_check(interp, parameters, &msg)?;
            aliases::make_unnamed_alias(interp, this, vec![item])
        }
        "Unpack" => {
            let msg = format!("{repr} accepts only single type.");
            let item = special_aliases::type_check(interp, parameters, &msg)?;
            make_native_alias(interp, NativeClass::UnpackGenericAlias, this, vec![item])
        }
        "Concatenate" => concatenate_getitem(interp, this, parameters),
        _ => Err(type_error(format!("{repr} is not subscriptable"))),
    }
}

/// The `kind` class of the import that owns `anchor` (a special form, an
/// alias or a class), for an old module generation's objects.
fn owning_class(anchor: &Value, kind: NativeClass) -> Result<ClassRc> {
    let anchor_class = match anchor.kind() {
        ValueKind::PyClass(class) => Some(Rc::clone(class)),
        ValueKind::PyInstance(instance) => Some(Rc::clone(&instance.borrow().class)),
        _ => None,
    };
    anchor_class
        .and_then(|class| generation::paired_native_class(&class, kind))
        .or_else(|| generation::current_native_class(kind))
        .ok_or_else(|| PyError::runtime("typing: alias class is not initialised".into()))
}

/// An alias of the native family `kind` (`_UnpackGenericAlias`, ...).
fn make_native_alias(
    interp: &mut Interpreter,
    kind: NativeClass,
    origin: Value,
    args: Vec<Value>,
) -> Result<Value> {
    let class = owning_class(&origin, kind)?;
    let instance = aliases::new_alias_instance(interp, class, origin, args, Value::none(), true)?;
    Ok(Value::py_instance(instance))
}

fn is_paramspec(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::PyInstance(instance)
        if crate::interpreter::is_paramspec_class(&instance.borrow().class))
}

fn is_typevartuple(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::PyInstance(instance)
        if crate::interpreter::is_typevartuple_class(&instance.borrow().class))
}

/// `Concatenate[*parameters]`.
fn concatenate_getitem(interp: &mut Interpreter, this: Value, parameters: Value) -> Result<Value> {
    if matches!(parameters.kind(), ValueKind::Tuple([])) {
        return Err(type_error("Cannot take a Concatenate of no types."));
    }
    let parameters = tuple_items(&parameters);
    let last = parameters.last().cloned().unwrap_or_else(Value::none);
    if !(matches!(last.kind(), ValueKind::Ellipsis) || is_paramspec(&last)) {
        return Err(type_error(
            "The last parameter to Concatenate should be a ParamSpec variable or ellipsis.",
        ));
    }
    let msg = "Concatenate[arg, ...]: each arg must be a type.";
    let mut checked = Vec::with_capacity(parameters.len());
    for parameter in &parameters[..parameters.len() - 1] {
        checked.push(special_aliases::type_check(interp, parameter.clone(), msg)?);
    }
    checked.push(last);
    make_native_alias(interp, NativeClass::ConcatenateGenericAlias, this, checked)
}

// ── _UnpackGenericAlias ──────────────────────────────────────────────────────

fn first_arg(this: &Value) -> Value {
    own_attr(this, "__args__")
        .and_then(|args| tuple_items(&args).into_iter().next())
        .unwrap_or_else(Value::none)
}

pub(super) fn unpack_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    let rendered = type_repr(interp, &first_arg(&this))?;
    Ok(Value::string(format!("typing.Unpack[{rendered}]")))
}

pub(super) fn unpack_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = receiver(args)?;
    if is_typevartuple(&first_arg(&this)) {
        return Ok(positional(&args[1..], 0));
    }
    special_aliases::generic_getitem(interp, args)
}

/// `_UnpackGenericAlias.__typing_unpacked_tuple_args__`.
pub(super) fn unpacked_tuple_args(this: &Value) -> Value {
    let arg = first_arg(this);
    if special_aliases::is_generic_alias_value(&arg) {
        return own_attr(&arg, "__args__").unwrap_or_else(|| Value::tuple(vec![]));
    }
    // `Tuple[int, str]` (a CPython `_GenericAlias`) is a `types.GenericAlias`
    // over the legacy `Tuple` class in PyRust.
    if let Some((origin, args)) = pyrust_builtins::generic_alias::as_generic_alias_origin_args(&arg)
        && let ValueKind::PyClass(class) = origin.kind()
        && generation::is_legacy_alias_class(class)
    {
        return args;
    }
    Value::none()
}

/// `_UnpackGenericAlias.__typing_is_unpacked_typevartuple__`.
pub(super) fn is_unpacked_typevartuple(this: &Value) -> Value {
    Value::bool_(is_typevartuple(&first_arg(this)))
}

/// CPython's `_is_unpacked_typevartuple(x)`.
fn value_is_unpacked_typevartuple(value: &Value) -> bool {
    generation::is_native_instance(NativeClass::UnpackGenericAlias, value)
        && is_typevartuple(&first_arg(value))
}

// ── Annotated ────────────────────────────────────────────────────────────────

/// `Annotated.__class_getitem__(cls, params)` (`_class_getitem_inner`).
pub(super) fn annotated_class_getitem(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let positionals: Vec<&ExpandedCallArg> = args.iter().filter(|a| a.name.is_none()).collect();
    // Subscription passes `[cls, params]`; a direct call on the class the
    // bound pair as well, and `Annotated.__class_getitem__(params)` only the
    // parameters.
    let (cls, params) = if positionals.len() >= 2 {
        let mut bound = bind(&args::ANNOTATED_CLASS_GETITEM, args)?;
        (bound.or_none(0), bound.or_none(1))
    } else {
        let params = positionals
            .first()
            .map(|argument| argument.value.clone())
            .unwrap_or_else(Value::none);
        (Value::none(), params)
    };
    let params = tuple_items(&params);
    if params.len() < 2 {
        return Err(type_error(
            "Annotated[...] should be used with at least two arguments (a type and an annotation).",
        ));
    }
    if value_is_unpacked_typevartuple(&params[0]) {
        return Err(type_error(
            "Annotated[...] should not be used with an unpacked TypeVarTuple",
        ));
    }
    let origin = special_aliases::type_check_with(
        interp,
        params[0].clone(),
        "Annotated[t, ...]: t must be a type.",
        true,
        &Value::none(),
        true,
    )?;
    let metadata = Value::tuple(params[1..].to_vec());
    make_annotated_alias(interp, &cls, origin, metadata)
}

/// `_AnnotatedAlias(origin, metadata)`: nested aliases are flattened.
/// `anchor` (the `Annotated` class or an alias) selects the module
/// generation whose `_AnnotatedAlias` is built.
pub(super) fn make_annotated_alias(
    interp: &mut Interpreter,
    anchor: &Value,
    origin: Value,
    metadata: Value,
) -> Result<Value> {
    let (origin, metadata) = if generation::is_native_instance(NativeClass::AnnotatedAlias, &origin)
    {
        let mut combined = own_attr(&origin, "__metadata__")
            .map(|meta| tuple_items(&meta))
            .unwrap_or_default();
        combined.extend(tuple_items(&metadata));
        let inner = own_attr(&origin, "__origin__").unwrap_or_else(Value::none);
        (inner, Value::tuple(combined))
    } else {
        (origin, metadata)
    };
    let class = owning_class(anchor, NativeClass::AnnotatedAlias)?;
    let instance = aliases::new_alias_instance(
        interp,
        class,
        origin.clone(),
        vec![origin],
        Value::string("Annotated"),
        true,
    )?;
    instance.borrow_mut().attrs.insert("__metadata__", metadata);
    Ok(Value::py_instance(instance))
}

pub(super) fn annotated_new(_interp: &mut Interpreter, _args: &[ExpandedCallArg]) -> Result<Value> {
    Err(type_error("Type Annotated cannot be instantiated."))
}

pub(super) fn annotated_init_subclass(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let cls = receiver(args)?;
    let module = interp.get_attr(&cls, "__module__")?;
    let module = str_of(interp, &module)?;
    Err(type_error(format!("Cannot subclass {module}.Annotated")))
}

// ── _AnnotatedAlias ──────────────────────────────────────────────────────────

fn origin_and_metadata(this: &Value) -> (Value, Value) {
    (
        own_attr(this, "__origin__").unwrap_or_else(Value::none),
        own_attr(this, "__metadata__").unwrap_or_else(|| Value::tuple(vec![])),
    )
}

pub(super) fn annotated_alias_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    let (origin, metadata) = origin_and_metadata(&this);
    let origin = type_repr(interp, &origin)?;
    let mut parts = Vec::new();
    for item in tuple_items(&metadata) {
        parts.push(repr_of(interp, &item)?);
    }
    Ok(Value::string(format!(
        "typing.Annotated[{origin}, {}]",
        parts.join(", ")
    )))
}

pub(super) fn annotated_alias_reduce(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    let (origin, metadata) = origin_and_metadata(&this);
    let operator = interp.load_module("operator")?;
    let getitem = interp.get_attr(&operator, "getitem")?;
    let annotated = super::support::global("Annotated")?;
    let mut items = vec![origin];
    items.extend(tuple_items(&metadata));
    Ok(Value::tuple(vec![
        getitem,
        Value::tuple(vec![annotated, Value::tuple(items)]),
    ]))
}

pub(super) fn annotated_alias_eq(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    let other = positional(&args[1..], 0);
    if !generation::is_native_instance(NativeClass::AnnotatedAlias, &other) {
        return Ok(Value::not_implemented());
    }
    let (origin, metadata) = origin_and_metadata(&this);
    let (other_origin, other_metadata) = origin_and_metadata(&other);
    let equal = interp.values_user_eq(&origin, &other_origin)?
        && interp.values_user_eq(&metadata, &other_metadata)?;
    Ok(Value::bool_(equal))
}

pub(super) fn annotated_alias_hash(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    let (origin, metadata) = origin_and_metadata(&this);
    let hash =
        crate::interpreter::hash_value_with_interp(interp, &Value::tuple(vec![origin, metadata]))?;
    Ok(Value::int(hash))
}

pub(super) fn annotated_alias_getattr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let item = positional(&args[1..], 0);
    if matches!(item.as_str(), Some("__name__" | "__qualname__")) {
        return Ok(Value::string("Annotated"));
    }
    special_aliases::base_getattr(interp, args)
}

pub(super) fn annotated_alias_mro_entries(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = receiver(args)?;
    Ok(Value::tuple(vec![
        own_attr(&this, "__origin__").unwrap_or_else(Value::none),
    ]))
}
