//! Native Rust implementations of CPython 3.12.3 `ast` functions and visitors:
//! `parse`, `literal_eval`, `dump`, `copy_location`, `fix_missing_locations`,
//! `increment_lineno`, `iter_fields`, `iter_child_nodes`, `get_docstring`,
//! `get_source_segment`, `walk`, `NodeVisitor`, `NodeTransformer`, and `main`.

use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use crate::ast::{BinaryOp, UnaryOp};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, ProviderIterator, extract_str_value, instantiate_exception,
    is_str_or_str_subclass, lookup_exc_class, render_value_repr, value_type_name_str,
};
use crate::value::{PySet, Value, ValueKind};

use super::classes::{AstState, LOC_ATTRS, current_state, is_ast_instance};
use super::parser::parse_python_ast;

fn call_pos(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_pos(interp, callee, pos)
}

/// Swallow `AttributeError` cleanly without leaking captured traceback frames.
pub(super) fn try_getattr(
    interp: &mut Interpreter,
    obj: &Value,
    attr: &str,
) -> Result<Option<Value>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    match interp.get_attr(obj, attr) {
        Ok(val) => Ok(Some(val)),
        Err(err) if err.class_name_is("AttributeError") => {
            pyrust_core::reset_captured_error_frames();
            for frame in saved.into_iter().flatten().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

pub(super) fn is_python_list(val: &Value) -> bool {
    if matches!(val.kind(), ValueKind::List(_)) {
        return true;
    }
    if let ValueKind::PyInstance(inst) = val.kind() {
        let cls = Rc::clone(&inst.borrow().class);
        if let Some(list_cls) = crate::interpreter::primitive_class_by_name("list") {
            return super::classes::class_is_subclass_of(&cls, &list_cls);
        }
    }
    false
}

pub(super) fn extract_list_items(interp: &mut Interpreter, val: &Value) -> Result<Vec<Value>> {
    if let ValueKind::List(list_ref) = val.kind() {
        return Ok(list_ref.iter().cloned().collect());
    }
    interp.collect_iterable(val)
}

fn extract_field_names(interp: &mut Interpreter, node: &Value) -> Result<Vec<String>> {
    let fields_val = interp.get_attr(node, "_fields")?;
    let items = match fields_val.kind() {
        ValueKind::Tuple(t) => t.to_vec(),
        ValueKind::List(l) => l.iter().cloned().collect(),
        _ => interp.collect_iterable(&fields_val)?,
    };
    let mut names = Vec::with_capacity(items.len());
    for item in items {
        if let Some(s) = item.as_str() {
            names.push(s.to_string());
        } else if is_str_or_str_subclass(&item) {
            names.push(extract_str_value(&item));
        } else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "getattr(): attribute name must be string, not '{}'",
                    value_type_name_str(&item)
                ),
            ));
        }
    }
    Ok(names)
}

fn attr_in_node_attributes(interp: &mut Interpreter, node: &Value, target: &str) -> Result<bool> {
    let attrs_val = interp.get_attr(node, "_attributes")?;
    match attrs_val.kind() {
        ValueKind::Tuple(t) => return Ok(t.iter().any(|v| v.as_str() == Some(target))),
        ValueKind::List(l) => return Ok(l.iter().any(|v| v.as_str() == Some(target))),
        _ => {}
    }
    let contains = interp.eval_binary(Value::string(target), BinaryOp::In, attrs_val)?;
    interp.truthy_value(&contains)
}

/// Collect direct child AST nodes of `node` (respecting `_fields`).
fn collect_child_nodes(interp: &mut Interpreter, node: &Value) -> Result<Vec<Value>> {
    let field_names = extract_field_names(interp, node)?;
    let mut children = Vec::new();
    for field in field_names {
        let Some(val) = try_getattr(interp, node, &field)? else {
            continue;
        };
        if is_ast_instance(&val) {
            children.push(val);
        } else if is_python_list(&val) {
            for item in extract_list_items(interp, &val)? {
                if is_ast_instance(&item) {
                    children.push(item);
                }
            }
        }
    }
    Ok(children)
}

// ── parse ────────────────────────────────────────────────────────────────────

fn decode_source_bytes(interp: &mut Interpreter, raw: &[u8]) -> Result<String> {
    let io_mod = interp.load_module("io")?;
    let bytes_io_cls = interp.get_attr(&io_mod, "BytesIO")?;
    let bio = call_pos(interp, bytes_io_cls, &[Value::bytes(raw.to_vec())])?;
    let readline = interp.get_attr(&bio, "readline")?;

    let tok_mod = interp.load_module("tokenize")?;
    let detect_fn = interp.get_attr(&tok_mod, "detect_encoding")?;
    let enc_tuple = call_pos(interp, detect_fn, &[readline])?;
    let encoding = match enc_tuple.kind() {
        ValueKind::Tuple(t) if !t.is_empty() => t[0]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| "utf-8".to_string()),
        _ => "utf-8".to_string(),
    };

    let (slice, enc_name) = if encoding == "utf-8-sig" && raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (&raw[3..], "utf-8")
    } else {
        (raw, encoding.as_str())
    };
    let bytes_val = Value::bytes(slice.to_vec());
    let decoded = call_method(interp, &bytes_val, "decode", &[Value::string(enc_name)])?;
    decoded
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| PyError::named("SyntaxError", "encoding did not return str".to_string()))
}

