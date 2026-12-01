//! The `__init__`s, `IncompleteRead.__repr__` / `__str__` of the
//! `http.client` exception classes.
//!
//! As in the source, the subclasses that define `__init__` set `self.args`
//! themselves (`LineTooLong` goes through `HTTPException.__init__`, and
//! `RemoteDisconnected` runs `BadStatusLine.__init__` then
//! `ConnectionResetError.__init__`).

use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_star_kw};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{attr, call, global, is_none, len_of, repr_of, set_attr, truthy, type_name};

const UNKNOWN_PROTOCOL_INIT: Sig = sig("UnknownProtocol.__init__", &["self", "version"], 0);
const INCOMPLETE_READ_INIT: Sig = sig(
    "IncompleteRead.__init__",
    &["self", "partial", "expected"],
    1,
);
const INCOMPLETE_READ_REPR: Sig = sig("IncompleteRead.__repr__", &["self"], 0);
const BAD_STATUS_LINE_INIT: Sig = sig("BadStatusLine.__init__", &["self", "line"], 0);
const LINE_TOO_LONG_INIT: Sig = sig("LineTooLong.__init__", &["self", "line_type"], 0);
const REMOTE_DISCONNECTED_INIT: Sig = sig_star_kw("RemoteDisconnected.__init__", &["self"], 0);

/// `UnknownProtocol.__init__(self, version)`.
pub(super) fn unknown_protocol_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&UNKNOWN_PROTOCOL_INIT, args)?;
    let this = b.req(0);
    let version = b.req(1);
    set_attr(interp, &this, "args", Value::tuple(vec![version.clone()]))?;
    set_attr(interp, &this, "version", version)?;
    Ok(Value::none())
}

/// `IncompleteRead.__init__(self, partial, expected=None)`.
pub(super) fn incomplete_read_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&INCOMPLETE_READ_INIT, args)?;
    let this = b.req(0);
    let partial = b.req(1);
    let expected = b.or_none(2);
    set_attr(interp, &this, "args", Value::tuple(vec![partial.clone()]))?;
    set_attr(interp, &this, "partial", partial)?;
    set_attr(interp, &this, "expected", expected)?;
    Ok(Value::none())
}

/// `'%i' % value`.
fn percent_i(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let formatted = interp.eval_binary(
        Value::string("%i"),
        crate::ast::BinaryOp::Mod,
        value.clone(),
    )?;
    Ok(formatted.as_str().unwrap_or_default().to_string())
}

/// `IncompleteRead.__repr__(self)`.
pub(super) fn incomplete_read_repr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&INCOMPLETE_READ_REPR, args)?.req(0);
    let expected = attr(interp, &this, "expected")?;
    let tail = if is_none(&expected) {
        String::new()
    } else {
        format!(", {} more expected", percent_i(interp, &expected)?)
    };
    let class = attr(interp, &this, "__class__")?;
    let name = attr(interp, &class, "__name__")?;
    let name = name
        .as_str()
        .map_or_else(|| type_name(&this), str::to_string);
    let partial = attr(interp, &this, "partial")?;
    let read = len_of(interp, &partial)?;
    Ok(Value::string(format!("{name}({read} bytes read{tail})")))
}

/// `IncompleteRead.__str__ = object.__str__`: `repr(self)`.
pub(super) fn incomplete_read_str(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&INCOMPLETE_READ_REPR, args)?.req(0);
    Ok(Value::string(repr_of(interp, &this)?))
}

/// `BadStatusLine.__init__(self, line)`.
fn bad_status_line_init_impl(interp: &mut Interpreter, this: &Value, line: Value) -> Result<()> {
    let line = if truthy(interp, &line)? {
        line
    } else {
        Value::string(repr_of(interp, &line)?)
    };
    set_attr(interp, this, "args", Value::tuple(vec![line.clone()]))?;
    set_attr(interp, this, "line", line)
}

pub(super) fn bad_status_line_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&BAD_STATUS_LINE_INIT, args)?;
    let this = b.req(0);
    let line = b.req(1);
    bad_status_line_init_impl(interp, &this, line)?;
    Ok(Value::none())
}

/// `LineTooLong.__init__(self, line_type)`:
/// `HTTPException.__init__(self, "got more than %d bytes when reading %s" %
/// (_MAXLINE, line_type))`.
pub(super) fn line_too_long_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&LINE_TOO_LONG_INIT, args)?;
    let this = b.req(0);
    let line_type = b.req(1);
    let maxline = global("_MAXLINE")?;
    let message = interp.eval_binary(
        Value::string("got more than %d bytes when reading %s"),
        crate::ast::BinaryOp::Mod,
        Value::tuple(vec![maxline, line_type]),
    )?;
    let base = global("HTTPException")?;
    let init = attr(interp, &base, "__init__")?;
    call(interp, init, &[this, message])?;
    Ok(Value::none())
}

/// `RemoteDisconnected.__init__(self, *pos, **kw)`.
pub(super) fn remote_disconnected_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&REMOTE_DISCONNECTED_INIT, args)?;
    let this = b.req(0);
    // BadStatusLine.__init__(self, "")
    let bad_status_line = global("BadStatusLine")?;
    let init = attr(interp, &bad_status_line, "__init__")?;
    call(interp, init, &[this.clone(), Value::string("")])?;
    // ConnectionResetError.__init__(self, *pos, **kw)
    let builtins = interp.load_module("builtins")?;
    let reset = attr(interp, &builtins, "ConnectionResetError")?;
    let init = attr(interp, &reset, "__init__")?;
    let mut call_args = vec![ExpandedCallArg {
        name: None,
        value: this,
    }];
    call_args.extend(
        b.var_pos
            .drain(..)
            .map(|value| ExpandedCallArg { name: None, value }),
    );
    call_args.extend(b.var_kw.drain(..).map(|(name, value)| ExpandedCallArg {
        name: Some(name),
        value,
    }));
    interp.call_function_expanded(init, &call_args)?;
    Ok(Value::none())
}
