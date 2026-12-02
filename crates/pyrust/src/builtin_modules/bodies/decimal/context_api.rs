//! The Python-facing behaviour of `Context`, its `flags` / `traps`
//! `SignalDict` views, the `localcontext()` manager and the module-level
//! context functions.

use std::cell::Cell;
use std::rc::Rc;

use num_traits::ToPrimitive;

use super::api::{Binary, ROUNDING_ERROR, Unary};
use super::args::{self, type_error, value_error};
use super::context::{Ctx, MAX_EMAX, MAX_PREC, MIN_EMIN, Rounding, SIGNALS, context_repr};
use super::number::Dec;
use super::state::{
    ClassRc, ManagerState, Registry, SignalDictState, call, convert_operand_raise, ctx_cell_of,
    current_context, int_of, new_context, new_context_in, new_decimal, new_manager, registry, run,
    set_current_context, signal_dict_of,
};
use crate::builtin_modules::macros::native_state::try_with_native_state;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, class_is_subclass_of, render_value_repr};
use crate::value::{Value, ValueKind};

const SIGNAL_KEY_ERROR: &str = "valid values for signals are:\n  [InvalidOperation, FloatOperation, DivisionByZero,\n   Overflow, Underflow, Subnormal, Inexact, Rounded,\n   Clamped]";

/// The keyword list of `Context(...)`.
const SETTINGS: [&str; 8] = [
    "prec", "rounding", "Emin", "Emax", "capitals", "clamp", "flags", "traps",
];

fn key_error(msg: &str) -> PyError {
    PyError::key_error(Value::string(msg))
}

/// The receiver of a `Context` method.
pub(super) fn ctx_receiver(value: &Value) -> Result<Rc<Cell<Ctx>>> {
    ctx_cell_of(value).ok_or_else(|| {
        type_error(format!(
            "descriptor requires a 'decimal.Context' object but received a '{}'",
            super::state::type_name(value)
        ))
    })
}

// ── Settings ─────────────────────────────────────────────────────────────────

/// `PyLong_AsSsize_t` as the context setters use it.
fn ssize(value: &Value) -> Result<i64> {
    let Some(n) = int_of(value) else {
        return Err(type_error("an integer is required"));
    };
    n.to_i64().ok_or_else(|| {
        PyError::named(
            "OverflowError",
            "Python int too large to convert to C ssize_t",
        )
    })
}

/// The status bits of one signal class (`exception_as_flag`).
fn signal_flag(registry: &Registry, key: &Value) -> Result<u32> {
    registry
        .signals
        .iter()
        .position(|class| class.is_identical_to(key))
        .map(|index| SIGNALS[index].1)
        .ok_or_else(|| key_error(SIGNAL_KEY_ERROR))
}

/// `list_as_flags`: a list of signal classes.
fn list_as_flags(registry: &Registry, items: &[Value]) -> Result<u32> {
    let mut flags = 0;
    for item in items {
        flags |= signal_flag(registry, item)?;
    }
    Ok(flags)
}

/// `dict_as_flags`: a dict with exactly the nine signals as keys.
fn dict_as_flags(interp: &mut Interpreter, registry: &Registry, dict: &Value) -> Result<u32> {
    let is_dict = match dict.kind() {
        ValueKind::Dict(_) => true,
        ValueKind::PyInstance(_) => crate::interpreter::coerce_subclass_backing(dict, &[])
            .is_some_and(|b| matches!(b.kind(), ValueKind::Dict(_))),
        _ => false,
    };
    if !is_dict {
        return Err(type_error("argument must be a signal dict"));
    }
    let length = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(dict),
    )?;
    if int_of(&length).and_then(|n| n.to_usize()) != Some(SIGNALS.len()) {
        return Err(key_error("invalid signal dict"));
    }
    let contains = interp.get_attr(dict, "__contains__")?;
    let getitem = interp.get_attr(dict, "__getitem__")?;
    let mut flags = 0;
    for (index, class) in registry.signals.iter().enumerate() {
        let present = call(interp, contains.clone(), std::slice::from_ref(class))?;
        if !interp.truthy_value(&present)? {
            return Err(key_error("invalid signal dict"));
        }
        let value = call(interp, getitem.clone(), std::slice::from_ref(class))?;
        if interp.truthy_value(&value)? {
            flags |= SIGNALS[index].1;
        }
    }
    Ok(flags)
}

