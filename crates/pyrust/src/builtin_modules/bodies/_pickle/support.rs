//! Shared helpers of the native `_pickle` port: the module's exception
//! classes, object identity, attribute probes, calls, iteration, and the
//! CPython-shaped type tests `Modules/_pickle.c` performs.

use std::cell::RefCell;
use std::rc::Rc;

use num_bigint::BigInt;

use crate::builtin_modules::bz2::support::try_except;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, Value, ValueKind};

pub(crate) type ClassRc = Rc<RefCell<PyClass>>;

/// The classes `_pickle` raises and type-tests, shared by every module
/// generation (the first import's classes win; a re-import re-points its
/// module attributes at them, as `_lzma` does).
#[derive(Clone, Default)]
pub(crate) struct Classes {
    pub(crate) pickle_error: Option<ClassRc>,
    pub(crate) pickling_error: Option<ClassRc>,
    pub(crate) unpickling_error: Option<ClassRc>,
    pub(crate) pickler: Option<ClassRc>,
    pub(crate) unpickler: Option<ClassRc>,
    pub(crate) pickle_buffer: Option<ClassRc>,
    pub(crate) pickler_memo_proxy: Option<ClassRc>,
    pub(crate) unpickler_memo_proxy: Option<ClassRc>,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: the pickler and unpickler cores raise `PicklingError` /
//     `UnpicklingError` and build memo proxies without reaching the module,
//     so the classes are kept here.
// (b) Each interpreter (GIL context) has its own slot; the first module
//     generation's classes are kept so `except pickle.PicklingError` matches
//     what every generation raises.
pyrust_core::gil_local! {
    static CLASSES: RefCell<Classes> = RefCell::new(Classes::default());
}

/// A snapshot of the shared classes.
pub(crate) fn classes() -> Classes {
    CLASSES.with(|c| c.borrow().clone())
}

/// Record the classes of the first module generation; later generations
/// keep the first ones.
pub(crate) fn register_classes(fresh: Classes) -> Classes {
    CLASSES.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.pickler.is_none() {
            *slot = fresh;
        }
        slot.clone()
    })
}

fn raise_class(class: Option<ClassRc>, fallback: &'static str, msg: String) -> PyError {
    match class {
        Some(class) => PyError::class(class, msg),
        None => PyError::named(fallback, msg),
    }
}

/// `PyErr_SetString(st->PicklingError, msg)`.
pub(crate) fn pickling_error(msg: impl Into<String>) -> PyError {
    raise_class(
        CLASSES.with(|c| c.borrow().pickling_error.clone()),
        "RuntimeError",
        msg.into(),
    )
}

/// `PyErr_SetString(st->UnpicklingError, msg)`.
pub(crate) fn unpickling_error(msg: impl Into<String>) -> PyError {
    raise_class(
        CLASSES.with(|c| c.borrow().unpickling_error.clone()),
        "RuntimeError",
        msg.into(),
    )
}

pub(crate) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(crate) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

/// `bad_readline()`: the input ended inside an opcode.
pub(crate) fn truncated() -> PyError {
    unpickling_error("pickle data was truncated")
}

/// `Py_TYPE(obj)->tp_name` as CPython prints it in error messages.
pub(crate) fn tp_name(value: &Value) -> String {
    match value.kind() {
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            class_tp_name(&class)
        }
        _ => crate::interpreter::value_type_name_str(value).into_owned(),
    }
}

/// A class's `tp_name`: `module.Name` for the native types, the bare name
/// for Python classes.
pub(crate) fn class_tp_name(class: &ClassRc) -> String {
    let class = class.borrow();
    match class.error_name {
        Some(name) => name.to_string(),
        None => class.name.to_string(),
    }
}

/// `repr(value)` (`%R`).
pub(crate) fn repr(interp: &mut Interpreter, value: &Value) -> Result<String> {
    crate::interpreter::render_value_repr(interp, value)
}

/// `str(value)` (`%S`).
pub(crate) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    let rendered = call(
        interp,
        &Value::builtin_function("str"),
        std::slice::from_ref(value),
    )?;
    Ok(rendered.as_str().unwrap_or_default().to_string())
}

/// `id(value)` as the memo key: the injective identity `is` compares.
#[inline]
pub(crate) fn identity(value: &Value) -> i64 {
    value.object_id().as_int().unwrap_or_default()
}

/// `callable(*args)` with positional arguments.
pub(crate) fn call(interp: &mut Interpreter, callable: &Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .map(|value| ExpandedCallArg {
            name: None,
            value: value.clone(),
        })
        .collect();
    interp.call_function_expanded(callable.clone(), &expanded)
}

