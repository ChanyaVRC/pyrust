//! Per-interpreter class registry and small Python-protocol helpers shared by
//! the native `weakref` port. Each helper performs exactly the Python
//! operation it is named after, so subclass overrides behave as in CPython.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, is_stop_iteration_error, lookup_class_attr, lookup_exc_class,
    make_iterator, render_value_repr,
};
use crate::value::{InstanceAttrs, PyClass, PyInstance, Value, ValueKind};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

/// The classes of one `weakref` module generation.
pub(super) struct Classes {
    pub(super) reference: ClassRc,
    pub(super) proxy: ClassRc,
    pub(super) callable_proxy: ClassRc,
    pub(super) keyed_ref: ClassRc,
    pub(super) weak_method: ClassRc,
    pub(super) guard: ClassRc,
    pub(super) remover: ClassRc,
    pub(super) method_callback: ClassRc,
    pub(super) weak_set: ClassRc,
    pub(super) value_dict: ClassRc,
    pub(super) key_dict: ClassRc,
    pub(super) finalize: ClassRc,
    pub(super) info: ClassRc,
}

// Thread-local justification:
// (a) Why `gil_local!`: the classes are `!Send` (`Rc`-backed) interpreter
//     objects; native methods need them to build `ref`s, guards and callbacks
//     without a module attribute lookup per call.
// (b) Multi-interpreter / multi-threaded impact: every interpreter imports its
//     own `weakref` and installs its own generation here; threads sharing one
//     interpreter see the same classes through the GIL-scoped storage.
pyrust_core::gil_local! {
    static CLASSES: RefCell<Option<Rc<Classes>>> = const { RefCell::new(None) };
}

pub(super) fn install_classes(classes: Classes) {
    CLASSES.with(|slot| *slot.borrow_mut() = Some(Rc::new(classes)));
}

pub(super) fn classes() -> Result<Rc<Classes>> {
    CLASSES
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("weakref: module is not initialised".to_string()))
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn reference_error() -> PyError {
    PyError::named(
        "ReferenceError",
        "weakly-referenced object no longer exists".to_string(),
    )
}

/// The built-in exception class `name` as a value.
fn exc_class(name: &'static str) -> Value {
    lookup_exc_class(name)
        .map(Value::py_class)
        .unwrap_or_else(|| Value::builtin_function(name))
}

/// `raise Name(*args)`, built through the class so the instance carries
/// exactly CPython's `args`.
pub(super) fn raise_new(interp: &mut Interpreter, name: &'static str, args: &[Value]) -> PyError {
    match call(interp, exc_class(name), args) {
        Ok(instance) => PyError::raised(instance),
        Err(error) => error,
    }
}

/// `try: f() except Name:` — `Ok(Err(error))` when the exception is handled.
///
/// The handled exception's traceback frames are dropped, as leaving an
/// `except` clause does, so they cannot leak into a later exception.
pub(super) fn try_except<T>(
    name: &'static str,
    f: impl FnOnce() -> Result<T>,
) -> Result<std::result::Result<T, PyError>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    match f() {
        Ok(value) => Ok(Ok(value)),
        Err(error) if error.class_name_is(name) => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().flatten().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(Err(error))
        }
        Err(error) => Err(error),
    }
}

// ---------------------------------------------------------------------------
// Calls and attributes
// ---------------------------------------------------------------------------

#[inline]
pub(super) fn pos(value: Value) -> ExpandedCallArg {
    ExpandedCallArg { name: None, value }
}

/// `callee(*args)`.
pub(super) fn call(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args.iter().cloned().map(pos).collect();
    interp.call_function_expanded(callee, &expanded)
}

/// `callee(*args, **kwargs)`.
pub(super) fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = args.iter().cloned().map(pos).collect();
    expanded.extend(kwargs.iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name.clone()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &expanded)
}

/// `obj.name(*args)`.
pub(super) fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let method = interp.get_attr(obj, name)?;
    call(interp, method, args)
}

/// `getattr(obj, name, None)`-style lookup: `None` when the attribute is
/// missing (an `AttributeError`), other errors propagate.
pub(super) fn getattr_opt(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
) -> Result<Option<Value>> {
    match try_except("AttributeError", || interp.get_attr(obj, name))? {
        Ok(value) => Ok(Some(value)),
        Err(_) => Ok(None),
    }
}

/// The built-in callable `name` (`"isinstance"`, `"hasattr"`, ...).
pub(super) fn builtin(name: &'static str) -> Value {
    crate::interpreter::primitive_class_by_name(name)
        .map(Value::py_class)
        .unwrap_or_else(|| Value::builtin_function(name))
}