/// The bits of a `SignalDict` instance.
fn signal_dict_flags(value: &Value) -> Option<u32> {
    try_with_native_state::<SignalDictState, _>(value, |state| {
        let ctx = state.ctx.get();
        if state.traps { ctx.traps } else { ctx.status }
    })
}

/// A `flags=` / `traps=` value: a `SignalDict` or a complete `dict`.
fn mapping_as_flags(interp: &mut Interpreter, value: &Value) -> Result<u32> {
    if let Some(flags) = signal_dict_flags(value) {
        return Ok(flags);
    }
    dict_as_flags(interp, &*registry()?, value)
}

/// The eight context attributes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Setting {
    Prec,
    Rounding,
    Emin,
    Emax,
    Capitals,
    Clamp,
    Flags,
    Traps,
}

const SETTING_ORDER: [Setting; 8] = [
    Setting::Prec,
    Setting::Rounding,
    Setting::Emin,
    Setting::Emax,
    Setting::Capitals,
    Setting::Clamp,
    Setting::Flags,
    Setting::Traps,
];

/// Assign one context attribute (the `context_set*` setters).  `from_init`
/// additionally accepts a list of signals for `flags` / `traps`.
pub(super) fn set_setting(
    interp: &mut Interpreter,
    cell: &Rc<Cell<Ctx>>,
    setting: Setting,
    value: &Value,
    from_init: bool,
) -> Result<()> {
    let mut ctx = cell.get();
    match setting {
        Setting::Prec => {
            let x = ssize(value)?;
            if !(1..=MAX_PREC).contains(&x) {
                return Err(value_error("valid range for prec is [1, MAX_PREC]"));
            }
            ctx.prec = x;
        }
        Setting::Emin => {
            let x = ssize(value)?;
            if !(MIN_EMIN..=0).contains(&x) {
                return Err(value_error("valid range for Emin is [MIN_EMIN, 0]"));
            }
            ctx.emin = x;
        }
        Setting::Emax => {
            let x = ssize(value)?;
            if !(0..=MAX_EMAX).contains(&x) {
                return Err(value_error("valid range for Emax is [0, MAX_EMAX]"));
            }
            ctx.emax = x;
        }
        Setting::Capitals => {
            let x = ssize(value)?;
            if x != 0 && x != 1 {
                return Err(value_error("valid values for capitals are 0 or 1"));
            }
            ctx.capitals = x == 1;
        }
        Setting::Clamp => {
            let x = ssize(value)?;
            if x != 0 && x != 1 {
                return Err(value_error("valid values for clamp are 0 or 1"));
            }
            ctx.clamp = x == 1;
        }
        Setting::Rounding => {
            ctx.rounding = value
                .as_str()
                .and_then(Rounding::from_name)
                .ok_or_else(|| type_error(ROUNDING_ERROR))?;
        }
        Setting::Flags | Setting::Traps => {
            let flags = match value.kind() {
                ValueKind::List(items) if from_init => {
                    let items = items.clone();
                    list_as_flags(&*registry()?, &items)?
                }
                _ => mapping_as_flags(interp, value)?,
            };
            // Re-read: converting the mapping may have run Python code.
            ctx = cell.get();
            if setting == Setting::Flags {
                ctx.status = flags;
            } else {
                ctx.traps = flags;
            }
        }
    }
    cell.set(ctx);
    Ok(())
}

/// `context_setattrs`: apply the non-`None` settings in order.
fn apply_settings(
    interp: &mut Interpreter,
    cell: &Rc<Cell<Ctx>>,
    settings: &[Option<&Value>; 8],
) -> Result<()> {
    for (setting, value) in SETTING_ORDER.iter().zip(settings) {
        if let Some(value) = value.filter(|v| !v.is_none()) {
            set_setting(interp, cell, *setting, value, true)?;
        }
    }
    Ok(())
}