/// `callable(*args, **kwargs)`.
pub(crate) fn call_kw(
    interp: &mut Interpreter,
    callable: &Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = args
        .iter()
        .map(|value| ExpandedCallArg {
            name: None,
            value: value.clone(),
        })
        .collect();
    expanded.extend(kwargs.iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name.clone()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callable.clone(), &expanded)
}

/// `obj.name(*args)`.
pub(crate) fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let method = interp.get_attr(obj, name)?;
    call(interp, &method, args)
}

/// `_PyObject_LookupAttr(obj, name)`: the attribute, or `None` when the
/// lookup raises `AttributeError` (other errors propagate).
pub(crate) fn lookup_attr(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
) -> Result<Option<Value>> {
    if let ValueKind::PyInstance(instance) = obj.kind()
        && plain_instance_lacks(instance, name)
    {
        return Ok(None);
    }
    match try_except(interp, "AttributeError", |interp| {
        interp.get_attr(obj, name)
    })? {
        Ok(value) => Ok(Some(value)),
        Err(_) => Ok(None),
    }
}

/// Whether a lookup of `name` on this instance certainly fails without
/// running Python code: no instance attribute, no class attribute, and no
/// `__getattr__` / custom `__getattribute__` on the class.
fn plain_instance_lacks(instance: &Rc<RefCell<crate::value::PyInstance>>, name: &str) -> bool {
    let (class, has_own) = {
        let inst = instance.borrow();
        if inst.attrs.dict_ref().is_some() {
            return false;
        }
        (Rc::clone(&inst.class), inst.attrs.get(name).is_some())
    };
    if has_own {
        return false;
    }
    if crate::interpreter::lookup_class_attr(&class, name).is_some() {
        return false;
    }
    if crate::interpreter::lookup_class_attr(&class, "__getattr__").is_some() {
        return false;
    }
    match crate::interpreter::lookup_class_attr(&class, "__getattribute__") {
        None => true,
        Some(getattribute) => !crate::interpreter::is_custom_getattribute(&getattribute),
    }
}

/// `callable(value)`.
pub(crate) fn is_callable(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    match value.kind() {
        ValueKind::UserFunction(_)
        | ValueKind::BuiltinFunction(_)
        | ValueKind::PyClass(_)
        | ValueKind::BoundMethod { .. }
        | ValueKind::ClassBoundMethod { .. } => return Ok(true),
        _ => {}
    }
    let result = call(
        interp,
        &Value::builtin_function("callable"),
        std::slice::from_ref(value),
    )?;
    interp.truthy_value(&result)
}

/// `iter(value)`.
pub(crate) fn iterate(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    crate::interpreter::make_iterator(interp, value)
}

/// `PyIter_Next(iterator)`: the next item, `None` when exhausted.
pub(crate) fn next_item(interp: &mut Interpreter, iterator: &Value) -> Result<Option<Value>> {
    let sentinel = Value::list(Vec::new());
    let value = interp.call_next(iterator, Some(sentinel.clone()))?;
    Ok((!value.is_identical_to(&sentinel)).then_some(value))
}

/// `PyIter_Check(value)`: the object has a `__next__`.
pub(crate) fn is_iterator(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if matches!(value.kind(), ValueKind::Generator(_)) {
        return Ok(true);
    }
    Ok(lookup_attr(interp, value, "__next__")?.is_some())
}

/// The items of a `tuple` or `tuple` subclass instance (`PyTuple_Check`).
pub(crate) fn tuple_items(value: &Value) -> Option<Vec<Value>> {
    if let ValueKind::Tuple(items) = value.kind() {
        return Some(items.to_vec());
    }
    let backing = crate::interpreter::builtin_data_backing(value)?;
    match backing.kind() {
        ValueKind::Tuple(items) => Some(items.to_vec()),
        _ => None,
    }
}

/// The text of a `str` or `str` subclass instance (`PyUnicode_Check`).
pub(crate) fn str_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    let backing = crate::interpreter::builtin_data_backing(value)?;
    backing.as_str().map(str::to_string)
}

/// `PyDict_Check(value)`: a `dict`, a `dict` subclass instance, or an
/// instance's live `__dict__` proxy (whose `type()` is `dict`).
pub(crate) fn is_dict_like(value: &Value) -> bool {
    is_exact_dict(value)
        || crate::interpreter::builtin_data_backing(value)
            .is_some_and(|backing| matches!(backing.kind(), ValueKind::Dict(_)))
}

/// `PyDict_CheckExact(value)`: a `dict`, or an instance's live `__dict__`
/// proxy (pyrust's representation of `vars(obj)`, whose `type()` is `dict`).
pub(crate) fn is_exact_dict(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::Dict(_))
        || pyrust_builtins::instance_dict::is_instance_dict(value)
}

