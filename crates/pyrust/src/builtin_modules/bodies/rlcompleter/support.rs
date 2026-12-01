//! Interpreter plumbing of the native `rlcompleter` port: the module
//! namespace the `def`s read their globals from, and the Python operations
//! they share.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

pub(super) use crate::builtin_modules::bz2::support::{
    call, hasattr, method, str_text, truthy, try_except,
};
pub(super) use crate::builtin_modules::threading::args::{Sig, bind, sig};

// ---------------------------------------------------------------------------
// Per-interpreter state
// ---------------------------------------------------------------------------

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `builtins`, `inspect`, `keyword`, `re`, `__main__`, `readline`,
//     `_readline_available` and `get_class_members` through its module
//     namespace at call time, so patched globals behave as in CPython.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module only, no user data.
pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

/// Remember the module whose globals the `def`s read.
pub(super) fn install(module: &Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(module)));
}

/// A global of the `rlcompleter` module, read when the source reads it.
pub(super) fn global(name: &str) -> Result<Value> {
    let module = MODULE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("rlcompleter: module is not initialised".into()))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

// ---------------------------------------------------------------------------
// Generic operations
// ---------------------------------------------------------------------------

pub(super) fn s(text: &str) -> Value {
    Value::string(text)
}

/// `obj.name`.
pub(super) fn attr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<Value> {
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

/// `builtins.<name>(*args)`, looked up at call time.
pub(super) fn call_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let function = interp.get_attr(&builtins, name)?;
    call(interp, function, args)
}

/// `a == b`.
pub(super) fn equals(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

/// `a + b`.
pub(super) fn add(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), BinaryOp::Add, b.clone())
}

/// `a += b`: the in-place dunder first, then the plain binary operation with
/// the augmented-assignment diagnostics.
pub(super) fn add_assign(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    if let Some(result) = interp.try_inplace_op(a, BinaryOp::Add, b, true)? {
        return Ok(result);
    }
    interp.eval_binary_aug(a.clone(), BinaryOp::Add, b.clone())
}

/// `item in container`.
pub(super) fn contains(interp: &mut Interpreter, item: &Value, container: &Value) -> Result<bool> {
    let result = interp.eval_binary(item.clone(), BinaryOp::In, container.clone())?;
    truthy(interp, &result)
}

/// `obj[key]`.
pub(super) fn getitem(interp: &mut Interpreter, obj: &Value, key: &Value) -> Result<Value> {
    crate::builtin_modules::operator::getitem_value(interp, obj.clone(), key.clone())
}

/// `value[:n]`.
pub(super) fn prefix(interp: &mut Interpreter, value: &Value, n: usize) -> Result<Value> {
    if let Some(text) = value.as_str() {
        return Ok(Value::string(text.chars().take(n).collect::<String>()));
    }
    let slice = call_builtin(interp, "slice", &[Value::none(), Value::int(n as i64)])?;
    getitem(interp, value, &slice)
}

/// `len(value)` as a count.
pub(super) fn length(interp: &mut Interpreter, value: &Value) -> Result<usize> {
    let len = call_builtin(interp, "len", std::slice::from_ref(value))?;
    Ok(len.as_int().unwrap_or(0).max(0) as usize)
}

/// `list(iterable)` snapshot of an iterable's items.
pub(super) fn items_of(interp: &mut Interpreter, iterable: &Value) -> Result<Vec<Value>> {
    interp.collect_iterable(iterable)
}