/// Read one context attribute.
pub(super) fn get_setting(context: &Value, setting: Setting) -> Result<Value> {
    let ctx = ctx_receiver(context)?.get();
    Ok(match setting {
        Setting::Prec => Value::int(ctx.prec),
        Setting::Emin => Value::int(ctx.emin),
        Setting::Emax => Value::int(ctx.emax),
        Setting::Capitals => Value::int(i64::from(ctx.capitals)),
        Setting::Clamp => Value::int(i64::from(ctx.clamp)),
        Setting::Rounding => Value::string(ctx.rounding.name()),
        Setting::Flags => signal_dict_of(context, false)?,
        Setting::Traps => signal_dict_of(context, true)?,
    })
}

// ── Context construction ─────────────────────────────────────────────────────

/// The settings a new `Context()` starts from: `DefaultContext`'s current
/// ones, with clean flags.
fn template() -> Ctx {
    let mut ctx = registry()
        .ok()
        .and_then(|r| ctx_cell_of(&r.default_context))
        .map(|cell| cell.get())
        .unwrap_or_else(Ctx::default_context);
    ctx.status = 0;
    ctx
}

fn context_subtype(cls: &Value) -> Result<ClassRc> {
    let context = registry()?.context.clone();
    match cls.kind() {
        ValueKind::PyClass(class) if class_is_subclass_of(class, &context) => Ok(Rc::clone(class)),
        ValueKind::PyClass(class) => {
            let name = class.borrow().name.clone();
            Err(type_error(format!(
                "decimal.Context.__new__({name}): {name} is not a subtype of decimal.Context"
            )))
        }
        _ => Err(type_error(
            "decimal.Context.__new__(X): X is not a type object",
        )),
    }
}

/// `Context.__new__(cls, ...)`: a context with the default settings.
pub(super) fn context_new(args: &[ExpandedCallArg]) -> Result<Value> {
    let (cls, _) = args::receiver(args)
        .map_err(|_| type_error("decimal.Context.__new__(): not enough arguments"))?;
    let class = context_subtype(cls)?;
    new_context_in(&class, template())
}

/// `Context.__init__(self, prec=None, rounding=None, Emin=None, Emax=None,
/// capitals=None, clamp=None, flags=None, traps=None)`.
pub(super) fn context_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    let cell = ctx_receiver(receiver)?;
    let settings = args::parse(SETTINGS, 0, rest)?;
    apply_settings(interp, &cell, &settings)?;
    Ok(Value::none())
}

/// `Context.copy()` / `__copy__`: always an exact `Context`.
pub(super) fn context_copy(context: &Value) -> Result<Value> {
    new_context(ctx_receiver(context)?.get())
}

/// `repr(context)`.
pub(super) fn repr(context: &Value) -> Result<Value> {
    Ok(Value::string(context_repr(&ctx_receiver(context)?.get())))
}

/// The signal classes whose bits are set in `flags`, in signal order.
fn flags_as_list(registry: &Registry, flags: u32) -> Vec<Value> {
    SIGNALS
        .iter()
        .enumerate()
        .filter(|(_, (_, mask))| flags & mask != 0)
        .map(|(index, _)| registry.signals[index].clone())
        .collect()
}

/// `Context.__reduce__()`.
pub(super) fn reduce(interp: &mut Interpreter, context: &Value) -> Result<Value> {
    let ctx = ctx_receiver(context)?.get();
    let registry = registry()?;
    let class = interp.get_attr(context, "__class__")?;
    Ok(Value::tuple(vec![
        class,
        Value::tuple(vec![
            Value::int(ctx.prec),
            Value::string(ctx.rounding.name()),
            Value::int(ctx.emin),
            Value::int(ctx.emax),
            Value::int(i64::from(ctx.capitals)),
            Value::int(i64::from(ctx.clamp)),
            Value::list(flags_as_list(&registry, ctx.status)),
            Value::list(flags_as_list(&registry, ctx.traps)),
        ]),
    ]))
}

// ── Module functions ─────────────────────────────────────────────────────────

/// `getcontext()`.
pub(super) fn getcontext(args: &[ExpandedCallArg]) -> Result<Value> {
    args::no_args("decimal.getcontext", args)?;
    current_context()
}

