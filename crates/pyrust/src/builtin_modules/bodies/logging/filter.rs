//! `Filter` and `Filterer`.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{attr_str, call, getattr_opt, global, isinstance, method, truthy};

// ---------------------------------------------------------------------------
// Filter
// ---------------------------------------------------------------------------

pub(super) fn filter_init(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
) -> Result<Value> {
    let len_val = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(&name),
    )?;
    interp.assign_attr(self_val.clone(), "name", name)?;
    interp.assign_attr(self_val.clone(), "nlen", len_val)?;
    Ok(Value::none())
}

pub(super) fn filter_filter(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let nlen_val = interp.get_attr(self_val, "nlen")?;
    let nlen = match nlen_val.kind() {
        crate::value::ValueKind::Int(n) => n as usize,
        _ => 0,
    };
    if nlen == 0 {
        return Ok(Value::bool_(true));
    }
    let self_name = attr_str(interp, self_val, "name")?;
    let rec_name = attr_str(interp, record, "name")?;
    if self_name == rec_name {
        return Ok(Value::bool_(true));
    }
    if !rec_name.starts_with(&self_name) {
        return Ok(Value::bool_(false));
    }
    Ok(Value::bool_(rec_name[self_name.len()..].starts_with('.')))
}

// ---------------------------------------------------------------------------
// Filterer
// ---------------------------------------------------------------------------

pub(super) fn filterer_init(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    interp.assign_attr(self_val.clone(), "filters", Value::list(Vec::new()))?;
    Ok(Value::none())
}

pub(super) fn filterer_add_filter(
    interp: &mut Interpreter,
    self_val: &Value,
    flt: Value,
) -> Result<Value> {
    let filters = interp.get_attr(self_val, "filters")?;
    let contains = interp.eval_binary(flt.clone(), BinaryOp::In, filters.clone())?;
    if !truthy(interp, &contains)? {
        method(interp, &filters, "append", &[flt])?;
    }
    Ok(Value::none())
}

pub(super) fn filterer_remove_filter(
    interp: &mut Interpreter,
    self_val: &Value,
    flt: Value,
) -> Result<Value> {
    let filters = interp.get_attr(self_val, "filters")?;
    let contains = interp.eval_binary(flt.clone(), BinaryOp::In, filters.clone())?;
    if truthy(interp, &contains)? {
        method(interp, &filters, "remove", &[flt])?;
    }
    Ok(Value::none())
}

pub(super) fn filterer_filter(
    interp: &mut Interpreter,
    self_val: &Value,
    record: Value,
) -> Result<Value> {
    let filters = interp.get_attr(self_val, "filters")?;
    let items = interp.collect_iterable(&filters)?;
    let log_record_cls = global("LogRecord")?;
    let mut rec = record;
    for f in items {
        let result = if let Some(filter_method) = getattr_opt(interp, &f, "filter")? {
            call(interp, filter_method, std::slice::from_ref(&rec))?
        } else {
            call(interp, f, std::slice::from_ref(&rec))?
        };
        if !truthy(interp, &result)? {
            return Ok(Value::bool_(false));
        }
        if isinstance(interp, &result, &log_record_cls)? {
            rec = result;
        }
    }
    Ok(rec)
}
