//! Interpreter plumbing of the native `dis` port: the per-interpreter module
//! state, the module globals the source reads at call time, CPython `def`
//! argument binding, `print(..., file=file)`, and the generic Python
//! operations the source performs on arbitrary objects (with native fast
//! paths for the `int` / `str` / `tuple` values real code objects carry).

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Bound, Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, is_stop_iteration_error, make_iterator,
    value_type_name_str,
};
use crate::value::{InstanceAttrs, PyClass, PyInstance, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    call, call_kw, getattr_opt, hasattr, repr_of, truthy, try_except, type_error,
};
pub(super) use crate::builtin_modules::difflib::support::{GenBody, generator};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

/// The classes of one imported `dis` module.
pub(super) struct Generation {
    pub(super) module: Rc<RefCell<PyModule>>,
    pub(super) instruction: ClassRc,
    pub(super) positions: ClassRc,
    pub(super) exception_entry: ClassRc,
    /// `dis.UNKNOWN`.
    pub(super) unknown: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `Instruction`, `Positions`, `_ExceptionTableEntry`, `UNKNOWN`,
//     `COMPILER_FLAG_NAMES`, `_have_code`, ... through its module namespace at
//     call time; the classes are kept to build the module's own named tuples
//     natively while the globals still name them.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<Generation>>> = const { RefCell::new(None) };
}

pub(super) fn install_state(generation: Generation) {
    STATE.with(|slot| *slot.borrow_mut() = Some(Rc::new(generation)));
}

pub(super) fn generation() -> Result<Rc<Generation>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("dis: module is not initialised".into()))
}

/// A global of the `dis` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let generation = generation()?;
    let value = generation.module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `dis.UNKNOWN`, read through the module namespace.
pub(super) fn unknown() -> Result<Value> {
    global("UNKNOWN")
}

/// Whether `value` is the `dis.UNKNOWN` sentinel the module created.
pub(super) fn is_unknown(value: &Value) -> bool {
    generation().is_ok_and(|g| crate::interpreter::values_are_identical(value, &g.unknown))
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

pub(super) const fn sig(
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: usize,
    kwonly: &'static [&'static str],
) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly,
        var_kw: false,
    }
}

/// Bind `args` to `sig` the way CPython binds a Python `def`'s arguments.
pub(super) fn bind_args(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    bind(sig, args)
}

// ---------------------------------------------------------------------------
// Generic operations
// ---------------------------------------------------------------------------

/// `builtins.<name>`, looked up at call time.
pub(super) fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

/// `print(*items, file=file)`.
pub(super) fn print(interp: &mut Interpreter, file: &Value, items: &[Value]) -> Result<()> {
    let print = builtin(interp, "print")?;
    call_kw(interp, print, items, &[("file", file.clone())])?;
    Ok(())
}

/// `print(text, file=file)`.
pub(super) fn print_line(interp: &mut Interpreter, file: &Value, text: &str) -> Result<()> {
    print(interp, file, &[Value::string(text)])
}

/// `type(value).__name__`.
pub(super) fn type_name(value: &Value) -> String {
    value_type_name_str(value).into_owned()
}

/// `str(value)`.
pub(super) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    if let ValueKind::Int(n) = value.kind() {
        return Ok(n.to_string());
    }
    let str_type = builtin(interp, "str")?;
    let converted = call(interp, str_type, std::slice::from_ref(value))?;
    Ok(text_of(&converted).unwrap_or_default())
}

/// `isinstance(value, (bytes, bytearray))`.
pub(super) fn is_bytes_like(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::Bytes(_))
        || pyrust_builtins::bytearray::as_bytearray_rc(value).is_some()
        || builtin_data_backing(value)
            .is_some_and(|backing| matches!(backing.kind(), ValueKind::Bytes(_)))
}

/// The text of a `str` (or `str` subclass instance).
pub(super) fn text_of(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    builtin_data_backing(value).and_then(|backing| backing.as_str().map(str::to_string))
}

/// `a <op> b`, natively for two `int`s that do not overflow.
pub(super) fn binop(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        let native = match op {
            BinaryOp::Add => x.checked_add(y),
            BinaryOp::Sub => x.checked_sub(y),
            BinaryOp::Mul => x.checked_mul(y),
            BinaryOp::BitAnd => Some(x & y),
            BinaryOp::BitXor => Some(x ^ y),
            BinaryOp::BitOr => Some(x | y),
            _ => None,
        };
        if let Some(n) = native {
            return Ok(Value::int(n));
        }
    }
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `a <cmp> b` as a truth value, natively for two `int`s.
pub(super) fn compare(
    interp: &mut Interpreter,
    a: &Value,
    op: BinaryOp,
    b: &Value,
) -> Result<bool> {
    if let (ValueKind::Int(x), ValueKind::Int(y)) = (a.kind(), b.kind()) {
        match op {
            BinaryOp::Lt => return Ok(x < y),
            BinaryOp::Le => return Ok(x <= y),
            BinaryOp::Gt => return Ok(x > y),
            BinaryOp::Ge => return Ok(x >= y),
            BinaryOp::Eq => return Ok(x == y),
            BinaryOp::Ne => return Ok(x != y),
            _ => {}
        }
    }
    let result = interp.eval_binary(a.clone(), op, b.clone())?;
    truthy(interp, &result)
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key)
}

/// `len(obj)`.
pub(super) fn len(interp: &mut Interpreter, obj: &Value) -> Result<i64> {
    interp.object_len(obj)
}

/// A lazily stepped Python iterator.
pub(super) struct PyIter(Value);

