//! Interpreter-facing state of the `decimal` module: the native payloads of
//! `Decimal` / `Context` / `SignalDict` instances, the per-interpreter class
//! registry, the current context (a `contextvars.ContextVar`), operand
//! conversion and the translation of status flags into Python exceptions.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use num_bigint::BigInt;

use super::args::type_error;
use super::context::{CONDITIONS, Ctx, MALLOC_ERROR, SIGNALS};
use super::number::Dec;
use crate::builtin_modules::macros::native_state::{set_native_state, try_with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_subclass_of, coerce_subclass_backing,
    error_type_name_str,
};
use crate::value::{InstanceAttrs, PyClass, PyInstance, Value, ValueKind};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

/// The settings of a `Context` instance, shared with its `flags` / `traps`
/// views.
pub(super) type CtxCell = Rc<Cell<Ctx>>;

/// Native payload of a `Decimal` instance.  The `Rc` lets callers keep the
/// value past the instance-state borrow.
pub(super) struct DecState(pub(super) Rc<Dec>);

/// Native payload of a `Context` instance.  The cell is shared with the
/// `flags` / `traps` `SignalDict` views, which are created on first access.
pub(super) struct ContextState {
    pub(super) ctx: Rc<Cell<Ctx>>,
    pub(super) flags: RefCell<Option<Value>>,
    pub(super) traps: RefCell<Option<Value>>,
}

/// Native payload of a `SignalDict`: a live view of a context's status
/// (`flags`) or trap (`traps`) bits.
pub(super) struct SignalDictState {
    pub(super) ctx: Rc<Cell<Ctx>>,
    pub(super) traps: bool,
}

/// Native payload of the `localcontext()` manager.
pub(super) struct ManagerState {
    pub(super) local: Value,
    pub(super) global: RefCell<Option<Value>>,
}

/// The classes and singletons of the newest imported `decimal` module.
pub(super) struct Registry {
    pub(super) decimal: ClassRc,
    pub(super) context: ClassRc,
    pub(super) signal_dict: ClassRc,
    pub(super) manager: ClassRc,
    pub(super) decimal_tuple: Value,
    /// The signal exception classes, in `context::SIGNALS` order.
    pub(super) signals: Vec<Value>,
    /// The condition exception classes, in `context::CONDITIONS` order.
    pub(super) conditions: Vec<Value>,
    pub(super) default_context: Value,
    pub(super) basic_context: Value,
    pub(super) extended_context: Value,
    /// `contextvars.ContextVar('decimal_context')`.
    pub(super) context_var: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native methods have no module reference, yet they must build
//     `Decimal` results, raise the module's signal classes and find the
//     current context variable.
// (b) `REGISTRY` is the newest import (a re-import after
//     `del sys.modules['decimal']` replaces it, like CPython's module
//     globals); `DECIMAL_CLASSES` keeps every generation so instances of an
//     older import are still recognised as exact `Decimal`s.
pyrust_core::gil_local! {
    static REGISTRY: RefCell<Option<Rc<Registry>>> = const { RefCell::new(None) };
    static DECIMAL_CLASSES: RefCell<Vec<ClassRc>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn install_registry(registry: Registry) {
    DECIMAL_CLASSES.with(|classes| classes.borrow_mut().push(Rc::clone(&registry.decimal)));
    REGISTRY.with(|slot| *slot.borrow_mut() = Some(Rc::new(registry)));
}

pub(super) fn registry() -> Result<Rc<Registry>> {
    REGISTRY
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("decimal is not initialised".to_string()))
}

// ── Calls ────────────────────────────────────────────────────────────────────

pub(super) fn call(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

// ── Decimal instances ────────────────────────────────────────────────────────

/// The value of a `Decimal` (or subclass) instance.
pub(super) fn dec_of(value: &Value) -> Option<Rc<Dec>> {
    try_with_native_state::<DecState, _>(value, |state| Rc::clone(&state.0))
}

/// `type(value) is Decimal`.
pub(super) fn is_exact_decimal(value: &Value) -> bool {
    match value.kind() {
        ValueKind::PyInstance(instance) => {
            let instance = instance.borrow();
            DECIMAL_CLASSES.with(|classes| {
                classes
                    .borrow()
                    .iter()
                    .any(|c| Rc::ptr_eq(c, &instance.class))
            })
        }
        _ => false,
    }
}

/// Whether `class` is `Decimal` itself.
pub(super) fn is_decimal_class(class: &ClassRc) -> bool {
    DECIMAL_CLASSES.with(|classes| classes.borrow().iter().any(|c| Rc::ptr_eq(c, class)))
}

/// Whether `class` is `Decimal` or one of its subclasses.
pub(super) fn is_decimal_subclass(class: &ClassRc) -> bool {
    DECIMAL_CLASSES.with(|classes| {
        classes
            .borrow()
            .iter()
            .any(|c| class_is_subclass_of(class, c))
    })
}

fn new_instance<T: 'static>(class: &ClassRc, state: T) -> Result<Value> {
    let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(class),
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&instance, state)?;
    Ok(instance)
}

