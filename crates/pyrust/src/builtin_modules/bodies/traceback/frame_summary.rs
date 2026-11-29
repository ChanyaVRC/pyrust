//! `FrameSummary`: one frame of a traceback, with the source's lazily looked
//! up `line` and its tuple compatibility (`filename, lineno, name, line`).
//!
//! The class has `__slots__`; every attribute is read and written through
//! the instance (so subclasses and the source's late `linecache` binding
//! behave as in CPython).

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, make_iterator};
use crate::value::{PyDict, Value};

use super::args::{FS_EQ, FS_GETITEM, FS_INIT, FS_ITER, FS_LEN, FS_REPR, bind};
use super::support::{
    PyIter, SafeFunc, Strip, binop, call, call_method, format_field, getitem, global, global_attr,
    isinstance, isinstance_builtin, safe_string, set_attr, strip, truthy, unpack,
};

/// `FrameSummary.__init__(self, filename, lineno, name, *, lookup_line=True,
/// locals=None, line=None, end_lineno=None, colno=None, end_colno=None)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FS_INIT, args)?;
    let this = bound.or_none(0);
    let filename = bound.or_none(1);
    let lineno = bound.or_none(2);
    let name = bound.or_none(3);
    let lookup_line = bound.or_true(4);
    let locals = bound.or_none(5);
    let line = bound.or_none(6);
    let end_lineno = bound.or_none(7);
    let colno = bound.or_none(8);
    let end_colno = bound.or_none(9);
    set_attr(interp, &this, "filename", filename)?;
    set_attr(interp, &this, "lineno", lineno)?;
    set_attr(interp, &this, "name", name)?;
    set_attr(interp, &this, "_line", line)?;
    if truthy(interp, &lookup_line)? {
        interp.get_attr(&this, "line")?;
    }
    let locals = if truthy(interp, &locals)? {
        local_reprs(interp, &locals)?
    } else {
        Value::none()
    };
    set_attr(interp, &this, "locals", locals)?;
    set_attr(interp, &this, "end_lineno", end_lineno)?;
    set_attr(interp, &this, "colno", colno)?;
    set_attr(interp, &this, "end_colno", end_colno)?;
    Ok(Value::none())
}

/// `{k: _safe_string(v, 'local', func=repr) for k, v in locals.items()}`.
fn local_reprs(interp: &mut Interpreter, locals: &Value) -> Result<Value> {
    let items = call_method(interp, locals, "items", &[])?;
    let iter = PyIter::new(interp, &items)?;
    let dict = Value::dict(PyDict::default());
    let what = Value::string("local");
    while let Some(item) = iter.next(interp)? {
        let pair = unpack(interp, &item, 2)?;
        let text = safe_string(interp, &pair[1], &what, &SafeFunc::Repr)?;
        interp.dict_set_value(&dict, pair[0].clone(), text)?;
    }
    Ok(dict)
}

/// `a == b` (the result object, not just its truth).
fn eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<Value> {
    binop(interp, a, BinaryOp::Eq, b)
}

/// `FrameSummary.__eq__(self, other)`.
pub(super) fn eq_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FS_EQ, args)?;
    let this = bound.or_none(0);
    let other = bound.or_none(1);
    let frame_summary = global("FrameSummary")?;
    if isinstance(interp, &other, &frame_summary)? {
        let mut result = Value::none();
        for field in ["filename", "lineno", "name", "locals"] {
            let mine = interp.get_attr(&this, field)?;
            let theirs = interp.get_attr(&other, field)?;
            result = eq(interp, &mine, &theirs)?;
            if field != "locals" && !truthy(interp, &result)? {
                return Ok(result);
            }
        }
        return Ok(result);
    }
    if isinstance_builtin(interp, &other, "tuple")? {
        let mine = as_tuple(interp, &this)?;
        return eq(interp, &mine, &other);
    }
    Ok(Value::not_implemented())
}

/// `(self.filename, self.lineno, self.name, self.line)` as items.
fn fields(interp: &mut Interpreter, this: &Value) -> Result<Vec<Value>> {
    let mut items = Vec::with_capacity(4);
    for field in ["filename", "lineno", "name", "line"] {
        items.push(interp.get_attr(this, field)?);
    }
    Ok(items)
}

fn as_tuple(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    Ok(Value::tuple(fields(interp, this)?))
}

/// `FrameSummary.__getitem__(self, pos)`.
pub(super) fn getitem_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FS_GETITEM, args)?;
    let this = bound.or_none(0);
    let pos = bound.or_none(1);
    let tuple = as_tuple(interp, &this)?;
    getitem(interp, &tuple, pos)
}

/// `FrameSummary.__iter__(self)`.
pub(super) fn iter_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FS_ITER, args)?;
    let this = bound.or_none(0);
    let list = Value::list(fields(interp, &this)?);
    make_iterator(interp, &list)
}

/// `FrameSummary.__repr__(self)`.
pub(super) fn repr_method(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FS_REPR, args)?;
    let this = bound.or_none(0);
    let filename = interp.get_attr(&this, "filename")?;
    let lineno = interp.get_attr(&this, "lineno")?;
    let name = interp.get_attr(&this, "name")?;
    let filename = format_field(interp, &filename)?;
    let lineno = format_field(interp, &lineno)?;
    let name = format_field(interp, &name)?;
    Ok(Value::string(format!(
        "<FrameSummary file {filename}, line {lineno} in {name}>"
    )))
}

/// `FrameSummary.__len__(self)`.
pub(super) fn len_method(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind(&FS_LEN, args)?;
    Ok(Value::int(4))
}

/// The `FrameSummary._original_line` property: the line as-is from the
/// source, without modifying whitespace.
pub(super) fn original_line(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    interp.get_attr(this, "line")?;
    interp.get_attr(this, "_line")
}

/// The `FrameSummary.line` property.
pub(super) fn line(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let cached = interp.get_attr(this, "_line")?;
    if cached.is_none() {
        let lineno = interp.get_attr(this, "lineno")?;
        if lineno.is_none() {
            return Ok(Value::none());
        }
        let getline = global_attr(interp, "linecache", "getline")?;
        let filename = interp.get_attr(this, "filename")?;
        let lineno = interp.get_attr(this, "lineno")?;
        let fetched = call(interp, getline, &[filename, lineno])?;
        set_attr(interp, this, "_line", fetched)?;
    }
    let text = interp.get_attr(this, "_line")?;
    strip(interp, &text, Strip::Both)
}
