//! Small Python-protocol helpers shared by the native ports of the pure-Python
//! `collections` classes. Each helper performs exactly the Python operation it
//! is named after, so subclass overrides behave as in CPython.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_subclass_of, is_stop_iteration_error, lookup_class_attr,
    lookup_exc_class, make_iterator, primitive_class_by_name, render_value_repr,
};
use crate::value::{PyClass, Value, ValueKind};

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
    interp.call_function_expanded(callee, &super::args::expand(args, kwargs))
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

/// `obj.name(*args, **kwargs)`.
pub(super) fn call_method_kw(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let method = interp.get_attr(obj, name)?;
    call_kw(interp, method, args, kwargs)
}

/// The built-in class `name` (`"list"`, `"dict"`, `"str"`, ...) as a value.
pub(super) fn builtin_type(name: &'static str) -> Value {
    primitive_class_by_name(name)
        .map(Value::py_class)
        .unwrap_or_else(|| Value::builtin_function(name))
}

/// `(class, name, class_version, class_epoch)`: `name` is a plain instance
/// attribute on instances of `class` as of that stamp.
type PlainAttrEntry = (Weak<RefCell<PyClass>>, &'static str, u64, u64);

/// Bounded so classes created in a loop cannot grow the table without limit.
const PLAIN_ATTR_CAPACITY: usize = 64;

// Thread-local justification:
// (a) Why `thread_local!`: remembers, per `!Send` class identity, that an
//     attribute read is plain (no class-level descriptor, no custom
//     `__getattribute__`), standing in for the VM's per-site attribute caches
//     which native code does not have; generic lookups through the
//     `collections.abc` hierarchy linearize the MRO on every call.
// (b) Multi-interpreter / multi-threaded impact: entries hold weak class
//     references validated by the class mutation version and the global class
//     epoch, so a stale or foreign entry is a miss; threads are isolated.
pyrust_core::gil_local! {
    static PLAIN_ATTRS: RefCell<Vec<PlainAttrEntry>> = const { RefCell::new(Vec::new()) };
}

/// Whether `obj.<name>` on an instance of `class` resolves exactly like a
/// plain lookup of the instance dict (or of the type, for `__class__`): the
/// class MRO defines no attribute `name` and no custom `__getattribute__`.
fn plain_attr(class: &Rc<RefCell<PyClass>>, name: &'static str) -> bool {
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
/// cannot intercept it (`self.data`, `self.maps`).
pub(super) fn instance_attr(
    interp: &mut Interpreter,
    obj: &Value,
    name: &'static str,
) -> Result<Value> {
    if let ValueKind::PyInstance(instance) = obj.kind() {
        let (class, value) = {
            let instance = instance.borrow();
            (
                Rc::clone(&instance.class),
                instance.attrs.get(name).cloned(),
            )
        };
        if let Some(value) = value
            && plain_attr(&class, name)
        {
            return Ok(value);
        }
    }
    interp.get_attr(obj, name)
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

/// `f'{self.__class__.__name__}'`.
pub(super) fn class_name(interp: &mut Interpreter, obj: &Value) -> Result<String> {
    let class = class_of(interp, obj)?;
    let name = interp.get_attr(&class, "__name__")?;
    if let Some(name) = name.as_str() {
        return Ok(name.to_string());
    }
    let text = call(interp, builtin_type("str"), &[name])?;
    Ok(text.as_str().unwrap_or_default().to_string())
}

/// `self.__class__(*args)`.
pub(super) fn new_like(interp: &mut Interpreter, obj: &Value, args: &[Value]) -> Result<Value> {
    let class = class_of(interp, obj)?;
    call(interp, class, args)
}

/// The concrete class of an instance.
pub(super) fn instance_class(value: &Value) -> Option<Rc<RefCell<PyClass>>> {
    match value.kind() {
        ValueKind::PyInstance(instance) => Some(Rc::clone(&instance.borrow().class)),
        _ => None,
    }
}

/// `isinstance(obj, cls)` through the full protocol.
pub(super) fn isinstance(interp: &mut Interpreter, obj: &Value, cls: Value) -> Result<bool> {
    let result = call(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls],
    )?;
    interp.truthy_value(&result)
}

/// `isinstance(obj, <builtin type name>)` for the final-or-subclassable
/// built-in types `str`, `list`, `dict`, `tuple`.
pub(super) fn is_builtin_instance(value: &Value, name: &'static str) -> bool {
    match value.kind() {
        ValueKind::Str(_) => name == "str",
        ValueKind::List(_) => name == "list",
        ValueKind::Dict(_) => name == "dict",
        ValueKind::Tuple(_) => name == "tuple",
        ValueKind::PyInstance(instance) => {
            let class = Rc::clone(&instance.borrow().class);
            primitive_class_by_name(name)
                .is_some_and(|builtin| class_is_subclass_of(&class, &builtin))
        }
        _ => false,
    }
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
pub(super) fn try_except_named<T>(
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

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, container: &Value, item: &Value) -> Result<bool> {
    let found = interp.eval_in(container.clone(), item.clone())?;
    interp.truthy_value(&found)
}

/// `len(obj)`.
#[inline]
pub(super) fn len(interp: &mut Interpreter, obj: &Value) -> Result<i64> {
    interp.object_len(obj)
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

/// `slice(None, None, None)` — the `[:]` subscript.
pub(super) fn full_slice() -> Value {
    crate::interpreter::make_slice_value(None, None, None)
}

/// `Py_ReprEnter(obj)`: `None` when `obj`'s repr is already running,
/// otherwise the guard (when `obj` has an identity) to hold for the call.
pub(super) fn enter_repr(obj: &Value) -> Option<Option<pyrust_core::CycleGuard<i64>>> {
    match obj.value_id().or_else(|| obj.object_id().as_int()) {
        Some(id) => pyrust_core::enter_repr_cycle_guard(id).map(Some),
        None => Some(None),
    }
}

/// The receiver of a native method (`args[0]`).
pub(super) fn receiver<'a>(args: &'a [ExpandedCallArg], fn_name: &str) -> Result<&'a Value> {
    args.first()
        .filter(|arg| arg.name.is_none())
        .map(|arg| &arg.value)
        .ok_or_else(|| {
            PyError::named(
                "TypeError",
                format!("{fn_name}() missing 1 required positional argument: 'self'"),
            )
        })
}
