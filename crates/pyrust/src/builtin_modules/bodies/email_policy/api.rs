//! The methods of `EmailPolicy` (`Lib/email/policy.py`).
//!
//! As in the source, the module-level names the code reads (`linesep_splitter`,
//! `HeaderRegistry`, `_has_surrogates`, `sys`) are read from the module
//! namespace at call time, so patched globals behave as in CPython.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::ast::BinaryOp;
use crate::builtin_modules::email_parseaddr::support::{binop, getitem, join_value, length, test};
use crate::builtin_modules::email_policy::support::{
    call, call_kw, hasattr, is_str, method, object_setattr, s, truthy, tuple, value_error,
};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyModule, Value};

// Per-interpreter state (`gil_local!`):
// (a) Why: native functions have no globals of their own.  The source reads
//     `linesep_splitter`, `HeaderRegistry`, `_has_surrogates` and `sys`
//     through its module namespace at call time.
// (b) Each interpreter (GIL context) has its own slot.  A re-import replaces
//     the slot: the newest module generation is the one whose globals are
//     used.  The slot holds the module only, no user data.
pyrust_core::gil_local! {
    static MODULE: RefCell<Option<Rc<RefCell<PyModule>>>> = const { RefCell::new(None) };
}

/// Remember the module whose globals the methods read.
pub(super) fn install(module: &Rc<RefCell<PyModule>>) {
    MODULE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(module)));
}

/// A global of the `email.policy` module, read when the source reads it.
fn global(name: &str) -> Result<Value> {
    let module = MODULE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("email.policy: module is not initialised".into()))?;
    let value = module.borrow().get_attr_value(name);
    value.ok_or_else(|| PyError::named("NameError", format!("name '{name}' is not defined")))
}

/// `self.<name>`.
fn attr(interp: &mut Interpreter, this: &Value, name: &str) -> Result<Value> {
    interp.get_attr(this, name)
}

/// `EmailPolicy.__init__(self, **kw)`.
pub(crate) fn init(
    interp: &mut Interpreter,
    this: &Value,
    kw: &IndexMap<String, Value>,
) -> Result<Value> {
    // Ensure that each new instance gets a unique header factory (as opposed
    // to clones, which share the factory).
    if !kw.contains_key("header_factory") {
        let registry = global("HeaderRegistry")?;
        let factory = call(interp, registry, &[])?;
        object_setattr(interp, this, "header_factory", factory)?;
    }
    crate::builtin_modules::email_policybase::api::policy_init(interp, this, kw)
}

/// `EmailPolicy.header_max_count(self, name)`.
pub(crate) fn header_max_count(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
) -> Result<Value> {
    let factory = attr(interp, this, "header_factory")?;
    let header_class = getitem(interp, &factory, name)?;
    interp.get_attr(&header_class, "max_count")
}

/// `hasattr(value, 'name')`.
fn has_name(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    hasattr(interp, value, "name")
}

/// `EmailPolicy.header_store_parse(self, name, value)`.
pub(crate) fn header_store_parse(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
    value: &Value,
) -> Result<Value> {
    if has_name(interp, value)? {
        let value_name = interp.get_attr(value, "name")?;
        let value_name = method(interp, &value_name, "lower", &[])?;
        let name_lower = method(interp, name, "lower", &[])?;
        if test(interp, &value_name, BinaryOp::Eq, &name_lower)? {
            return Ok(tuple(vec![name.clone(), value.clone()]));
        }
    }
    if is_str(value) {
        let lines = method(interp, value, "splitlines", &[])?;
        if length(interp, &lines)? > 1 {
            // XXX this error message isn't quite right when we use splitlines
            // (see issue 22233), but I'm not sure what should happen here.
            return Err(value_error(
                "Header values may not contain linefeed or carriage return characters",
            ));
        }
    }
    let factory = attr(interp, this, "header_factory")?;
    let header = call(interp, factory, &[name.clone(), value.clone()])?;
    Ok(tuple(vec![name.clone(), header]))
}

/// `EmailPolicy.header_fetch_parse(self, name, value)`.
pub(crate) fn header_fetch_parse(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
    value: &Value,
) -> Result<Value> {
    if has_name(interp, value)? {
        return Ok(value.clone());
    }
    // We can't use splitlines here because it splits on more than \r and \n.
    let splitter = global("linesep_splitter")?;
    let parts = method(interp, &splitter, "split", std::slice::from_ref(value))?;
    let joined = join_value(interp, "", &parts)?;
    let factory = attr(interp, this, "header_factory")?;
    call(interp, factory, &[name.clone(), joined])
}