/// A new instance of `class` (a `Decimal` subtype) holding `value`.
pub(super) fn new_decimal_in(class: &ClassRc, value: Rc<Dec>) -> Result<Value> {
    new_instance(class, DecState(value))
}

/// A new exact `Decimal`.
pub(super) fn new_decimal(value: Dec) -> Result<Value> {
    new_decimal_in(&registry()?.decimal, Rc::new(value))
}

// ── Context instances ────────────────────────────────────────────────────────

/// The shared cell of a `Context` (or subclass) instance.
pub(super) fn ctx_cell_of(value: &Value) -> Option<Rc<Cell<Ctx>>> {
    try_with_native_state::<ContextState, _>(value, |state| Rc::clone(&state.ctx))
}

/// A new instance of `class` (a `Context` subtype) with the settings `ctx`.
pub(super) fn new_context_in(class: &ClassRc, ctx: Ctx) -> Result<Value> {
    new_instance(
        class,
        ContextState {
            ctx: Rc::new(Cell::new(ctx)),
            flags: RefCell::new(None),
            traps: RefCell::new(None),
        },
    )
}

/// A new exact `Context`.
pub(super) fn new_context(ctx: Ctx) -> Result<Value> {
    new_context_in(&registry()?.context, ctx)
}

/// The `flags` (or `traps`) `SignalDict` of a context, created on first use
/// so that `ctx.flags is ctx.flags`.
pub(super) fn signal_dict_of(context: &Value, traps: bool) -> Result<Value> {
    let existing = try_with_native_state::<ContextState, _>(context, |state| {
        let slot = if traps { &state.traps } else { &state.flags };
        (slot.borrow().clone(), Rc::clone(&state.ctx))
    });
    let Some((existing, cell)) = existing else {
        return Err(type_error("argument must be a context"));
    };
    if let Some(view) = existing {
        return Ok(view);
    }
    let view = new_instance(
        &registry()?.signal_dict,
        SignalDictState { ctx: cell, traps },
    )?;
    try_with_native_state::<ContextState, _>(context, |state| {
        let slot = if traps { &state.traps } else { &state.flags };
        *slot.borrow_mut() = Some(view.clone());
    });
    Ok(view)
}

pub(super) fn new_manager(local: Value) -> Result<Value> {
    new_instance(
        &registry()?.manager,
        ManagerState {
            local,
            global: RefCell::new(None),
        },
    )
}

/// `getcontext()`: the current context of this thread / `contextvars`
/// context, created on first use as a copy of `DefaultContext`.
pub(super) fn current_context() -> Result<Value> {
    let registry = registry()?;
    if let Some(context) =
        crate::builtin_modules::contextvars::native_var_get(&registry.context_var)?
    {
        return Ok(context);
    }
    let mut template = ctx_cell_of(&registry.default_context)
        .map(|cell| cell.get())
        .unwrap_or_else(Ctx::default_context);
    template.status = 0;
    let context = new_context_in(&registry.context, template)?;
    crate::builtin_modules::contextvars::native_var_set(&registry.context_var, context.clone())?;
    Ok(context)
}

pub(super) fn set_current_context(context: Value) -> Result<()> {
    let registry = registry()?;
    crate::builtin_modules::contextvars::native_var_set(&registry.context_var, context)
}

/// The cell of the current context.
pub(super) fn current_cell() -> Result<Rc<Cell<Ctx>>> {
    let context = current_context()?;
    ctx_cell_of(&context).ok_or_else(|| type_error("argument must be a context"))
}

/// An optional `context=None` argument: the given context or the current
/// one.
pub(super) fn context_or_current(arg: Option<&Value>) -> Result<Rc<Cell<Ctx>>> {
    match arg {
        None => current_cell(),
        Some(value) if value.is_none() => current_cell(),
        Some(value) => {
            ctx_cell_of(value).ok_or_else(|| type_error("optional argument must be a context"))
        }
    }
}

// ── Status → exceptions ──────────────────────────────────────────────────────