/// `PyDec_SetCurrentContext`: the three template contexts are copied (with
/// clean flags) instead of being installed themselves.
fn install_context(context: &Value) -> Result<()> {
    let Some(cell) = ctx_cell_of(context) else {
        return Err(type_error("argument must be a context"));
    };
    let registry = registry()?;
    let is_template = [
        &registry.default_context,
        &registry.basic_context,
        &registry.extended_context,
    ]
    .iter()
    .any(|template| template.is_identical_to(context));
    if is_template {
        let mut ctx = cell.get();
        ctx.status = 0;
        return set_current_context(new_context(ctx)?);
    }
    set_current_context(context.clone())
}

/// `setcontext(context)`.
pub(super) fn setcontext(args: &[ExpandedCallArg]) -> Result<Value> {
    let context = args::one_arg("decimal.setcontext", args)?;
    install_context(context)?;
    Ok(Value::none())
}

/// `localcontext(ctx=None, **kwargs)`.
pub(super) fn localcontext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [
        ctx,
        prec,
        rounding,
        emin,
        emax,
        capitals,
        clamp,
        flags,
        traps,
    ] = args::parse(
        [
            "ctx", "prec", "rounding", "Emin", "Emax", "capitals", "clamp", "flags", "traps",
        ],
        0,
        args,
    )?;
    let global = current_context()?;
    let local = match ctx.filter(|c| !c.is_none()) {
        None => global.clone(),
        Some(given) => {
            if ctx_cell_of(given).is_none() {
                return Err(type_error("optional argument must be a context"));
            }
            given.clone()
        }
    };
    let local_copy = context_copy(&local)?;
    let cell = ctx_receiver(&local_copy)?;
    apply_settings(
        interp,
        &cell,
        &[prec, rounding, emin, emax, capitals, clamp, flags, traps],
    )?;
    let manager = new_manager(local_copy)?;
    try_with_native_state::<ManagerState, _>(&manager, |state| {
        *state.global.borrow_mut() = Some(global);
    });
    Ok(manager)
}

/// `ContextManager.__enter__`.
pub(super) fn manager_enter(args: &[ExpandedCallArg]) -> Result<Value> {
    let (receiver, _) = args::receiver(args)?;
    let local = try_with_native_state::<ManagerState, _>(receiver, |state| state.local.clone())
        .ok_or_else(|| type_error("descriptor requires a 'decimal.ContextManager' object"))?;
    install_context(&local)?;
    Ok(local)
}

/// `ContextManager.__exit__`.
pub(super) fn manager_exit(args: &[ExpandedCallArg]) -> Result<Value> {
    let (receiver, _) = args::receiver(args)?;
    let global =
        try_with_native_state::<ManagerState, _>(receiver, |state| state.global.borrow().clone())
            .ok_or_else(|| type_error("descriptor requires a 'decimal.ContextManager' object"))?;
    if let Some(global) = global {
        install_context(&global)?;
    }
    Ok(Value::none())
}

// ── SignalDict ───────────────────────────────────────────────────────────────

fn signal_dict_state(value: &Value) -> Result<(Rc<Cell<Ctx>>, bool)> {
    try_with_native_state::<SignalDictState, _>(value, |state| (Rc::clone(&state.ctx), state.traps))
        .ok_or_else(|| type_error("descriptor requires a 'decimal.SignalDictMixin' object"))
}

/// `SignalDict.__getitem__(key)`.
pub(super) fn signal_dict_getitem(args: &[ExpandedCallArg]) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    let key = args::one_arg("__getitem__", rest)?;
    let (cell, traps) = signal_dict_state(receiver)?;
    let flag = signal_flag(&*registry()?, key)?;
    let ctx = cell.get();
    let bits = if traps { ctx.traps } else { ctx.status };
    Ok(Value::bool_(bits & flag != 0))
}

/// `SignalDict.__setitem__(key, value)`.
pub(super) fn signal_dict_setitem(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    let [key, value] = args::exact("__setitem__", rest)?;
    let (cell, traps) = signal_dict_state(receiver)?;
    let flag = signal_flag(&*registry()?, key)?;
    let on = interp.truthy_value(value)?;
    let mut ctx = cell.get();
    let bits = if traps {
        &mut ctx.traps
    } else {
        &mut ctx.status
    };
    if on {
        *bits |= flag;
    } else {
        *bits &= !flag;
    }
    cell.set(ctx);
    Ok(Value::none())
}

/// `SignalDict.__delitem__(key)`.
pub(super) fn signal_dict_delitem(_args: &[ExpandedCallArg]) -> Result<Value> {
    Err(value_error("signal keys cannot be deleted"))
}