/// `PyLong_Check(value)`: an `int` (bool included) or `int` subclass.
pub(crate) fn int_value(value: &Value) -> Option<BigInt> {
    match value.kind() {
        ValueKind::Int(n) => Some(BigInt::from(n)),
        ValueKind::Bool(b) => Some(BigInt::from(u8::from(b))),
        ValueKind::BigInt(n) => Some(n.clone()),
        ValueKind::PyInstance(_) => {
            let backing = crate::interpreter::builtin_data_backing(value)?;
            match backing.kind() {
                ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_) => {
                    int_value(&backing)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// A Python `int` from a `BigInt`.
pub(crate) fn int_from_bigint(n: BigInt) -> Value {
    match i64::try_from(&n) {
        Ok(small) => Value::int(small),
        Err(_) => pyrust_core::value_from_bigint(n),
    }
}

/// `PyLong_AsLong(value)` (through `__index__`), with the C `long` overflow.
pub(crate) fn as_c_long(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            crate::interpreter::value_type_name_str(v)
        ))
    })?;
    let too_large = || PyError::named("OverflowError", "Python int too large to convert to C long");
    let n = int_value(&index).ok_or_else(too_large)?;
    let n = i64::try_from(&n).map_err(|_| too_large())?;
    if !fits_c_long(n) {
        return Err(too_large());
    }
    Ok(n)
}

/// `PyLong_AsSsize_t(value)` (through `__index__`).
pub(crate) fn as_ssize(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let index = interp.value_to_index(value, |v| {
        type_error(format!(
            "'{}' object cannot be interpreted as an integer",
            crate::interpreter::value_type_name_str(v)
        ))
    })?;
    let n = int_value(&index).ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t",
        )
    })?;
    i64::try_from(&n).map_err(|_| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t",
        )
    })
}

/// Whether an `i64` fits a C `long` (32 bits on Windows).
#[cfg(windows)]
fn fits_c_long(value: i64) -> bool {
    i32::try_from(value).is_ok()
}

#[cfg(not(windows))]
fn fits_c_long(_value: i64) -> bool {
    true
}

/// The `builtins` attribute `name` (`set`, `frozenset`, `getattr`, ...).
pub(crate) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// The attribute `name` of module `module` (imported on demand).
pub(crate) fn module_attr(interp: &mut Interpreter, module: &str, name: &str) -> Result<Value> {
    let module = interp.load_module(module)?;
    match module.kind() {
        ValueKind::PyModule(m) => {
            let found = m.borrow().get_attr_value(name);
            match found {
                Some(value) => Ok(value),
                None => interp.get_attr(&module, name),
            }
        }
        _ => interp.get_attr(&module, name),
    }
}

/// `dict.get(key)` on an exact `dict` value (`PyDict_GetItemWithError`).
pub(crate) fn dict_get(
    interp: &mut Interpreter,
    dict: &Value,
    key: &Value,
) -> Result<Option<Value>> {
    if !matches!(dict.kind(), ValueKind::Dict(_)) {
        return mapping_get(interp, dict, key);
    }
    let key = interp.value_to_pykey(key)?;
    Ok(dict.dict_with(|d| d.get(&key).cloned()).flatten())
}

/// `PyObject_GetItem(mapping, key)`, `None` on `KeyError`.
pub(crate) fn mapping_get(
    interp: &mut Interpreter,
    mapping: &Value,
    key: &Value,
) -> Result<Option<Value>> {
    if matches!(mapping.kind(), ValueKind::Dict(_)) {
        return dict_get(interp, mapping, key);
    }
    let (mapping, key) = (mapping.clone(), key.clone());
    match try_except(interp, "KeyError", |interp| {
        crate::builtin_modules::operator::getitem_value(interp, mapping, key)
    })? {
        Ok(value) => Ok(Some(value)),
        Err(_) => Ok(None),
    }
}

/// `obj[key] = value`.
pub(crate) fn set_item(
    interp: &mut Interpreter,
    obj: &Value,
    key: Value,
    value: Value,
) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, obj.clone(), key, value)
}

/// The `(key, value)` pairs of an exact `dict`, in iteration order.
pub(crate) fn dict_pairs(dict: &Value) -> Vec<(Value, Value)> {
    if let Some(items) = pyrust_builtins::instance_dict::as_instance_dict_items(dict) {
        return items
            .into_iter()
            .map(|(k, v)| (crate::interpreter::key_to_value(k), v))
            .collect();
    }
    dict.dict_with(|d| {
        d.iter()
            .map(|(k, v)| (crate::interpreter::key_to_value(k.clone()), v.clone()))
            .collect()
    })
    .unwrap_or_default()
}

