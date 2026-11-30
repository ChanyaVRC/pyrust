//! CPython 3.12.3 `typing.ForwardRef`: a string annotation compiled once and
//! evaluated against the namespaces `get_type_hints` supplies.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyKey, PySet, Value};

use super::args::{self, bind};
use super::generation::{self, NativeClass};
use super::support::{call, call_builtin, call_method, own_attr, repr_of, try_except, type_error};

fn attr(this: &Value, name: &str) -> Value {
    own_attr(this, name).unwrap_or_else(Value::none)
}

/// `ForwardRef.__init__(self, arg, is_argument=True, module=None, *,
/// is_class=False)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FORWARD_REF_INIT, args)?;
    let this = bound.or_none(0);
    let arg = bound.or_none(1);
    let is_argument = bound.or(2, || Value::bool_(true));
    let module = bound.or_none(3);
    let is_class = bound.or(4, || Value::bool_(false));
    let Some(text) = arg.as_str().map(str::to_owned) else {
        let rendered = repr_of(interp, &arg)?;
        return Err(type_error(format!(
            "Forward reference must be a string -- got {rendered}"
        )));
    };
    // `def f(*args: *Ts)` gives `arg = '*Ts'`, which is not an expression on
    // its own, so the unpacking is done manually.
    let to_compile = if text.starts_with('*') {
        format!("({text},)[0]")
    } else {
        text.clone()
    };
    let compiled = try_except(interp, "SyntaxError", |interp| {
        call_builtin(
            interp,
            "compile",
            &[
                Value::string(to_compile),
                Value::string("<string>"),
                Value::string("eval"),
            ],
        )
    })?;
    let code = match compiled {
        Ok(code) => code,
        Err(_) => {
            let rendered = repr_of(interp, &arg)?;
            return Err(crate::error::PyError::named(
                "SyntaxError",
                format!("Forward reference must be an expression -- got {rendered}"),
            ));
        }
    };
    interp.assign_attr(this.clone(), "__forward_arg__", arg)?;
    interp.assign_attr(this.clone(), "__forward_code__", code)?;
    interp.assign_attr(this.clone(), "__forward_evaluated__", Value::bool_(false))?;
    interp.assign_attr(this.clone(), "__forward_value__", Value::none())?;
    interp.assign_attr(this.clone(), "__forward_is_argument__", is_argument)?;
    interp.assign_attr(this.clone(), "__forward_is_class__", is_class)?;
    interp.assign_attr(this, "__forward_module__", module)?;
    Ok(Value::none())
}

/// `ForwardRef._evaluate(self, globalns, localns, recursive_guard)`.
pub(super) fn evaluate_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::FORWARD_REF_EVALUATE, args)?;
    let this = bound.or_none(0);
    let globalns = bound.or_none(1);
    let localns = bound.or_none(2);
    let guard = bound.or_none(3);
    evaluate(interp, &this, globalns, localns, guard)
}

/// The body of `ForwardRef._evaluate`.
pub(super) fn evaluate(
    interp: &mut Interpreter,
    this: &Value,
    globalns: Value,
    localns: Value,
    recursive_guard: Value,
) -> Result<Value> {
    let arg = attr(this, "__forward_arg__");
    let guarded = call_method(
        interp,
        &recursive_guard,
        "__contains__",
        std::slice::from_ref(&arg),
    )?;
    if interp.truthy_value(&guarded)? {
        return Ok(this.clone());
    }
    let evaluated = interp.truthy_value(&attr(this, "__forward_evaluated__"))?;
    if !evaluated || !localns.is_identical_to(&globalns) {
        let (mut globalns, localns) = match (globalns.is_none(), localns.is_none()) {
            (true, true) => {
                let ns = super::support::new_dict();
                (ns.clone(), ns)
            }
            (true, false) => (localns.clone(), localns),
            (false, true) => (globalns.clone(), globalns),
            (false, false) => (globalns, localns),
        };
        let module = attr(this, "__forward_module__");
        if !module.is_none() {
            let sys = interp.load_module("sys")?;
            let modules = interp.get_attr(&sys, "modules")?;
            let found = call_method(interp, &modules, "get", &[module, Value::none()])?;
            if let Some(dict) = super::support::getattr_opt(interp, &found, "__dict__")? {
                globalns = dict;
            }
        }
        let code = attr(this, "__forward_code__");
        let value = call_builtin(interp, "eval", &[code, globalns.clone(), localns.clone()])?;
        let is_argument = interp.truthy_value(&attr(this, "__forward_is_argument__"))?;
        let is_class = interp.truthy_value(&attr(this, "__forward_is_class__"))?;
        let type_ = super::special_aliases::type_check_with(
            interp,
            value,
            "Forward references must evaluate to types.",
            is_argument,
            &Value::none(),
            is_class,
        )?;
        let mut own = PySet::default();
        own.insert(PyKey::str_from(arg.as_str().unwrap_or_default()));
        let guard = interp.eval_binary(recursive_guard, BinaryOp::BitOr, Value::set(own))?;
        let resolved = super::hints::eval_type(interp, type_, &globalns, &localns, &guard)?;
        interp.assign_attr(this.clone(), "__forward_value__", resolved)?;
        interp.assign_attr(this.clone(), "__forward_evaluated__", Value::bool_(true))?;
    }
    Ok(attr(this, "__forward_value__"))
}

/// `isinstance(value, ForwardRef)` for any live import.
pub(super) fn is_forward_ref(value: &Value) -> bool {
    generation::is_native_instance(NativeClass::ForwardRef, value)
}

pub(super) fn eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let other = args
        .get(1)
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    if !is_forward_ref(&other) {
        return Ok(Value::not_implemented());
    }
    let both_evaluated = interp.truthy_value(&attr(&this, "__forward_evaluated__"))?
        && interp.truthy_value(&attr(&other, "__forward_evaluated__"))?;
    let same_arg = interp.values_user_eq(
        &attr(&this, "__forward_arg__"),
        &attr(&other, "__forward_arg__"),
    )?;
    if !same_arg {
        return Ok(Value::bool_(false));
    }
    let second = if both_evaluated {
        "__forward_value__"
    } else {
        "__forward_module__"
    };
    let equal = interp.values_user_eq(&attr(&this, second), &attr(&other, second))?;
    Ok(Value::bool_(equal))
}

pub(super) fn hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let key = Value::tuple(vec![
        attr(&this, "__forward_arg__"),
        attr(&this, "__forward_module__"),
    ]);
    Ok(Value::int(crate::interpreter::hash_value_with_interp(
        interp, &key,
    )?))
}

pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let arg = repr_of(interp, &attr(&this, "__forward_arg__"))?;
    let module = attr(&this, "__forward_module__");
    let module_repr = if module.is_none() {
        String::new()
    } else {
        format!(", module={}", repr_of(interp, &module)?)
    };
    Ok(Value::string(format!("ForwardRef({arg}{module_repr})")))
}

/// `ForwardRef(arg)` through the module global.
pub(super) fn make(interp: &mut Interpreter, arg: Value, kw: &[(&str, Value)]) -> Result<Value> {
    let class = super::support::global("ForwardRef")?;
    if kw.is_empty() {
        call(interp, class, &[arg])
    } else {
        super::support::call_kw(interp, class, &[arg], kw)
    }
}