/// `(signal class, bool)` for every signal, in signal order.
fn signal_dict_items(value: &Value) -> Result<Vec<(Value, Value)>> {
    let (cell, traps) = signal_dict_state(value)?;
    let ctx = cell.get();
    let bits = if traps { ctx.traps } else { ctx.status };
    let registry = registry()?;
    Ok(SIGNALS
        .iter()
        .enumerate()
        .map(|(index, (_, mask))| {
            (
                registry.signals[index].clone(),
                Value::bool_(bits & mask != 0),
            )
        })
        .collect())
}

/// `iter(signal_dict)`: the signal classes.
pub(super) fn signal_dict_iter(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (receiver, _) = args::receiver(args)?;
    signal_dict_state(receiver)?;
    let keys = Value::tuple(registry()?.signals.clone());
    call(interp, Value::builtin_function("iter"), &[keys])
}

/// `repr(signal_dict)`: `{<class 'decimal.InvalidOperation'>:False, ...}`.
pub(super) fn signal_dict_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (receiver, _) = args::receiver(args)?;
    let mut parts = Vec::with_capacity(SIGNALS.len());
    for (class, on) in signal_dict_items(receiver)? {
        let shown = render_value_repr(interp, &class)?;
        let state = if interp.truthy_value(&on)? {
            "True"
        } else {
            "False"
        };
        parts.push(format!("{shown}:{state}"));
    }
    Ok(Value::string(format!("{{{}}}", parts.join(", "))))
}

/// `SignalDict.copy()`: a real `dict`.
pub(super) fn signal_dict_copy(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (receiver, rest) = args::receiver(args)?;
    args::no_args("copy", rest)?;
    let items = signal_dict_items(receiver)?;
    super::api::make_dict(interp, items)
}

/// `SignalDict.__eq__` / `__ne__`.
pub(super) fn signal_dict_richcmp(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    negate: bool,
) -> Result<Value> {
    let (left, right) = args::operands("comparison", args)?;
    let (cell, traps) = signal_dict_state(left)?;
    let ctx = cell.get();
    let mine = if traps { ctx.traps } else { ctx.status };
    let theirs = if let Some(flags) = signal_dict_flags(right) {
        flags
    } else if matches!(right.kind(), ValueKind::Dict(_)) {
        match dict_as_flags(interp, &*registry()?, right) {
            Ok(flags) => flags,
            Err(_) => return Err(value_error("invalid signal dict")),
        }
    } else {
        return Ok(Value::not_implemented());
    };
    Ok(Value::bool_((mine == theirs) != negate))
}

// ── Context arithmetic plumbing ──────────────────────────────────────────────

/// The context and operand of a `METH_O` context method.
pub(super) fn operand1(
    qualname: &str,
    args: &[ExpandedCallArg],
) -> Result<(Rc<Cell<Ctx>>, Rc<Dec>)> {
    let (receiver, rest) = args::receiver(args)?;
    let cell = ctx_receiver(receiver)?;
    let a = convert_operand_raise(args::one_arg(qualname, rest)?)?;
    Ok((cell, a))
}

/// The context and operands of a two-operand context method.
pub(super) fn operand2(
    name: &str,
    args: &[ExpandedCallArg],
) -> Result<(super::state::CtxCell, Rc<Dec>, Rc<Dec>)> {
    let (receiver, rest) = args::receiver(args)?;
    let cell = ctx_receiver(receiver)?;
    let [a, b] = args::exact(name, rest)?;
    let a = convert_operand_raise(a)?;
    let b = convert_operand_raise(b)?;
    Ok((cell, a, b))
}

/// A context method `m(a)` returning a decimal.
pub(super) fn unary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &str,
    op: Unary,
) -> Result<Value> {
    let (cell, a) = operand1(qualname, args)?;
    let result = run(interp, &cell, |ctx| op(&a, ctx))?;
    new_decimal(result)
}

/// A context method `m(a, b)` returning a decimal.
pub(super) fn binary(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &str,
    op: Binary,
) -> Result<Value> {
    let (cell, a, b) = operand2(name, args)?;
    let result = run(interp, &cell, |ctx| op(&a, &b, ctx))?;
    new_decimal(result)
}