fn extract_filename_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
    if is_str_or_str_subclass(val) {
        return Ok(extract_str_value(val));
    }
    if let ValueKind::Bytes(b) = val.kind() {
        return Ok(String::from_utf8_lossy(b).into_owned());
    }
    if let Some(bytes) = crate::interpreter::try_extract_buffer_bytes(interp, val)? {
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    if let Some(fspath_fn) = try_getattr(interp, val, "__fspath__")? {
        let res = call_pos(interp, fspath_fn, &[])?;
        if is_str_or_str_subclass(&res) {
            return Ok(extract_str_value(&res));
        }
        if let ValueKind::Bytes(b) = res.kind() {
            return Ok(String::from_utf8_lossy(b).into_owned());
        }
        return Err(PyError::named(
            "TypeError",
            format!(
                "expected {}.__fspath__() to return str or bytes, not {}",
                value_type_name_str(val),
                value_type_name_str(&res)
            ),
        ));
    }
    Err(PyError::named(
        "TypeError",
        format!(
            "compile() arg 2 must be a string, bytes or os.PathLike object, not {}",
            value_type_name_str(val)
        ),
    ))
}

pub(super) fn parse_impl(
    interp: &mut Interpreter,
    source: &Value,
    filename: &Value,
    mode: &Value,
    type_comments: &Value,
    feature_version: &Value,
) -> Result<Value> {
    if is_ast_instance(source) {
        return Ok(source.clone());
    }

    let src_str = if is_str_or_str_subclass(source) {
        extract_str_value(source)
    } else if let ValueKind::Bytes(b) = source.kind() {
        decode_source_bytes(interp, b)?
    } else if let Some(bytes) = crate::interpreter::try_extract_buffer_bytes(interp, source)? {
        decode_source_bytes(interp, &bytes)?
    } else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "parse() arg 1 must be a string, bytes or AST object, not {}",
                value_type_name_str(source)
            ),
        ));
    };

    if src_str.contains('\0') {
        return Err(PyError::named(
            "SyntaxError",
            "source code string cannot contain null bytes".to_string(),
        ));
    }

    let filename_str = extract_filename_str(interp, filename)?;

    if !is_str_or_str_subclass(mode) {
        return Err(PyError::named(
            "TypeError",
            format!(
                "parse() mode must be a string, not {}",
                value_type_name_str(mode)
            ),
        ));
    }
    let mode_str = extract_str_value(mode);
    if !matches!(mode_str.as_str(), "exec" | "eval" | "single" | "func_type") {
        return Err(PyError::named(
            "ValueError",
            "compile() mode must be 'exec', 'eval' or 'single'".to_string(),
        ));
    }

    let tc = interp.truthy_value(type_comments)?;

    // `ast.parse` unpacks a tuple `(major, minor)` (major must equal 3), maps
    // `None` to -1, and hands the result to `compile(_feature_version=...)`,
    // which converts it through `__index__` into a C int.
    let minor_val: Option<Value> = if feature_version.is_none() {
        None
    } else if let ValueKind::Tuple(t) = feature_version.kind() {
        if t.len() != 2 {
            return Err(PyError::named(
                "ValueError",
                if t.len() < 2 {
                    format!("not enough values to unpack (expected 2, got {})", t.len())
                } else {
                    "too many values to unpack (expected 2)".to_string()
                },
            ));
        }
        let major_is_3 = match t[0].kind() {
            ValueKind::Int(n) => n == 3,
            ValueKind::Float(f) => f == 3.0,
            _ => false,
        };
        if !major_is_3 {
            let shown = match t[0].as_str() {
                Some(s) => s.to_string(),
                None => render_value_repr(interp, &t[0])?,
            };
            return Err(PyError::named(
                "ValueError",
                format!("Unsupported major version: {shown}"),
            ));
        }
        Some(t[1].clone())
    } else {
        Some(feature_version.clone())
    };
    let minor: u32 = match minor_val {
        None => 12,
        Some(v) => {
            let n = interp.value_to_isize(&v, "Python int too large to convert to C int")?;
            if i32::try_from(n).is_err() {
                return Err(PyError::named(
                    "OverflowError",
                    "Python int too large to convert to C int".to_string(),
                ));
            }
            if n < 0 { 12 } else { n.clamp(0, 99) as u32 }
        }
    };

    let state = current_state()?;
    match parse_python_ast(&src_str, &mode_str, tc, minor, &state.classes) {
        Ok(node) => Ok(node),
        Err(err) => {
            if err.kind == "ValueError" {
                return Err(PyError::named("ValueError", err.msg));
            }
            // For Python 3.12+ standard modes without type comments, prefer the
            // main lexer/parser's exact CPython 3.12 SyntaxError wording and
            // span when both parsers reject the source (matching CPython where
            // `ast.parse` and `compile` share one parser).
            if err.kind == "SyntaxError"
                && minor >= 12
                && !tc
                && let Some(main_err) =
                    interp.diagnose_syntax_error_for_ast(&src_str, &filename_str, &mode_str)
            {
                return Err(main_err);
            }
            let exc_cls = lookup_exc_class(err.kind)
                .or_else(|| lookup_exc_class("SyntaxError"))
                .ok_or_else(|| PyError::named(err.kind, err.msg.clone()))?;
            let details = Value::tuple(vec![
                Value::string(filename_str),
                Value::int(i64::from(err.lineno)),
                Value::int(i64::from(err.offset)),
                Value::string(err.text),
            ]);
            let exc = instantiate_exception(exc_cls, vec![Value::string(err.msg), details]);
            interp.assign_attr(
                exc.clone(),
                "end_lineno",
                Value::int(i64::from(err.end_lineno)),
            )?;
            interp.assign_attr(
                exc.clone(),
                "end_offset",
                // `u32::MAX` marks CPython's "unknown end offset" (-1).
                if err.end_offset == u32::MAX {
                    Value::int(-1)
                } else {
                    Value::int(i64::from(err.end_offset))
                },
            )?;
            Err(PyError::raised(exc))
        }
    }
}