impl PyIter {
    /// `iter(value)`.
    pub(super) fn new(interp: &mut Interpreter, value: &Value) -> Result<Self> {
        Ok(Self(make_iterator(interp, value)?))
    }

    /// Wrap a value that already is an iterator (`next()` is called on it).
    pub(super) fn of(value: Value) -> Self {
        Self(value)
    }

    /// `next(it)`, `None` at exhaustion.
    pub(super) fn next(&self, interp: &mut Interpreter) -> Result<Option<Value>> {
        match interp.call_next(&self.0, None) {
            Ok(value) => Ok(Some(value)),
            Err(err) if is_stop_iteration_error(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }
}

/// `a, b, c = value` with CPython's unpacking errors.
pub(super) fn unpack(
    interp: &mut Interpreter,
    value: &Value,
    expected: usize,
) -> Result<Vec<Value>> {
    let items = match tuple_items(value) {
        Some(items) => items,
        None => {
            if !matches!(value.kind(), ValueKind::List(_)) && !iterable(interp, value)? {
                return Err(type_error(format!(
                    "cannot unpack non-iterable {} object",
                    type_name(value)
                )));
            }
            interp.collect_iterable(value)?
        }
    };
    if items.len() < expected {
        return Err(PyError::named(
            "ValueError",
            format!(
                "not enough values to unpack (expected {expected}, got {})",
                items.len()
            ),
        ));
    }
    if items.len() > expected {
        return Err(PyError::named(
            "ValueError",
            format!("too many values to unpack (expected {expected})"),
        ));
    }
    Ok(items)
}

/// Whether `iter(value)` succeeds.
fn iterable(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    Ok(try_except(interp, "TypeError", |interp| make_iterator(interp, value))?.is_ok())
}

/// `sep.join(items)`, natively when everything is a `str`.
pub(super) fn join(interp: &mut Interpreter, sep: &str, items: Vec<Value>) -> Result<Value> {
    if items.iter().all(|item| item.as_str().is_some()) {
        let parts: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
        return Ok(Value::string(parts.join(sep)));
    }
    let join = interp.get_attr(&Value::string(sep), "join")?;
    call(interp, join, &[Value::list(items)])
}

/// `raise error from None` inside the `except` clause that caught `context`.
pub(super) fn raise_from_none(
    interp: &mut Interpreter,
    error: PyError,
    context: PyError,
) -> PyError {
    let Ok(context) = interp.materialize_pyerror(context) else {
        return error;
    };
    let Ok(exception) = interp.materialize_pyerror(error) else {
        return PyError::runtime("dis: could not build exception".into());
    };
    let _ = interp.assign_attr(exception.clone(), "__context__", context);
    let _ = interp.assign_attr(exception.clone(), "__cause__", Value::none());
    let _ = interp.assign_attr(
        exception.clone(),
        "__suppress_context__",
        Value::bool_(true),
    );
    PyError::raised(exception)
}

// ---------------------------------------------------------------------------
// Named tuples
// ---------------------------------------------------------------------------

/// `cls(*items)` for one of the module's own named tuple classes, built the
/// way `tuple.__new__(cls, items)` builds it.
pub(super) fn make_tuple_instance(class: &ClassRc, items: Vec<Value>) -> Value {
    let mut attrs = InstanceAttrs::new();
    attrs.set_builtin_data(Value::tuple(items));
    Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs,
    })))
}

/// `<global class>(*items)`: built natively while the global is still
/// `native`.
pub(super) fn construct(
    interp: &mut Interpreter,
    name: &str,
    native: &ClassRc,
    items: Vec<Value>,
) -> Result<Value> {
    let class = global(name)?;
    if let ValueKind::PyClass(found) = class.kind()
        && Rc::ptr_eq(found, native)
    {
        return Ok(make_tuple_instance(native, items));
    }
    call(interp, class, &items)
}

/// `Positions(*item)`: the module's own `Positions` is built natively for up
/// to four items (the missing fields take their `None` defaults).
pub(super) fn positions(interp: &mut Interpreter, item: Option<Value>) -> Result<Value> {
    let generation = generation()?;
    let mut items = match item {
        None => Vec::new(),
        Some(item) => match tuple_items(&item) {
            Some(items) => items,
            None => interp.collect_iterable(&item)?,
        },
    };
    let class = global("Positions")?;
    let native = matches!(class.kind(), ValueKind::PyClass(found) if Rc::ptr_eq(found, &generation.positions));
    if native && items.len() <= 4 {
        items.resize(4, Value::none());
        return Ok(make_tuple_instance(&generation.positions, items));
    }
    call(interp, class, &items)
}

/// `Instruction(*fields)`.
pub(super) fn instruction(interp: &mut Interpreter, fields: Vec<Value>) -> Result<Value> {
    let generation = generation()?;
    construct(interp, "Instruction", &generation.instruction, fields)
}

/// The items of a `tuple` or tuple-subclass instance.
pub(super) fn tuple_items(value: &Value) -> Option<Vec<Value>> {
    match value.kind() {
        ValueKind::Tuple(items) => Some(items.to_vec()),
        ValueKind::PyInstance(instance) => {
            let instance = instance.borrow();
            match instance.attrs.builtin_data().map(Value::kind) {
                Some(ValueKind::Tuple(items)) => Some(items.to_vec()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The class of a value, when it is a Python class.
pub(super) fn class_value(value: &Value, what: &str) -> Result<ClassRc> {
    match value.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("dis: {what} is not a class"))),
    }
}