/// The exception for the trapped conditions `flags` (`flags_as_exception` /
/// `flags_as_list`): the first signal in signal order, raised with the list
/// of every trapped condition as its argument.
fn signal_error(interp: &mut Interpreter, flags: u32) -> PyError {
    let registry = match registry() {
        Ok(registry) => registry,
        Err(err) => return err,
    };
    let class = SIGNALS
        .iter()
        .position(|(_, mask)| flags & mask != 0)
        .map(|index| registry.signals[index].clone());
    let Some(class) = class else {
        return PyError::runtime("decimal: invalid error flag".to_string());
    };
    let mut list = Vec::new();
    for (index, (_, flag)) in CONDITIONS.iter().enumerate() {
        if flags & flag != 0 {
            list.push(registry.conditions[index].clone());
        }
    }
    for (index, (_, mask)) in SIGNALS.iter().enumerate().skip(1) {
        if flags & mask != 0 {
            list.push(registry.signals[index].clone());
        }
    }
    match call(interp, class, &[Value::list(list)]) {
        Ok(exception) => PyError::raised(exception),
        Err(err) => err,
    }
}

/// `dec_addstatus`: merge the conditions of a finished operation into the
/// context and raise if one of them is trapped.
pub(super) fn add_status(
    interp: &mut Interpreter,
    cell: &Rc<Cell<Ctx>>,
    status: u32,
) -> Result<()> {
    if status == 0 {
        return Ok(());
    }
    let mut ctx = cell.get();
    ctx.status |= status;
    cell.set(ctx);
    if status & (ctx.traps | MALLOC_ERROR) != 0 {
        if status & MALLOC_ERROR != 0 {
            return Err(PyError::named("MemoryError", ""));
        }
        return Err(signal_error(interp, status & ctx.traps));
    }
    Ok(())
}

/// Run an arithmetic operation under the context in `cell`: on a working
/// copy with a clean status, whose conditions are then merged (and raised if
/// trapped).
pub(super) fn run<R>(
    interp: &mut Interpreter,
    cell: &Rc<Cell<Ctx>>,
    op: impl FnOnce(&mut Ctx) -> R,
) -> Result<R> {
    let mut work = cell.get();
    work.status = 0;
    let result = op(&mut work);
    add_status(interp, cell, work.status)?;
    Ok(result)
}

// ── Operand conversion ───────────────────────────────────────────────────────

/// The value of `value` when `isinstance(value, int)`.
pub(super) fn int_of(value: &Value) -> Option<BigInt> {
    let direct = |v: &Value| match v.kind() {
        ValueKind::Int(n) => Some(BigInt::from(n)),
        ValueKind::BigInt(b) => Some(b.clone()),
        ValueKind::Bool(b) => Some(BigInt::from(u8::from(b))),
        _ => None,
    };
    if let Some(n) = direct(value) {
        return Some(n);
    }
    if !matches!(value.kind(), ValueKind::PyInstance(_)) || dec_of(value).is_some() {
        return None;
    }
    direct(&coerce_subclass_backing(value, &[])?)
}

/// The value of `value` when `isinstance(value, float)`.
pub(super) fn float_of(value: &Value) -> Option<f64> {
    match value.kind() {
        ValueKind::Float(f) => Some(f),
        ValueKind::PyInstance(_) if dec_of(value).is_none() => {
            match coerce_subclass_backing(value, &[])?.kind() {
                ValueKind::Float(f) => Some(f),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The text of `value` when `isinstance(value, str)`.
pub(super) fn str_of(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    if !matches!(value.kind(), ValueKind::PyInstance(_)) || dec_of(value).is_some() {
        return None;
    }
    coerce_subclass_backing(value, &[])?
        .as_str()
        .map(str::to_string)
}

/// `convert_op`: an operand of a binary operator — a `Decimal` or an `int`
/// (converted exactly); `None` means `NotImplemented`.
pub(super) fn convert_operand(value: &Value) -> Option<Rc<Dec>> {
    if let Some(dec) = dec_of(value) {
        return Some(dec);
    }
    int_of(value).map(|n| Rc::new(Dec::from_bigint(&n)))
}

/// `Py_TYPE(value)->tp_name` for a conversion error.
pub(super) fn type_name(value: &Value) -> String {
    error_type_name_str(value).into_owned()
}

/// `CONVERT_OP_RAISE`: an operand of a method — anything else is a
/// `TypeError`.
pub(super) fn convert_operand_raise(value: &Value) -> Result<Rc<Dec>> {
    convert_operand(value).ok_or_else(|| {
        type_error(format!(
            "conversion from {} to Decimal is not supported",
            type_name(value)
        ))
    })
}