// ── literal_eval ─────────────────────────────────────────────────────────────

fn raise_malformed_node(interp: &mut Interpreter, node: &Value) -> PyError {
    let mut msg = "malformed node or string".to_string();
    if let Ok(Some(lno)) = try_getattr(interp, node, "lineno")
        && interp.truthy_value(&lno).unwrap_or(false)
        && let Ok(lno_str) = interp.render_value_as_str(&lno)
    {
        msg.push_str(&format!(" on line {lno_str}"));
    }
    let repr = render_value_repr(interp, node).unwrap_or_else(|_| "<object>".to_string());
    PyError::named("ValueError", format!("{msg}: {repr}"))
}

fn is_plain_number(val: &Value) -> bool {
    matches!(
        val.kind(),
        ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Float(_) | ValueKind::Complex(_, _)
    )
}

fn is_real_number(val: &Value) -> bool {
    matches!(
        val.kind(),
        ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Float(_)
    )
}

fn literal_convert_num(interp: &mut Interpreter, state: &AstState, node: &Value) -> Result<Value> {
    if !state.is_instance_of(node, "Constant") {
        return Err(raise_malformed_node(interp, node));
    }
    let val = interp.get_attr(node, "value")?;
    if !is_plain_number(&val) {
        return Err(raise_malformed_node(interp, node));
    }
    Ok(val)
}

fn literal_convert_signed_num(
    interp: &mut Interpreter,
    state: &AstState,
    node: &Value,
) -> Result<Value> {
    if state.is_instance_of(node, "UnaryOp") {
        let op = interp.get_attr(node, "op")?;
        let is_uadd = state.is_instance_of(&op, "UAdd");
        let is_usub = state.is_instance_of(&op, "USub");
        if is_uadd || is_usub {
            let operand_node = interp.get_attr(node, "operand")?;
            let operand = literal_convert_num(interp, state, &operand_node)?;
            return if is_uadd {
                interp.eval_unary(operand, UnaryOp::Pos)
            } else {
                interp.eval_unary(operand, UnaryOp::Neg)
            };
        }
    }
    literal_convert_num(interp, state, node)
}

fn literal_convert(interp: &mut Interpreter, state: &AstState, node: &Value) -> Result<Value> {
    if state.is_instance_of(node, "Constant") {
        return interp.get_attr(node, "value");
    }
    if state.is_instance_of(node, "Tuple") {
        let elts = interp.get_attr(node, "elts")?;
        let items = extract_list_items(interp, &elts)?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(literal_convert(interp, state, &item)?);
        }
        return Ok(Value::tuple(out));
    }
    if state.is_instance_of(node, "List") {
        let elts = interp.get_attr(node, "elts")?;
        let items = extract_list_items(interp, &elts)?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(literal_convert(interp, state, &item)?);
        }
        return Ok(Value::list(out));
    }
    if state.is_instance_of(node, "Set") {
        let elts = interp.get_attr(node, "elts")?;
        let items = extract_list_items(interp, &elts)?;
        let mut converted = Vec::with_capacity(items.len());
        for item in items {
            converted.push(literal_convert(interp, state, &item)?);
        }
        return call_pos(
            interp,
            Value::builtin_function("set"),
            &[Value::list(converted)],
        );
    }
    if state.is_instance_of(node, "Call") {
        let func = interp.get_attr(node, "func")?;
        if state.is_instance_of(&func, "Name") {
            let id = interp.get_attr(&func, "id")?;
            let args = interp.get_attr(node, "args")?;
            let keywords = interp.get_attr(node, "keywords")?;
            if id.as_str() == Some("set")
                && extract_list_items(interp, &args)?.is_empty()
                && extract_list_items(interp, &keywords)?.is_empty()
            {
                return Ok(Value::set(PySet::default()));
            }
        }
        return Err(raise_malformed_node(interp, node));
    }
    if state.is_instance_of(node, "Dict") {
        let keys_val = interp.get_attr(node, "keys")?;
        let vals_val = interp.get_attr(node, "values")?;
        let keys = extract_list_items(interp, &keys_val)?;
        let vals = extract_list_items(interp, &vals_val)?;
        if keys.len() != vals.len() {
            return Err(raise_malformed_node(interp, node));
        }
        let mut pairs = Vec::with_capacity(keys.len());
        for (k, v) in keys.into_iter().zip(vals) {
            let ck = literal_convert(interp, state, &k)?;
            let cv = literal_convert(interp, state, &v)?;
            pairs.push(Value::tuple(vec![ck, cv]));
        }
        return call_pos(
            interp,
            Value::builtin_function("dict"),
            &[Value::list(pairs)],
        );
    }
    if state.is_instance_of(node, "BinOp") {
        let op = interp.get_attr(node, "op")?;
        let is_add = state.is_instance_of(&op, "Add");
        let is_sub = state.is_instance_of(&op, "Sub");
        if is_add || is_sub {
            let left_node = interp.get_attr(node, "left")?;
            let right_node = interp.get_attr(node, "right")?;
            let left = literal_convert_signed_num(interp, state, &left_node)?;
            let right = literal_convert_num(interp, state, &right_node)?;
            if is_real_number(&left) && matches!(right.kind(), ValueKind::Complex(_, _)) {
                return if is_add {
                    interp.eval_binary(left, BinaryOp::Add, right)
                } else {
                    interp.eval_binary(left, BinaryOp::Sub, right)
                };
            }
        }
    }
    literal_convert_signed_num(interp, state, node)
}