/// `EmailPolicy.fold(self, name, value)`.
pub(crate) fn fold(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
    value: &Value,
) -> Result<Value> {
    let fold = attr(interp, this, "_fold")?;
    call_kw(
        interp,
        fold,
        &[name.clone(), value.clone()],
        &[("refold_binary", Value::bool_(true))],
    )
}

/// `EmailPolicy.fold_binary(self, name, value)`.
pub(crate) fn fold_binary(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
    value: &Value,
) -> Result<Value> {
    let cte_type = attr(interp, this, "cte_type")?;
    let refold_binary = test(interp, &cte_type, BinaryOp::Eq, &s("7bit"))?;
    let fold = attr(interp, this, "_fold")?;
    let folded = call_kw(
        interp,
        fold,
        &[name.clone(), value.clone()],
        &[("refold_binary", Value::bool_(refold_binary))],
    )?;
    let utf8 = attr(interp, this, "utf8")?;
    let charset = if truthy(interp, &utf8)? {
        "utf8"
    } else {
        "ascii"
    };
    method(
        interp,
        &folded,
        "encode",
        &[s(charset), s("surrogateescape")],
    )
}

/// `_has_surrogates(value)`.
fn has_surrogates(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let function = global("_has_surrogates")?;
    let result = call(interp, function, std::slice::from_ref(value))?;
    truthy(interp, &result)
}

/// `EmailPolicy._fold(self, name, value, refold_binary=False)`.
pub(crate) fn fold_impl(
    interp: &mut Interpreter,
    this: &Value,
    name: &Value,
    value: &Value,
    refold_binary: bool,
) -> Result<Value> {
    if has_name(interp, value)? {
        let fold = interp.get_attr(value, "fold")?;
        return call_kw(interp, fold, &[], &[("policy", this.clone())]);
    }
    let max_line_length = attr(interp, this, "max_line_length")?;
    let maxlen = if truthy(interp, &max_line_length)? {
        max_line_length
    } else {
        let sys = global("sys")?;
        interp.get_attr(&sys, "maxsize")?
    };
    let lines = method(interp, value, "splitlines", &[])?;
    let refold_source = attr(interp, this, "refold_source")?;
    let mut refold = test(interp, &refold_source, BinaryOp::Eq, &s("all"))?;
    if !refold && test(interp, &refold_source, BinaryOp::Eq, &s("long"))? {
        // (lines and len(lines[0])+len(name)+2 > maxlen
        //  or any(len(x) > maxlen for x in lines[1:]))
        let line_count = length(interp, &lines)?;
        if line_count > 0 {
            let first = getitem(interp, &lines, &Value::int(0))?;
            let total = length(interp, &first)? + length(interp, name)? + 2;
            refold = test(interp, &Value::int(total), BinaryOp::Gt, &maxlen)?;
        }
        if !refold {
            for line in interp.collect_iterable(&lines)?.into_iter().skip(1) {
                let size = Value::int(length(interp, &line)?);
                if test(interp, &size, BinaryOp::Gt, &maxlen)? {
                    refold = true;
                    break;
                }
            }
        }
    }
    if !refold {
        let utf8 = attr(interp, this, "utf8")?;
        if !truthy(interp, &utf8)? {
            let ascii = method(interp, value, "isascii", &[])?;
            refold = !truthy(interp, &ascii)?;
        } else if refold_binary {
            refold = has_surrogates(interp, value)?;
        }
    }
    if refold {
        let joined = join_value(interp, "", &lines)?;
        let factory = attr(interp, this, "header_factory")?;
        let header = call(interp, factory, &[name.clone(), joined])?;
        let fold = interp.get_attr(&header, "fold")?;
        return call_kw(interp, fold, &[], &[("policy", this.clone())]);
    }
    let linesep = attr(interp, this, "linesep")?;
    let body = method(interp, &linesep, "join", std::slice::from_ref(&lines))?;
    let head = binop(interp, name, BinaryOp::Add, &s(": "))?;
    let head = binop(interp, &head, BinaryOp::Add, &body)?;
    binop(interp, &head, BinaryOp::Add, &linesep)
}