/// `(class, name, class_version, class_epoch)`: `name` is a plain instance
/// attribute on instances of `class` as of that stamp.
type PlainAttrEntry = (Weak<RefCell<PyClass>>, &'static str, u64, u64);

/// Bounded so classes created in a loop cannot grow the table without limit.
const PLAIN_ATTR_CAPACITY: usize = 64;

// Thread-local justification:
// (a) Why `gil_local!`: remembers, per `!Send` class identity, that an
//     attribute read is plain (no class-level descriptor, no custom
//     `__getattribute__`), standing in for the VM's per-site attribute caches
//     which native code does not have.
// (b) Multi-interpreter / multi-threaded impact: entries hold weak class
//     references validated by the class mutation version and the global class
//     epoch, so a stale or foreign entry is a miss.
pyrust_core::gil_local! {
    static PLAIN_ATTRS: RefCell<Vec<PlainAttrEntry>> = const { RefCell::new(Vec::new()) };
}

/// Whether `obj.<name>` on an instance of `class` resolves exactly like a
/// plain lookup of the instance dict: the class MRO defines no attribute
/// `name` and no custom `__getattribute__`.
fn plain_attr(class: &ClassRc, name: &'static str) -> bool {
    let version = class.borrow().mutation_version.get();
    let cached = PLAIN_ATTRS.with(|entries| {
        entries.borrow().iter().any(|(weak, cached, v, e)| {
            weak.as_ptr() == Rc::as_ptr(class)
                && *cached == name
                && pyrust_core::class_cache_stamp_matches(version, *v, *e)
        })
    });
    if cached {
        return true;
    }
    let plain = lookup_class_attr(class, name).is_none()
        && lookup_class_attr(class, "__getattribute__")
            .is_none_or(|value| !crate::interpreter::is_custom_getattribute(&value));
    if plain && let Some((v, e)) = pyrust_core::class_cache_stamp(version) {
        PLAIN_ATTRS.with(|entries| {
            let mut entries = entries.borrow_mut();
            entries.retain(|(weak, cached, ..)| {
                weak.strong_count() > 0 && !(weak.as_ptr() == Rc::as_ptr(class) && *cached == name)
            });
            if entries.len() >= PLAIN_ATTR_CAPACITY {
                entries.remove(0);
            }
            entries.push((Rc::downgrade(class), name, v, e));
        });
    }
    plain
}

/// `obj.name`, reading a plain instance attribute directly when the class
/// cannot intercept it (`self.data`, `self._pending_removals`, ...).
pub(super) fn attr(interp: &mut Interpreter, obj: &Value, name: &'static str) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = obj.kind() {
        let (class, value) = {
            let instance = instance.borrow();
            // A replaced `__dict__` is not the inline store `get` reads.
            let value = if instance.attrs.dict_ref().is_none() {
                instance.attrs.get(name).cloned()
            } else {
                None
            };
            (Rc::clone(&instance.class), value)
        };
        if let Some(value) = value
            && plain_attr(&class, name)
        {
            return Ok(value);
        }
    }
    interp.get_attr(obj, name)
}

/// `obj.name = value`.
pub(super) fn set_attr(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    interp.assign_attr(obj.clone(), name, value)
}

/// The concrete class of an instance.
pub(super) fn instance_class(value: &Value) -> Option<ClassRc> {
    match value.kind() {
        ValueKind::PyInstance(instance) => Some(Rc::clone(&instance.borrow().class)),
        _ => None,
    }
}

/// `self.__class__`.
pub(super) fn class_of(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = obj.kind() {
        let class = Rc::clone(&instance.borrow().class);
        if plain_attr(&class, "__class__") {
            return Ok(Value::py_class(class));
        }
    }
    interp.get_attr(obj, "__class__")
}

/// `self.__class__(*args)`.
pub(super) fn new_like(interp: &mut Interpreter, obj: &Value, args: &[Value]) -> Result<Value> {
    let class = class_of(interp, obj)?;
    call(interp, class, args)
}

/// A fresh instance of `class` with an empty attribute store.
pub(super) fn new_instance(class: &ClassRc) -> Value {
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs: InstanceAttrs::new(),
    })))
}

/// `isinstance(obj, cls)` through the full protocol.
pub(super) fn isinstance(interp: &mut Interpreter, obj: &Value, cls: Value) -> Result<bool> {
    let result = call(interp, builtin("isinstance"), &[obj.clone(), cls])?;
    interp.truthy_value(&result)
}

/// `hasattr(obj, name)`.
pub(super) fn hasattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    Ok(getattr_opt(interp, obj, name)?.is_some())
}

/// Whether `class` is `base` or derives from it.
pub(super) fn is_subclass(class: &ClassRc, base: &ClassRc) -> bool {
    crate::interpreter::class_is_subclass_of(class, base)
}

// ---------------------------------------------------------------------------
// Operators
// ---------------------------------------------------------------------------