/// The number of entries of an exact `dict`.
pub(crate) fn dict_len(dict: &Value) -> usize {
    if let Some(len) = pyrust_builtins::instance_dict::iter_visible_len(dict) {
        return len;
    }
    dict.dict_with(|d| d.len()).unwrap_or_default()
}

/// The elements of an exact `set` / `frozenset`, in iteration order.
pub(crate) fn set_elements(value: &Value) -> Option<Vec<Value>> {
    if let Some(items) = value.set_with(|s| {
        s.iter()
            .map(|k| crate::interpreter::key_to_value(k.clone()))
            .collect::<Vec<_>>()
    }) {
        return Some(items);
    }
    let items = pyrust_builtins::frozenset::as_items(value)?;
    Some(
        items
            .iter()
            .map(|k| crate::interpreter::key_to_value(k.clone()))
            .collect(),
    )
}

/// Whether `value` is an exact `frozenset`.
pub(crate) fn is_exact_frozenset(value: &Value) -> bool {
    matches!(
        value.kind(),
        ValueKind::BuiltinObject { ops, .. }
            if ops.canonical_class_tag() == Some(pyrust_core::CanonicalClassTag::Frozenset)
    )
}

/// The class a value's `type()` reports, when it is a `PyClass`.
pub(crate) fn type_class(value: &Value) -> Option<ClassRc> {
    crate::interpreter::value_class_object(value)
}

/// `PyType_Check(value)`: a class object.
pub(crate) fn is_type(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::PyClass(_))
}

/// `type(value) is type` (`Py_TYPE(obj) == &PyType_Type`).
pub(crate) fn is_exact_type_instance(value: &Value) -> bool {
    match (value.kind(), type_class(value)) {
        (ValueKind::PyClass(_), Some(meta)) => {
            Rc::ptr_eq(&meta, &crate::interpreter::type_class_singleton())
        }
        _ => false,
    }
}

/// `PyType_IsSubtype(type(value), &PyType_Type)`: a class with a custom
/// metaclass.
pub(crate) fn is_type_subclass_instance(value: &Value) -> bool {
    match (value.kind(), type_class(value)) {
        (ValueKind::PyClass(_), Some(meta)) => crate::interpreter::class_is_subclass_of(
            &meta,
            &crate::interpreter::type_class_singleton(),
        ),
        _ => false,
    }
}

/// `type(value) is FunctionType`.
pub(crate) fn is_function(value: &Value) -> bool {
    match type_class(value) {
        Some(class) => Rc::ptr_eq(&class, &crate::interpreter::function_type_singleton()),
        None => false,
    }
}

/// `type(value).__name__ == 'builtin_function_or_method'`.
pub(crate) fn is_builtin_function(value: &Value) -> bool {
    crate::interpreter::value_type_name_str(value) == "builtin_function_or_method"
}

/// Whether `value` is a module object.
pub(crate) fn is_module(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::PyModule(_))
}

/// The class of a `PyInstance` value.
pub(crate) fn instance_class(value: &Value) -> Option<ClassRc> {
    value
        .as_py_instance_rc()
        .map(|instance| Rc::clone(&instance.borrow().class))
}

/// `PyObject_IsInstance(value, class)` for a native class.
pub(crate) fn is_instance_of(value: &Value, class: &Option<ClassRc>) -> bool {
    let (Some(class), Some(own)) = (class, instance_class(value)) else {
        return false;
    };
    crate::interpreter::class_is_subclass_of(&own, class)
}

// Per-interpreter state (`gil_local!`):
// (a) Why: `_Py_EnterRecursiveCall(" while pickling an object")` bounds the
//     pickler's recursion by CPython's C recursion budget, independent of
//     the Python recursion limit; nested pickles (from `__reduce__` hooks)
//     share it, so the depth cannot live in one `Dumper`.
// (b) Each interpreter (GIL context) counts its own native pickling depth.
pyrust_core::gil_local! {
    static C_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `Py_C_RECURSION_LIMIT` less the C frames a module-level `pickle.dumps`
/// call already uses (CPython 3.12.3 pickles 1498 nested lists on Windows).
const C_BUDGET: usize = crate::builtin_modules::json::support::C_RECURSION_LIMIT - 2;

/// One level of `_Py_EnterRecursiveCall`; released on drop.
pub(crate) struct CRecursion;

impl Drop for CRecursion {
    fn drop(&mut self) {
        C_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// `_Py_EnterRecursiveCall(" while pickling an object")`.
pub(crate) fn recursion_guard() -> Result<CRecursion> {
    C_DEPTH.with(|depth| {
        if depth.get() >= C_BUDGET {
            return Err(PyError::named(
                "RecursionError",
                "maximum recursion depth exceeded while pickling an object",
            ));
        }
        depth.set(depth.get() + 1);
        Ok(CRecursion)
    })
}
