//! `PercentStyle`, `StrFormatStyle`, `StringTemplateStyle`, `Formatter`, and
//! `BufferingFormatter`.

use std::collections::HashSet;

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::support::{
    attr_str, call, call_expanded, call_kw, is_exception_match, method, method_expanded, mod_attr,
    repr_of, str_text, truthy, value_error, with_state,
};

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic()
}

fn is_ident_cont(ch: char) -> bool {
    is_ident_start(ch) || ch.is_ascii_digit()
}

fn style_values_dict(interp: &mut Interpreter, self_val: &Value, record: &Value) -> Result<Value> {
    let rec_dict = interp.get_attr(record, "__dict__")?;
    let rec_items = method(interp, &rec_dict, "items", &[])?;
    let values = call(interp, Value::builtin_function("dict"), &[rec_items])?;
    let defaults = interp.get_attr(self_val, "_defaults")?;
    if truthy(interp, &defaults)? {
        let merged = if super::support::hasattr(interp, &defaults, "items")? {
            let def_items = method(interp, &defaults, "items", &[])?;
            call(interp, Value::builtin_function("dict"), &[def_items])?
        } else {
            call(interp, Value::builtin_function("dict"), &[defaults])?
        };
        method(interp, &merged, "update", &[values])?;
        Ok(merged)
    } else {
        Ok(values)
    }
}

fn dict_to_kwargs(interp: &mut Interpreter, dict_val: &Value) -> Result<Vec<(String, Value)>> {
    let items = method(interp, dict_val, "items", &[])?;
    let pairs = interp.collect_iterable(&items)?;
    let mut kw = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let k = interp.eval_index(&pair, Value::int(0))?;
        let v = interp.eval_index(&pair, Value::int(1))?;
        kw.push((str_text(interp, &k)?, v));
    }
    Ok(kw)
}

// ---------------------------------------------------------------------------
// PercentStyle
// ---------------------------------------------------------------------------

pub(super) fn percent_style_init(
    interp: &mut Interpreter,
    self_val: &Value,
    fmt: Value,
    defaults: Value,
) -> Result<Value> {
    let final_fmt = if truthy(interp, &fmt)? {
        fmt
    } else {
        interp.get_attr(self_val, "default_format")?
    };
    interp.assign_attr(self_val.clone(), "_fmt", final_fmt)?;
    interp.assign_attr(self_val.clone(), "_defaults", defaults)?;
    Ok(Value::none())
}

pub(super) fn percent_style_uses_time(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let fmt = attr_str(interp, self_val, "_fmt")?;
    let search = attr_str(interp, self_val, "asctime_search")?;
    Ok(Value::bool_(fmt.contains(&search)))
}

pub(super) fn percent_style_validate(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let pattern = interp.get_attr(self_val, "validation_pattern")?;
    let fmt = interp.get_attr(self_val, "_fmt")?;
    let matched = method(interp, &pattern, "search", std::slice::from_ref(&fmt))?;
    if !truthy(interp, &matched)? {
        let fmt_s = str_text(interp, &fmt)?;
        let def_fmt = attr_str(interp, self_val, "default_format")?;
        let style_char = def_fmt.chars().next().unwrap_or('%');
        return Err(value_error(format!(
            "Invalid format '{fmt_s}' for '{style_char}' style"
        )));
    }
    Ok(Value::none())
}

pub(super) fn percent_style_format_inner(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let values = style_values_dict(interp, self_val, record)?;
    let fmt = interp.get_attr(self_val, "_fmt")?;
    if let ValueKind::Str(s) = fmt.kind() {
        let stripped = s.replace("%%", "");
        if !stripped.contains('%') {
            return Ok(Value::string(s.replace("%%", "%")));
        }
    }
    interp.eval_binary(fmt, BinaryOp::Mod, values)
}

pub(super) fn percent_style_format(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    match method(interp, self_val, "_format", std::slice::from_ref(record)) {
        Ok(v) => Ok(v),
        Err(err) if is_exception_match(interp, &err, "KeyError") => {
            let exc_val = interp.materialize_pyerror(err)?;
            let exc_str = str_text(interp, &exc_val)?;
            Err(value_error(format!(
                "Formatting field not found in record: {exc_str}"
            )))
        }
        Err(err) => Err(err),
    }
}

// ---------------------------------------------------------------------------
// StrFormatStyle
// ---------------------------------------------------------------------------