/// `iter(obj)`.
#[inline]
pub(super) fn iter(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    make_iterator(interp, obj)
}

/// `next(it)`, mapping exhaustion to `None`.
pub(super) fn next(interp: &mut Interpreter, iterator: &Value) -> Result<Option<Value>> {
    match interp.call_next(iterator, None) {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_stop_iteration_error(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Every item of `iterable`, in iteration order.
pub(super) fn collect(interp: &mut Interpreter, iterable: &Value) -> Result<Vec<Value>> {
    let iterator = iter(interp, iterable)?;
    let mut out = Vec::new();
    while let Some(item) = next(interp, &iterator)? {
        out.push(item);
    }
    Ok(out)
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let found = interp.eval_in(container.clone(), item.clone())?;
    interp.truthy_value(&found)
}

/// `len(obj)`.
#[inline]
pub(super) fn len(interp: &mut Interpreter, obj: &Value) -> Result<i64> {
    if let Some(n) = obj
        .list_len()
        .or_else(|| obj.set_len())
        .or_else(|| obj.dict_len())
    {
        return Ok(n as i64);
    }
    interp.object_len(obj)
}

/// `bool(obj)`.
#[inline]
pub(super) fn truthy(interp: &mut Interpreter, obj: &Value) -> Result<bool> {
    interp.truthy_value(obj)
}

/// `a <op> b`.
#[inline]
pub(super) fn binop(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `a <op>= b` (in-place dunder first, then the plain operator).
pub(super) fn inplace(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<Value> {
    if let Some(result) = interp.try_inplace_op(a, op, b, true)? {
        return Ok(result);
    }
    interp.eval_binary_aug(a.clone(), op, b.clone())
}

/// `repr(obj)` as a Rust string.
#[inline]
pub(super) fn repr(interp: &mut Interpreter, obj: &Value) -> Result<String> {
    render_value_repr(interp, obj)
}

/// `obj[key]`.
#[inline]
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key.clone())
}

/// `obj[key] = value`.
#[inline]
pub(super) fn setitem(
    interp: &mut Interpreter,
    obj: &Value,
    key: &Value,
    value: &Value,
) -> Result<()> {
    crate::builtin_modules::operator::setitem_value(interp, obj.clone(), key.clone(), value.clone())
}

/// `del obj[key]`.
#[inline]
pub(super) fn delitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<()> {
    crate::builtin_modules::operator::delitem_value(interp, obj.clone(), key.clone())
}

/// `hash(obj)`.
#[inline]
pub(super) fn hash(interp: &mut Interpreter, obj: &Value) -> Result<i64> {
    crate::interpreter::hash_value_with_interp(interp, obj)
}

/// `list.append(item)`, natively for an exact list.
pub(super) fn list_append(interp: &mut Interpreter, list: &Value, item: Value) -> Result<()> {
    if matches!(list.kind(), ValueKind::List(_)) {
        return list.list_push(item);
    }
    call_method(interp, list, "append", &[item]).map(|_| ())
}

/// `list.pop()`: `None` once the list is empty (an `IndexError`).
pub(super) fn list_pop(interp: &mut Interpreter, list: &Value) -> Result<Option<Value>> {
    if matches!(list.kind(), ValueKind::List(_)) {
        let n = list.list_len().unwrap_or(0);
        if n == 0 {
            return Ok(None);
        }
        return list.list_pop_at(n - 1).map(Some);
    }
    match try_except("IndexError", || call_method(interp, list, "pop", &[]))? {
        Ok(value) => Ok(Some(value)),
        Err(_) => Ok(None),
    }
}

/// `"0x..."`: the address CPython's `%p` / `%#x` of `id(obj)` would print.
pub(super) fn address(obj: &Value) -> String {
    let id = obj.object_id().as_int().unwrap_or(0);
    format!("0x{id:x}")
}

/// `type(obj).__name__` — CPython's `tp_name` for heap types (`'Foo'`) and
/// the dotted name of the static types (`'weakref.ReferenceType'`).
pub(super) fn tp_name(obj: &Value) -> String {
    match obj.kind() {
        ValueKind::PyInstance(inst) => {
            let class = Rc::clone(&inst.borrow().class);
            let class = class.borrow();
            class
                .error_name
                .map(str::to_string)
                .unwrap_or_else(|| class.name.clone())
        }
        _ => pyrust_core::error_type_name(obj).to_string(),
    }
}

/// `types.GenericAlias(cls, item)`.
pub(super) fn generic_alias(cls: &Value, item: &Value) -> Value {
    let args = match item.kind() {
        ValueKind::Tuple(_) => item.clone(),
        _ => Value::tuple(vec![item.clone()]),
    };
    pyrust_builtins::generic_alias::generic_alias(cls.clone(), args)
}