pub(super) fn literal_eval_impl(interp: &mut Interpreter, node_or_string: &Value) -> Result<Value> {
    let mut target = if is_str_or_str_subclass(node_or_string) {
        let s = extract_str_value(node_or_string);
        let trimmed = s.trim_start_matches([' ', '\t']);
        parse_impl(
            interp,
            &Value::string(trimmed),
            &Value::string("<unknown>"),
            &Value::string("eval"),
            &Value::bool_(false),
            &Value::none(),
        )?
    } else {
        node_or_string.clone()
    };

    let state = current_state()?;
    if state.is_instance_of(&target, "Expression") {
        target = interp.get_attr(&target, "body")?;
    }
    literal_convert(interp, &state, &target)
}

// ── dump ─────────────────────────────────────────────────────────────────────

fn dump_format(
    interp: &mut Interpreter,
    item: &Value,
    level: usize,
    indent: Option<&str>,
    annotate_fields: bool,
    include_attributes: bool,
) -> Result<(String, bool)> {
    let (next_level, prefix, sep) = if let Some(ind) = indent {
        let nl = level + 1;
        let pad = ind.repeat(nl);
        (nl, format!("\n{pad}"), format!(",\n{pad}"))
    } else {
        (level, String::new(), ", ".to_string())
    };

    if is_ast_instance(item) {
        let cls_val = match item.kind() {
            ValueKind::PyInstance(inst) => Value::py_class(Rc::clone(&inst.borrow().class)),
            _ => unreachable!(),
        };
        let cls_name = value_type_name_str(item);
        let mut parts: Vec<String> = Vec::new();
        let mut all_simple = true;
        let mut kw_only = annotate_fields;

        let fields = extract_field_names(interp, item)?;
        for name in fields {
            let Some(val) = try_getattr(interp, item, &name)? else {
                kw_only = true;
                continue;
            };
            if val.is_none() && try_getattr(interp, &cls_val, &name)?.is_some_and(|d| d.is_none()) {
                kw_only = true;
                continue;
            }
            let (rendered, simple) = dump_format(
                interp,
                &val,
                next_level,
                indent,
                annotate_fields,
                include_attributes,
            )?;
            all_simple = all_simple && simple;
            if kw_only {
                parts.push(format!("{name}={rendered}"));
            } else {
                parts.push(rendered);
            }
        }

        if include_attributes {
            let attrs_val = interp.get_attr(item, "_attributes")?;
            let attrs = match attrs_val.kind() {
                ValueKind::Tuple(t) => t.to_vec(),
                ValueKind::List(l) => l.iter().cloned().collect(),
                _ => interp.collect_iterable(&attrs_val)?,
            };
            for attr_val in attrs {
                let name = if let Some(s) = attr_val.as_str() {
                    s.to_string()
                } else if is_str_or_str_subclass(&attr_val) {
                    extract_str_value(&attr_val)
                } else {
                    continue;
                };
                let Some(val) = try_getattr(interp, item, &name)? else {
                    continue;
                };
                if val.is_none()
                    && try_getattr(interp, &cls_val, &name)?.is_some_and(|d| d.is_none())
                {
                    continue;
                }
                let (rendered, simple) = dump_format(
                    interp,
                    &val,
                    next_level,
                    indent,
                    annotate_fields,
                    include_attributes,
                )?;
                all_simple = all_simple && simple;
                parts.push(format!("{name}={rendered}"));
            }
        }

        if all_simple && parts.len() <= 3 {
            let empty = parts.is_empty();
            return Ok((format!("{cls_name}({})", parts.join(", ")), empty));
        }
        return Ok((format!("{cls_name}({prefix}{})", parts.join(&sep)), false));
    }

    if is_python_list(item) {
        let elems = extract_list_items(interp, item)?;
        if elems.is_empty() {
            return Ok(("[]".to_string(), true));
        }
        let mut rendered = Vec::with_capacity(elems.len());
        for el in elems {
            let (r, _) = dump_format(
                interp,
                &el,
                next_level,
                indent,
                annotate_fields,
                include_attributes,
            )?;
            rendered.push(r);
        }
        return Ok((format!("[{prefix}{}]", rendered.join(&sep)), false));
    }

    Ok((render_value_repr(interp, item)?, true))
}

pub(super) fn dump_impl(
    interp: &mut Interpreter,
    node: &Value,
    annotate_fields: &Value,
    include_attributes: &Value,
    indent: &Value,
) -> Result<Value> {
    if !is_ast_instance(node) {
        return Err(PyError::named(
            "TypeError",
            format!("expected AST, got '{}'", value_type_name_str(node)),
        ));
    }
    let ann = interp.truthy_value(annotate_fields)?;
    let inc = interp.truthy_value(include_attributes)?;
    let indent_str: Option<String> = if indent.is_none() {
        None
    } else if is_str_or_str_subclass(indent) {
        Some(extract_str_value(indent))
    } else {
        let mul = interp.eval_binary(Value::string(" "), BinaryOp::Mul, indent.clone())?;
        let s = if is_str_or_str_subclass(&mul) {
            extract_str_value(&mul)
        } else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "can't multiply sequence by non-int of type '{}'",
                    value_type_name_str(indent)
                ),
            ));
        };
        Some(s)
    };

    let (out, _) = dump_format(interp, node, 0, indent_str.as_deref(), ann, inc)?;
    Ok(Value::string(out))
}

// ── Location helpers ─────────────────────────────────────────────────────────

