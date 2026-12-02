//! Native Rust implementation of `unittest.signals`.

use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    call, descriptor_get_method, isinstance, make_bare_instance, method, primitive_type,
    setattr_val, truthy, type_error, update_wrapper_attrs, with_state, with_state_mut,
};

/// `_InterruptHandler.__init__(self, default_handler)`.
pub(super) fn interrupt_handler_init(
    interp: &mut Interpreter,
    self_val: &Value,
    default_handler: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "called", Value::bool_(false))?;
    setattr_val(
        interp,
        self_val,
        "original_handler",
        default_handler.clone(),
    )?;
    let int_cls = primitive_type("int")?;
    let effective = if isinstance(interp, &default_handler, &int_cls)? {
        let signal_mod = interp.load_module("signal")?;
        let sig_dfl = interp.get_attr(&signal_mod, "SIG_DFL")?;
        let sig_ign = interp.get_attr(&signal_mod, "SIG_IGN")?;
        if super::support::py_eq(interp, &default_handler, &sig_dfl)? {
            interp.get_attr(&signal_mod, "default_int_handler")?
        } else if super::support::py_eq(interp, &default_handler, &sig_ign)? {
            Value::builtin_function("unittest._sig_ign_noop")
        } else {
            return Err(type_error(
                "expected SIGINT signal handler to be signal.SIG_IGN, signal.SIG_DFL, or a callable object",
            ));
        }
    } else {
        default_handler
    };
    setattr_val(interp, self_val, "default_handler", effective)?;
    Ok(Value::none())
}

/// `_InterruptHandler.__call__(self, signum, frame)`.
pub(super) fn interrupt_handler_call(
    interp: &mut Interpreter,
    self_val: &Value,
    signum: Value,
    frame: Value,
) -> Result<Value> {
    let signal_mod = interp.load_module("signal")?;
    let sigint = interp.get_attr(&signal_mod, "SIGINT")?;
    let installed = method(interp, &signal_mod, "getsignal", &[sigint])?;
    let default_handler = interp.get_attr(self_val, "default_handler")?;
    if !installed.is_identical_to(self_val) {
        call(
            interp,
            default_handler.clone(),
            &[signum.clone(), frame.clone()],
        )?;
    }
    let called = interp.get_attr(self_val, "called")?;
    if truthy(interp, &called)? {
        call(interp, default_handler, &[signum, frame])?;
    }
    setattr_val(interp, self_val, "called", Value::bool_(true))?;
    let results_dict = with_state(|s| s.registered_results.clone())?;
    let keys_iter = method(interp, &results_dict, "keys", &[])?;
    let keys = interp.collect_iterable(&keys_iter)?;
    for res in keys {
        let _ = method(interp, &res, "stop", &[])?;
    }
    Ok(Value::none())
}

/// `unittest.signals.registerResult(result)`.
pub(super) fn register_result(interp: &mut Interpreter, result: Value) -> Result<Value> {
    let results_dict = with_state(|s| s.registered_results.clone())?;
    method(
        interp,
        &results_dict,
        "__setitem__",
        &[result, Value::int(1)],
    )?;
    Ok(Value::none())
}

/// `unittest.signals.removeResult(result)`.
pub(super) fn remove_result(interp: &mut Interpreter, result: Value) -> Result<Value> {
    let results_dict = with_state(|s| s.registered_results.clone())?;
    let popped = method(interp, &results_dict, "pop", &[result, Value::none()])?;
    Ok(Value::bool_(truthy(interp, &popped)?))
}

/// `unittest.signals.installHandler()`.
pub(super) fn install_handler(interp: &mut Interpreter) -> Result<Value> {
    let already = with_state(|s| s.interrupt_handler.is_some())?;
    if !already {
        let signal_mod = interp.load_module("signal")?;
        let sigint = interp.get_attr(&signal_mod, "SIGINT")?;
        let default_handler = method(
            interp,
            &signal_mod,
            "getsignal",
            std::slice::from_ref(&sigint),
        )?;
        let handler_cls = with_state(|s| Value::py_class(Rc::clone(&s.interrupt_handler_cls)))?;
        let handler = call(interp, handler_cls, &[default_handler])?;
        with_state_mut(|s| {
            s.interrupt_handler = Some(handler.clone());
        })?;
        let _ = method(interp, &signal_mod, "signal", &[sigint, handler])?;
    }
    Ok(Value::none())
}

/// `unittest.signals.removeHandler(method=None)`.
pub(super) fn remove_handler(interp: &mut Interpreter, method_arg: Option<Value>) -> Result<Value> {
    if let Some(m) = method_arg
        && !m.is_none()
    {
        let wrapper_cls = with_state(|s| Rc::clone(&s.remove_handler_wrapper_cls))?;
        let wrapper = make_bare_instance(&wrapper_cls);
        setattr_val(interp, &wrapper, "_method", m.clone())?;
        update_wrapper_attrs(interp, &wrapper, &m)?;
        return Ok(wrapper);
    }
    let handler_opt = with_state(|s| s.interrupt_handler.clone())?;
    if let Some(handler) = handler_opt {
        let signal_mod = interp.load_module("signal")?;
        let sigint = interp.get_attr(&signal_mod, "SIGINT")?;
        let orig = interp.get_attr(&handler, "original_handler")?;
        let _ = method(interp, &signal_mod, "signal", &[sigint, orig])?;
    }
    Ok(Value::none())
}

/// `_RemoveHandlerWrapper.__call__(self, *args, **kwargs)`.
pub(super) fn remove_handler_wrapper_call(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = args
        .first()
        .map(|a| a.value.clone())
        .ok_or_else(|| type_error("missing self"))?;
    let wrapped = interp.get_attr(&self_val, "_method")?;
    let signal_mod = interp.load_module("signal")?;
    let sigint = interp.get_attr(&signal_mod, "SIGINT")?;
    let initial = method(
        interp,
        &signal_mod,
        "getsignal",
        std::slice::from_ref(&sigint),
    )?;
    remove_handler(interp, None)?;
    let call_res = interp.call_function_expanded(wrapped, &args[1..]);
    let restore_res = method(interp, &signal_mod, "signal", &[sigint, initial]);
    match call_res {
        Ok(val) => {
            restore_res?;
            Ok(val)
        }
        Err(err) => {
            let _ = restore_res;
            Err(err)
        }
    }
}

/// `_RemoveHandlerWrapper.__get__(self, obj, objtype=None)`.
pub(super) fn remove_handler_wrapper_get(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: &Value,
) -> Result<Value> {
    descriptor_get_method(interp, self_val, obj)
}