pub(super) fn str_format_style_format_inner(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let values = style_values_dict(interp, self_val, record)?;
    let kw = dict_to_kwargs(interp, &values)?;
    let fmt = interp.get_attr(self_val, "_fmt")?;
    method_expanded(interp, &fmt, "format", &[], &kw)
}

pub(super) fn str_format_style_validate(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let fmt = interp.get_attr(self_val, "_fmt")?;
    let field_spec = interp.get_attr(self_val, "field_spec")?;
    let fmt_spec = interp.get_attr(self_val, "fmt_spec")?;
    let string_mod = interp.load_module("string")?;
    let str_formatter_cls = interp.get_attr(&string_mod, "Formatter")?;
    let str_formatter = call(interp, str_formatter_cls, &[])?;

    let mut fields: HashSet<String> = HashSet::new();
    let parse_res = (|| -> Result<()> {
        let parsed = method(interp, &str_formatter, "parse", std::slice::from_ref(&fmt))?;
        let tuples = interp.collect_iterable(&parsed)?;
        for tup in tuples {
            let fieldname = interp.eval_index(&tup, Value::int(1))?;
            let spec = interp.eval_index(&tup, Value::int(2))?;
            let conversion = interp.eval_index(&tup, Value::int(3))?;

            if truthy(interp, &fieldname)? {
                let m = method(
                    interp,
                    &field_spec,
                    "match",
                    std::slice::from_ref(&fieldname),
                )?;
                if !truthy(interp, &m)? {
                    let r = repr_of(interp, &fieldname)?;
                    return Err(value_error(format!("invalid field name/expression: {r}")));
                }
                fields.insert(str_text(interp, &fieldname)?);
            }
            if truthy(interp, &conversion)? {
                let conv_s = str_text(interp, &conversion)?;
                if !matches!(conv_s.as_str(), "r" | "s" | "a") {
                    let r = repr_of(interp, &conversion)?;
                    return Err(value_error(format!("invalid conversion: {r}")));
                }
            }
            if truthy(interp, &spec)? {
                let m = method(interp, &fmt_spec, "match", std::slice::from_ref(&spec))?;
                if !truthy(interp, &m)? {
                    let r = repr_of(interp, &spec)?;
                    return Err(value_error(format!("bad specifier: {r}")));
                }
            }
        }
        Ok(())
    })();

    if let Err(err) = parse_res {
        if is_exception_match(interp, &err, "ValueError") {
            let exc_val = interp.materialize_pyerror(err)?;
            let exc_str = str_text(interp, &exc_val)?;
            return Err(value_error(format!("invalid format: {exc_str}")));
        }
        return Err(err);
    }

    if fields.is_empty() {
        return Err(value_error("invalid format: no fields"));
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// StringTemplateStyle
// ---------------------------------------------------------------------------

pub(super) fn string_template_style_init(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let mut pos = Vec::with_capacity(args.len() + 1);
    pos.push(self_val.clone());
    pos.extend(args.iter().cloned());
    let base_cls = super::support::global("PercentStyle")?;
    let base_init = interp.get_attr(&base_cls, "__init__")?;
    call_expanded(interp, base_init, &pos, kwargs)?;

    let fmt = interp.get_attr(self_val, "_fmt")?;
    let string_mod = interp.load_module("string")?;
    let tpl_cls = interp.get_attr(&string_mod, "Template")?;
    let tpl = call(interp, tpl_cls, &[fmt])?;
    interp.assign_attr(self_val.clone(), "_tpl", tpl)?;
    Ok(Value::none())
}

pub(super) fn string_template_style_uses_time(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let fmt = attr_str(interp, self_val, "_fmt")?;
    let search = attr_str(interp, self_val, "asctime_search")?;
    Ok(Value::bool_(
        fmt.contains("$asctime") || fmt.contains(&search),
    ))
}

pub(super) fn string_template_style_validate(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let fmt = attr_str(interp, self_val, "_fmt")?;
    let chars: Vec<char> = fmt.chars().collect();
    let n = chars.len();
    let mut fields: HashSet<String> = HashSet::new();
    let mut i = 0usize;
    while i < n {
        if chars[i] != '$' {
            i += 1;
            continue;
        }
        let j = i + 1;
        if j >= n {
            return Err(value_error("invalid format: bare '$' not allowed"));
        }
        let nxt = chars[j];
        if nxt == '$' {
            i = j + 1;
            continue;
        }
        if nxt == '{' {
            let mut k = j + 1;
            if k < n && is_ident_start(chars[k]) {
                k += 1;
                while k < n && is_ident_cont(chars[k]) {
                    k += 1;
                }
                if k < n && chars[k] == '}' {
                    let field: String = chars[j + 1..k].iter().collect();
                    fields.insert(field);
                    i = k + 1;
                    continue;
                }
            }
            return Err(value_error("invalid format: bare '$' not allowed"));
        }
        if is_ident_start(nxt) {
            let mut k = j + 1;
            while k < n && is_ident_cont(chars[k]) {
                k += 1;
            }
            let field: String = chars[j..k].iter().collect();
            fields.insert(field);
            i = k;
            continue;
        }
        return Err(value_error("invalid format: bare '$' not allowed"));
    }
    if fields.is_empty() {
        return Err(value_error("invalid format: no fields"));
    }
    Ok(Value::none())
}

pub(super) fn string_template_style_format_inner(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let values = style_values_dict(interp, self_val, record)?;
    let kw = dict_to_kwargs(interp, &values)?;
    let tpl = interp.get_attr(self_val, "_tpl")?;
    method_expanded(interp, &tpl, "substitute", &[], &kw)
}

// ---------------------------------------------------------------------------
// Formatter
// ---------------------------------------------------------------------------

pub(super) fn styles_dict() -> Result<Value> {
    match mod_attr("_STYLES")? {
        Some(v) => Ok(v),
        None => with_state(|s| s.styles.clone()),
    }
}

pub(super) fn styles_keys_csv(interp: &mut Interpreter, styles: &Value) -> Result<String> {
    let keys = method(interp, styles, "keys", &[])?;
    let list = interp.collect_iterable(&keys)?;
    let mut parts = Vec::with_capacity(list.len());
    for k in list {
        parts.push(str_text(interp, &k)?);
    }
    Ok(parts.join(","))
}

pub(super) fn formatter_init(
    interp: &mut Interpreter,
    self_val: &Value,
    fmt: Value,
    datefmt: Value,
    style: Value,
    validate: bool,
    defaults: Value,
) -> Result<Value> {
    let styles = styles_dict()?;
    let contains = interp.eval_binary(style.clone(), BinaryOp::In, styles.clone())?;
    if !truthy(interp, &contains)? {
        let keys = styles_keys_csv(interp, &styles)?;
        return Err(value_error(format!("Style must be one of: {keys}")));
    }
    let entry = interp.eval_index(&styles, style)?;
    let style_cls = interp.eval_index(&entry, Value::int(0))?;
    let style_obj = call_kw(interp, style_cls, &[fmt], &[("defaults", defaults)])?;
    if validate {
        method(interp, &style_obj, "validate", &[])?;
    }
    let style_fmt = interp.get_attr(&style_obj, "_fmt")?;
    interp.assign_attr(self_val.clone(), "_style", style_obj)?;
    interp.assign_attr(self_val.clone(), "_fmt", style_fmt)?;
    interp.assign_attr(self_val.clone(), "datefmt", datefmt)?;
    Ok(Value::none())
}

pub(super) fn formatter_format_time(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
    datefmt: Value,
) -> Result<Value> {
    let converter = interp.get_attr(self_val, "converter")?;
    let created = interp.get_attr(record, "created")?;
    let ct = call(interp, converter, &[created])?;
    let time_mod = interp.load_module("time")?;
    let strftime = interp.get_attr(&time_mod, "strftime")?;
    if truthy(interp, &datefmt)? {
        call(interp, strftime, &[datefmt, ct])
    } else {
        let def_time_fmt = interp.get_attr(self_val, "default_time_format")?;
        let mut s = call(interp, strftime, &[def_time_fmt, ct])?;
        let def_msec_fmt = interp.get_attr(self_val, "default_msec_format")?;
        if truthy(interp, &def_msec_fmt)? {
            let msecs = interp.get_attr(record, "msecs")?;
            s = interp.eval_binary(def_msec_fmt, BinaryOp::Mod, Value::tuple(vec![s, msecs]))?;
        }
        Ok(s)
    }
}

pub(super) fn formatter_format_exception(interp: &mut Interpreter, ei: &Value) -> Result<Value> {
    let io_mod = interp.load_module("io")?;
    let sio_cls = interp.get_attr(&io_mod, "StringIO")?;
    let sio = call(interp, sio_cls, &[])?;

    let ei0 = interp.eval_index(ei, Value::int(0))?;
    let ei1 = interp.eval_index(ei, Value::int(1))?;
    let ei2 = interp.eval_index(ei, Value::int(2))?;

    let tb_mod = interp.load_module("traceback")?;
    let print_exc = interp.get_attr(&tb_mod, "print_exception")?;
    call(
        interp,
        print_exc,
        &[ei0, ei1, ei2, Value::none(), sio.clone()],
    )?;

    let s_val = method(interp, &sio, "getvalue", &[])?;
    let _ = method(interp, &sio, "close", &[]);
    let mut s = str_text(interp, &s_val)?;
    if s.ends_with('\n') {
        s.pop();
    }
    Ok(Value::string(s))
}

pub(super) fn formatter_uses_time(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let style = interp.get_attr(self_val, "_style")?;
    method(interp, &style, "usesTime", &[])
}

pub(super) fn formatter_format_message(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let style = interp.get_attr(self_val, "_style")?;
    method(interp, &style, "format", std::slice::from_ref(record))
}

pub(super) fn formatter_format_stack(stack_info: Value) -> Result<Value> {
    Ok(stack_info)
}

pub(super) fn formatter_format(
    interp: &mut Interpreter,
    self_val: &Value,
    record: &Value,
) -> Result<Value> {
    let msg = method(interp, record, "getMessage", &[])?;
    interp.assign_attr(record.clone(), "message", msg)?;

    let uses_t = method(interp, self_val, "usesTime", &[])?;
    if truthy(interp, &uses_t)? {
        let datefmt = interp.get_attr(self_val, "datefmt")?;
        let asctime = method(interp, self_val, "formatTime", &[record.clone(), datefmt])?;
        interp.assign_attr(record.clone(), "asctime", asctime)?;
    }

    let s_val = method(
        interp,
        self_val,
        "formatMessage",
        std::slice::from_ref(record),
    )?;
    let mut s = str_text(interp, &s_val)?;

    let exc_info = interp.get_attr(record, "exc_info")?;
    if truthy(interp, &exc_info)? {
        let exc_text = interp.get_attr(record, "exc_text")?;
        if !truthy(interp, &exc_text)? {
            let formatted = method(interp, self_val, "formatException", &[exc_info])?;
            interp.assign_attr(record.clone(), "exc_text", formatted)?;
        }
    }

    let exc_text = interp.get_attr(record, "exc_text")?;
    if truthy(interp, &exc_text)? {
        if !s.ends_with('\n') {
            s.push('\n');
        }
        s.push_str(&str_text(interp, &exc_text)?);
    }

    let stack_info = interp.get_attr(record, "stack_info")?;
    if truthy(interp, &stack_info)? {
        if !s.ends_with('\n') {
            s.push('\n');
        }
        let formatted_stack = method(interp, self_val, "formatStack", &[stack_info])?;
        s.push_str(&str_text(interp, &formatted_stack)?);
    }

    Ok(Value::string(s))
}

// ---------------------------------------------------------------------------
// BufferingFormatter
// ---------------------------------------------------------------------------

pub(super) fn default_formatter() -> Result<Value> {
    match mod_attr("_defaultFormatter")? {
        Some(v) => Ok(v),
        None => with_state(|s| s.default_formatter.clone()),
    }
}

pub(super) fn buffering_formatter_init(
    interp: &mut Interpreter,
    self_val: &Value,
    linefmt: Value,
) -> Result<Value> {
    let lf = if truthy(interp, &linefmt)? {
        linefmt
    } else {
        default_formatter()?
    };
    interp.assign_attr(self_val.clone(), "linefmt", lf)?;
    Ok(Value::none())
}

pub(super) fn buffering_formatter_format(
    interp: &mut Interpreter,
    self_val: &Value,
    records: &Value,
) -> Result<Value> {
    let len_val = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(records),
    )?;
    let count = match len_val.kind() {
        ValueKind::Int(n) => n,
        _ => 0,
    };
    let mut rv = String::new();
    if count > 0 {
        let header = method(
            interp,
            self_val,
            "formatHeader",
            std::slice::from_ref(records),
        )?;
        rv.push_str(&str_text(interp, &header)?);
        let linefmt = interp.get_attr(self_val, "linefmt")?;
        let items = interp.collect_iterable(records)?;
        for rec in items {
            let line = method(interp, &linefmt, "format", &[rec])?;
            rv.push_str(&str_text(interp, &line)?);
        }
        let footer = method(
            interp,
            self_val,
            "formatFooter",
            std::slice::from_ref(records),
        )?;
        rv.push_str(&str_text(interp, &footer)?);
    }
    Ok(Value::string(rv))
}