pub(super) fn copy_location_impl(
    interp: &mut Interpreter,
    new_node: &Value,
    old_node: &Value,
) -> Result<Value> {
    for &attr in LOC_ATTRS {
        if attr_in_node_attributes(interp, old_node, attr)?
            && attr_in_node_attributes(interp, new_node, attr)?
        {
            let got = try_getattr(interp, old_node, attr)?;
            let had_attr = got.is_some();
            let value = got.unwrap_or_else(Value::none);
            if !value.is_none() || (had_attr && attr.starts_with("end_")) {
                interp.assign_attr(new_node.clone(), attr, value)?;
            }
        }
    }
    Ok(new_node.clone())
}

fn fix_locations_recursive(
    interp: &mut Interpreter,
    node: &Value,
    mut lineno: Value,
    mut col_offset: Value,
    mut end_lineno: Value,
    mut end_col_offset: Value,
) -> Result<()> {
    if attr_in_node_attributes(interp, node, "lineno")? {
        if let Some(cur) = try_getattr(interp, node, "lineno")? {
            lineno = cur;
        } else {
            interp.assign_attr(node.clone(), "lineno", lineno.clone())?;
        }
    }
    if attr_in_node_attributes(interp, node, "end_lineno")? {
        match try_getattr(interp, node, "end_lineno")? {
            Some(cur) if !cur.is_none() => end_lineno = cur,
            _ => interp.assign_attr(node.clone(), "end_lineno", end_lineno.clone())?,
        }
    }
    if attr_in_node_attributes(interp, node, "col_offset")? {
        if let Some(cur) = try_getattr(interp, node, "col_offset")? {
            col_offset = cur;
        } else {
            interp.assign_attr(node.clone(), "col_offset", col_offset.clone())?;
        }
    }
    if attr_in_node_attributes(interp, node, "end_col_offset")? {
        match try_getattr(interp, node, "end_col_offset")? {
            Some(cur) if !cur.is_none() => end_col_offset = cur,
            _ => interp.assign_attr(node.clone(), "end_col_offset", end_col_offset.clone())?,
        }
    }
    for child in collect_child_nodes(interp, node)? {
        fix_locations_recursive(
            interp,
            &child,
            lineno.clone(),
            col_offset.clone(),
            end_lineno.clone(),
            end_col_offset.clone(),
        )?;
    }
    Ok(())
}

pub(super) fn fix_missing_locations_impl(interp: &mut Interpreter, node: &Value) -> Result<Value> {
    fix_locations_recursive(
        interp,
        node,
        Value::int(1),
        Value::int(0),
        Value::int(1),
        Value::int(0),
    )?;
    Ok(node.clone())
}

pub(super) fn increment_lineno_impl(
    interp: &mut Interpreter,
    node: &Value,
    n: &Value,
) -> Result<Value> {
    let state = current_state()?;
    let mut todo = VecDeque::new();
    todo.push_back(node.clone());
    while let Some(child) = todo.pop_front() {
        for c in collect_child_nodes(interp, &child)? {
            todo.push_back(c);
        }
        if state.is_instance_of(&child, "TypeIgnore") {
            let cur = try_getattr(interp, &child, "lineno")?.unwrap_or_else(|| Value::int(0));
            let next = interp.eval_binary(cur, BinaryOp::Add, n.clone())?;
            interp.assign_attr(child, "lineno", next)?;
            continue;
        }
        if attr_in_node_attributes(interp, &child, "lineno")? {
            let cur = try_getattr(interp, &child, "lineno")?.unwrap_or_else(|| Value::int(0));
            let next = interp.eval_binary(cur, BinaryOp::Add, n.clone())?;
            interp.assign_attr(child.clone(), "lineno", next)?;
        }
        if attr_in_node_attributes(interp, &child, "end_lineno")? {
            let cur = try_getattr(interp, &child, "end_lineno")?.unwrap_or_else(|| Value::int(0));
            if !cur.is_none() {
                let next = interp.eval_binary(cur, BinaryOp::Add, n.clone())?;
                interp.assign_attr(child, "end_lineno", next)?;
            }
        }
    }
    Ok(node.clone())
}

// ── Lazy generators: iter_fields, iter_child_nodes, walk ─────────────────────

struct IterFieldsState {
    node: Value,
    fields: Option<Vec<String>>,
    idx: usize,
}

fn iter_fields_advance(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let taken = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<IterFieldsState>>>()
        .map(Option::take);
    let mut st = match taken {
        Some(Some(Some(st))) => st,
        Some(Some(None)) => {
            if let Some(slot) = state_rc
                .borrow_mut()
                .downcast_mut::<Option<Option<IterFieldsState>>>()
            {
                *slot = Some(None);
            }
            return Ok(None);
        }
        Some(None) => {
            return Err(PyError::named("ValueError", "generator already executing"));
        }
        None => {
            return Err(PyError::runtime("ast.iter_fields state corrupted".into()));
        }
    };

    let result = (|| -> Result<Option<Value>> {
        if st.fields.is_none() {
            st.fields = Some(extract_field_names(interp, &st.node)?);
        }
        let fields = st.fields.as_ref().unwrap();
        while st.idx < fields.len() {
            let field = fields[st.idx].clone();
            st.idx += 1;
            if let Some(val) = try_getattr(interp, &st.node, &field)? {
                return Ok(Some(Value::tuple(vec![Value::string(field), val])));
            }
        }
        Ok(None)
    })();

    let keep = matches!(result, Ok(Some(_)));
    if let Some(slot) = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<IterFieldsState>>>()
    {
        *slot = Some(keep.then_some(st));
    }
    result.map_err(|e| interp.pep479_wrap_stop_iteration(e))
}

pub(super) fn iter_fields_gen(node: Value) -> Value {
    let state = IterFieldsState {
        node,
        fields: None,
        idx: 0,
    };
    Value::generator(Box::new(ProviderIterator::new(
        Box::new(Some(Some(state))),
        iter_fields_advance,
        "generator",
        "generator",
        None,
    )))
}

