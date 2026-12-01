//! The `io.IOBase` / `io.BufferedIOBase` defaults `_SocketWriter` inherits in
//! CPython (`closed`, `close()`, `flush()`, `readable()`, `seekable()`,
//! `isatty()`, the context-manager protocol, `writelines()` and the
//! `UnsupportedOperation` raisers of the read / seek side).
//!
//! pyrust's `io.IOBase` is an empty class, so the defaults live on
//! `_SocketWriter` itself.  The state is CPython's: closing sets the
//! instance attribute `__IOBase_closed`.

use crate::builtin_modules::bz2::support::{
    getattr_opt, io_closed_error, method, truthy, unsupported,
};
use crate::builtin_modules::threading::args::{Sig, bind, sig};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

const CLOSED_ATTR: &str = "__IOBase_closed";

const CLOSE: Sig = sig("IOBase.close", &["self"], 0);
const FLUSH: Sig = sig("IOBase.flush", &["self"], 0);
const FALSE: Sig = sig("IOBase.readable", &["self"], 0);
const ENTER: Sig = sig("IOBase.__enter__", &["self"], 0);
const EXIT: Sig =
    crate::builtin_modules::threading::args::sig_star("IOBase.__exit__", &["self"], 0);
const WRITELINES: Sig = sig("IOBase.writelines", &["self", "lines"], 0);

/// `self.closed`.
pub(super) fn closed_getter(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    Ok(Value::bool_(
        getattr_opt(interp, this, CLOSED_ATTR)?.is_some(),
    ))
}

fn check_closed(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let closed = interp.get_attr(this, "closed")?;
    if truthy(interp, &closed)? {
        return Err(io_closed_error());
    }
    Ok(())
}

pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&CLOSE, args)?.req(0);
    if getattr_opt(interp, &this, CLOSED_ATTR)?.is_some() {
        return Ok(Value::none());
    }
    let flushed = method(interp, &this, "flush", &[]);
    interp.assign_attr(this, CLOSED_ATTR, Value::bool_(true))?;
    flushed.map(|_| Value::none())
}

pub(super) fn flush(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&FLUSH, args)?.req(0);
    check_closed(interp, &this)?;
    Ok(Value::none())
}

/// `readable()`, `seekable()` and `isatty()`: `False`.
pub(super) fn always_false(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&FALSE, args)?;
    Ok(Value::bool_(false))
}

pub(super) fn enter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&ENTER, args)?.req(0);
    check_closed(interp, &this)?;
    Ok(this)
}

pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&EXIT, args)?.req(0);
    method(interp, &this, "close", &[])
}

pub(super) fn writelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&WRITELINES, args)?;
    let this = b.req(0);
    let lines = b.req(1);
    check_closed(interp, &this)?;
    for line in interp.collect_iterable(&lines)? {
        method(interp, &this, "write", &[line])?;
    }
    Ok(Value::none())
}

/// `raise io.UnsupportedOperation(name)` (`read`, `seek`, ...).
pub(super) fn unsupported_op(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    name: &'static str,
) -> Result<Value> {
    let _ = args;
    Err(unsupported(interp, name))
}