struct IterChildNodesState {
    node: Value,
    fields: Option<Vec<String>>,
    field_idx: usize,
    pending_list: VecDeque<Value>,
}

fn iter_child_nodes_advance(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let taken = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<IterChildNodesState>>>()
        .map(Option::take);
    let mut st = match taken {
        Some(Some(Some(st))) => st,
        Some(Some(None)) => {
            if let Some(slot) = state_rc
                .borrow_mut()
                .downcast_mut::<Option<Option<IterChildNodesState>>>()
            {
                *slot = Some(None);
            }
            return Ok(None);
        }
        Some(None) => {
            return Err(PyError::named("ValueError", "generator already executing"));
        }
        None => {
            return Err(PyError::runtime(
                "ast.iter_child_nodes state corrupted".into(),
            ));
        }
    };

    let result = (|| -> Result<Option<Value>> {
        if st.fields.is_none() {
            st.fields = Some(extract_field_names(interp, &st.node)?);
        }
        loop {
            while let Some(item) = st.pending_list.pop_front() {
                if is_ast_instance(&item) {
                    return Ok(Some(item));
                }
            }
            let fields = st.fields.as_ref().unwrap();
            if st.field_idx >= fields.len() {
                return Ok(None);
            }
            let field = fields[st.field_idx].clone();
            st.field_idx += 1;
            let Some(val) = try_getattr(interp, &st.node, &field)? else {
                continue;
            };
            if is_ast_instance(&val) {
                return Ok(Some(val));
            }
            if is_python_list(&val) {
                st.pending_list = extract_list_items(interp, &val)?.into();
            }
        }
    })();

    let keep = matches!(result, Ok(Some(_)));
    if let Some(slot) = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<IterChildNodesState>>>()
    {
        *slot = Some(keep.then_some(st));
    }
    result.map_err(|e| interp.pep479_wrap_stop_iteration(e))
}

pub(super) fn iter_child_nodes_gen(node: Value) -> Value {
    let state = IterChildNodesState {
        node,
        fields: None,
        field_idx: 0,
        pending_list: VecDeque::new(),
    };
    Value::generator(Box::new(ProviderIterator::new(
        Box::new(Some(Some(state))),
        iter_child_nodes_advance,
        "generator",
        "generator",
        None,
    )))
}

struct WalkState {
    todo: VecDeque<Value>,
}

fn walk_advance(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let taken = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<WalkState>>>()
        .map(Option::take);
    let mut st = match taken {
        Some(Some(Some(st))) => st,
        Some(Some(None)) => {
            if let Some(slot) = state_rc
                .borrow_mut()
                .downcast_mut::<Option<Option<WalkState>>>()
            {
                *slot = Some(None);
            }
            return Ok(None);
        }
        Some(None) => {
            return Err(PyError::named("ValueError", "generator already executing"));
        }
        None => {
            return Err(PyError::runtime("ast.walk state corrupted".into()));
        }
    };

    let result = (|| -> Result<Option<Value>> {
        let Some(current) = st.todo.pop_front() else {
            return Ok(None);
        };
        for child in collect_child_nodes(interp, &current)? {
            st.todo.push_back(child);
        }
        Ok(Some(current))
    })();

    let keep = matches!(result, Ok(Some(_)));
    if let Some(slot) = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<WalkState>>>()
    {
        *slot = Some(keep.then_some(st));
    }
    result.map_err(|e| interp.pep479_wrap_stop_iteration(e))
}

pub(super) fn walk_gen(node: Value) -> Value {
    let mut todo = VecDeque::new();
    todo.push_back(node);
    Value::generator(Box::new(ProviderIterator::new(
        Box::new(Some(Some(WalkState { todo }))),
        walk_advance,
        "generator",
        "generator",
        None,
    )))
}

// ── get_docstring & get_source_segment ───────────────────────────────────────

pub(super) fn get_docstring_impl(
    interp: &mut Interpreter,
    node: &Value,
    clean: &Value,
) -> Result<Value> {
    let state = current_state()?;
    if !(state.is_instance_of(node, "AsyncFunctionDef")
        || state.is_instance_of(node, "FunctionDef")
        || state.is_instance_of(node, "ClassDef")
        || state.is_instance_of(node, "Module"))
    {
        return Err(PyError::named(
            "TypeError",
            format!("'{}' can't have docstrings", value_type_name_str(node)),
        ));
    }
    let body = interp.get_attr(node, "body")?;
    let body_items = extract_list_items(interp, &body)?;
    let Some(first) = body_items.first() else {
        return Ok(Value::none());
    };
    if !state.is_instance_of(first, "Expr") {
        return Ok(Value::none());
    }
    let val_node = interp.get_attr(first, "value")?;
    if !state.is_instance_of(&val_node, "Constant") {
        return Ok(Value::none());
    }
    let text_val = interp.get_attr(&val_node, "value")?;
    if !is_str_or_str_subclass(&text_val) {
        return Ok(Value::none());
    }
    if interp.truthy_value(clean)? {
        let inspect_mod = interp.load_module("inspect")?;
        let cleandoc_fn = interp.get_attr(&inspect_mod, "cleandoc")?;
        return call_pos(interp, cleandoc_fn, &[text_val]);
    }
    Ok(text_val)
}

/// Split `source` into lines keeping `\r\n` / `\n` / `\r` line endings,
/// ignoring form feed `\f` (matches CPython's `_splitlines_no_ff`).
fn splitlines_no_ff(source: &str, maxlines: Option<usize>) -> Vec<&str> {
    let mut lines = Vec::new();
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if let Some(max) = maxlines
            && lines.len() >= max
        {
            break;
        }
        let start = i;
        while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
            i += 1;
        }
        if i < len {
            if bytes[i] == b'\r' {
                i += 1;
                if i < len && bytes[i] == b'\n' {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        lines.push(&source[start..i]);
    }
    if lines.is_empty() && maxlines != Some(0) {
        lines.push("");
    }
    lines
}

fn pad_whitespace(prefix: &str) -> String {
    prefix
        .chars()
        .map(|c| if c == '\x0c' || c == '\t' { c } else { ' ' })
        .collect()
}

fn slice_utf8_bytes(line: &str, start: Option<usize>, end: Option<usize>) -> Result<&str> {
    let b = line.as_bytes();
    let s = start.unwrap_or(0).min(b.len());
    let e = end.unwrap_or(b.len()).min(b.len());
    let slice = if s <= e { &b[s..e] } else { &[] };
    std::str::from_utf8(slice).map_err(|_| {
        PyError::named(
            "UnicodeDecodeError",
            "invalid UTF-8 slice in get_source_segment".to_string(),
        )
    })
}

pub(super) fn get_source_segment_impl(
    interp: &mut Interpreter,
    source: &Value,
    node: &Value,
    padded: &Value,
) -> Result<Value> {
    let (Some(end_ln_v), Some(end_col_v), Some(ln_v), Some(col_v)) = (
        try_getattr(interp, node, "end_lineno")?,
        try_getattr(interp, node, "end_col_offset")?,
        try_getattr(interp, node, "lineno")?,
        try_getattr(interp, node, "col_offset")?,
    ) else {
        return Ok(Value::none());
    };
    if end_ln_v.is_none() || end_col_v.is_none() || ln_v.is_none() || col_v.is_none() {
        return Ok(Value::none());
    }
    let Some(lineno_raw) = ln_v.as_int() else {
        return Ok(Value::none());
    };
    let Some(end_lineno_raw) = end_ln_v.as_int() else {
        return Ok(Value::none());
    };
    let Some(col_raw) = col_v.as_int() else {
        return Ok(Value::none());
    };
    let Some(end_col_raw) = end_col_v.as_int() else {
        return Ok(Value::none());
    };

    if lineno_raw < 1 || end_lineno_raw < 1 || col_raw < 0 || end_col_raw < 0 {
        return Ok(Value::none());
    }
    let lineno = (lineno_raw - 1) as usize;
    let end_lineno = (end_lineno_raw - 1) as usize;
    let col_offset = col_raw as usize;
    let end_col_offset = end_col_raw as usize;

    let source_str = if is_str_or_str_subclass(source) {
        extract_str_value(source)
    } else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "get_source_segment() source must be str, not '{}'",
                value_type_name_str(source)
            ),
        ));
    };

    let lines = splitlines_no_ff(&source_str, Some(end_lineno + 1));
    if lineno >= lines.len() || end_lineno >= lines.len() || end_lineno < lineno {
        return Ok(Value::none());
    }

    if end_lineno == lineno {
        let seg = slice_utf8_bytes(lines[lineno], Some(col_offset), Some(end_col_offset))?;
        return Ok(Value::string(seg));
    }

    let do_pad = interp.truthy_value(padded)?;
    let padding = if do_pad {
        let prefix = slice_utf8_bytes(lines[lineno], Some(0), Some(col_offset))?;
        pad_whitespace(prefix)
    } else {
        String::new()
    };

    let first_rest = slice_utf8_bytes(lines[lineno], Some(col_offset), None)?;
    let last = slice_utf8_bytes(lines[end_lineno], Some(0), Some(end_col_offset))?;

    let mut out = String::new();
    out.push_str(&padding);
    out.push_str(first_rest);
    for mid in &lines[(lineno + 1)..end_lineno] {
        out.push_str(mid);
    }
    out.push_str(last);
    Ok(Value::string(out))
}

// ── NodeVisitor & NodeTransformer ────────────────────────────────────────────

pub(super) fn visitor_visit(
    interp: &mut Interpreter,
    self_val: &Value,
    node: &Value,
) -> Result<Value> {
    let cls_name = value_type_name_str(node);
    let method = format!("visit_{cls_name}");
    let visitor = match try_getattr(interp, self_val, &method)? {
        Some(v) => v,
        None => interp.get_attr(self_val, "generic_visit")?,
    };
    call_pos(interp, visitor, std::slice::from_ref(node))
}

pub(super) fn visitor_generic_visit(
    interp: &mut Interpreter,
    self_val: &Value,
    node: &Value,
) -> Result<Value> {
    let field_names = extract_field_names(interp, node)?;
    for field in field_names {
        let Some(value) = try_getattr(interp, node, &field)? else {
            continue;
        };
        if is_python_list(&value) {
            for item in extract_list_items(interp, &value)? {
                if is_ast_instance(&item) {
                    call_method(interp, self_val, "visit", &[item])?;
                }
            }
        } else if is_ast_instance(&value) {
            call_method(interp, self_val, "visit", &[value])?;
        }
    }
    Ok(Value::none())
}

pub(super) fn visitor_visit_constant(
    interp: &mut Interpreter,
    self_val: &Value,
    node: &Value,
) -> Result<Value> {
    let val = interp.get_attr(node, "value")?;
    let type_name: Option<&'static str> = match val.kind() {
        ValueKind::Bool(_) | ValueKind::None => Some("NameConstant"),
        ValueKind::Int(_)
        | ValueKind::BigInt(_)
        | ValueKind::Float(_)
        | ValueKind::Complex(_, _) => Some("Num"),
        ValueKind::Str(_) => Some("Str"),
        ValueKind::Bytes(_) => Some("Bytes"),
        ValueKind::Ellipsis => Some("Ellipsis"),
        _ => {
            // Check subclasses (str/bytes/int/float/complex subclass).
            if is_str_or_str_subclass(&val) {
                Some("Str")
            } else {
                None
            }
        }
    };
    if let Some(tn) = type_name {
        let method = format!("visit_{tn}");
        if let Some(visitor) = try_getattr(interp, self_val, &method)? {
            let warnings = interp.load_module("warnings")?;
            let warn_fn = interp.get_attr(&warnings, "warn")?;
            let category = lookup_exc_class("DeprecationWarning")
                .map(Value::py_class)
                .ok_or_else(|| PyError::runtime("DeprecationWarning missing".to_string()))?;
            interp.call_function_expanded(
                warn_fn,
                &[
                    ExpandedCallArg {
                        name: None,
                        value: Value::string(format!("{method} is deprecated; add visit_Constant")),
                    },
                    ExpandedCallArg {
                        name: None,
                        value: category,
                    },
                    ExpandedCallArg {
                        name: None,
                        value: Value::int(2),
                    },
                ],
            )?;
            return call_pos(interp, visitor, std::slice::from_ref(node));
        }
    }
    call_method(
        interp,
        self_val,
        "generic_visit",
        std::slice::from_ref(node),
    )
}

pub(super) fn transformer_generic_visit(
    interp: &mut Interpreter,
    self_val: &Value,
    node: &Value,
) -> Result<Value> {
    let field_names = extract_field_names(interp, node)?;
    for field in field_names {
        let Some(old_value) = try_getattr(interp, node, &field)? else {
            continue;
        };
        if is_python_list(&old_value) {
            let items = extract_list_items(interp, &old_value)?;
            let mut new_values = Vec::with_capacity(items.len());
            for item in items {
                if is_ast_instance(&item) {
                    let replaced = call_method(interp, self_val, "visit", &[item])?;
                    if replaced.is_none() {
                        continue;
                    }
                    if !is_ast_instance(&replaced) {
                        new_values.extend(interp.collect_iterable(&replaced)?);
                        continue;
                    }
                    new_values.push(replaced);
                } else {
                    new_values.push(item);
                }
            }
            if matches!(old_value.kind(), ValueKind::List(_)) {
                old_value.list_clear()?;
                old_value.list_extend(new_values)?;
            } else {
                call_method(interp, &old_value, "clear", &[])?;
                call_method(interp, &old_value, "extend", &[Value::list(new_values)])?;
            }
        } else if is_ast_instance(&old_value) {
            let new_node = call_method(interp, self_val, "visit", &[old_value])?;
            if new_node.is_none() {
                interp.delete_attr(node.clone(), &field)?;
            } else {
                interp.assign_attr(node.clone(), &field, new_node)?;
            }
        }
    }
    Ok(node.clone())
}

// ── main() CLI entry point ───────────────────────────────────────────────────

pub(super) fn main_impl(interp: &mut Interpreter) -> Result<Value> {
    use crate::builtin_modules::bz2::support::{call_kw, method};
    use crate::builtin_modules::cli_support::{Parser, field, flag, print};

    let argparse = interp.load_module("argparse")?;
    let parser = Parser::new(interp, &[("prog", Value::string("python -m ast"))])?;
    let file_type = interp.get_attr(&argparse, "FileType")?;
    let infile_type = call_kw(interp, file_type, &[], &[("mode", Value::string("rb"))])?;
    parser.add(
        interp,
        &["infile"],
        &[
            ("type", infile_type),
            ("nargs", Value::string("?")),
            ("default", Value::string("-")),
            (
                "help",
                Value::string("the file to parse; defaults to stdin"),
            ),
        ],
    )?;
    let modes = ["exec", "single", "eval", "func_type"]
        .into_iter()
        .map(Value::string)
        .collect();
    parser.add(
        interp,
        &["-m", "--mode"],
        &[
            ("default", Value::string("exec")),
            ("choices", Value::tuple(modes)),
            (
                "help",
                Value::string("specify what kind of code must be parsed"),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["--no-type-comments"],
        &[
            ("default", Value::bool_(true)),
            ("action", Value::string("store_false")),
            (
                "help",
                Value::string("don't add information about type comments"),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-a", "--include-attributes"],
        &[
            ("action", Value::string("store_true")),
            (
                "help",
                Value::string("include attributes such as line numbers and column offsets"),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-i", "--indent"],
        &[
            ("type", Value::builtin_function("int")),
            ("default", Value::int(3)),
            (
                "help",
                Value::string("indentation of nodes (number of spaces)"),
            ),
        ],
    )?;
    let args = parser.parse(interp, None)?;

    // with args.infile as infile: source = infile.read()
    let infile = field(interp, &args, "infile")?;
    let source = method(interp, &infile, "read", &[]);
    let closed = method(interp, &infile, "close", &[]);
    let source = source?;
    closed?;

    let filename = field(interp, &infile, "name")?;
    let mode = field(interp, &args, "mode")?;
    let type_comments = field(interp, &args, "no_type_comments")?;
    let tree = parse_impl(
        interp,
        &source,
        &filename,
        &mode,
        &type_comments,
        &Value::none(),
    )?;
    let include_attributes = Value::bool_(flag(interp, &args, "include_attributes")?);
    let indent = field(interp, &args, "indent")?;
    let dumped = dump_impl(
        interp,
        &tree,
        &Value::bool_(true),
        &include_attributes,
        &indent,
    )?;
    print(interp, &[dumped])?;
    Ok(Value::none())
}
