//! Native Rust implementation of `TestCase.assert*` methods.

use std::rc::Rc;

use indexmap::IndexMap;

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{
    call, call_kw, dict_from_kw, isinstance, method, method_kw, primitive_type, py_contains, py_eq,
    py_ge, py_gt, py_le, py_len, py_lt, py_ne, raise_failure, repr_of, str_of, truthy, try_catch,
    type_error, type_of, with_state,
};
use super::util::{
    common_shorten_repr_pair, count_diff_all_purpose, count_diff_hashable, safe_repr_str,
};

fn fail_with(interp: &mut Interpreter, self_val: &Value, msg: Value) -> Result<Value> {
    let _ = method(interp, self_val, "fail", &[msg])?;
    Ok(Value::none())
}

fn format_and_fail(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    standard_msg: String,
) -> Result<Value> {
    let formatted = method(
        interp,
        self_val,
        "_formatMessage",
        &[msg, Value::string(standard_msg)],
    )?;
    fail_with(interp, self_val, formatted)
}

fn format_and_raise(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    standard_msg: String,
) -> Result<Value> {
    let formatted = method(
        interp,
        self_val,
        "_formatMessage",
        &[msg, Value::string(standard_msg)],
    )?;
    Err(raise_failure(interp, self_val, formatted)?)
}

pub(super) fn assert_false(
    interp: &mut Interpreter,
    self_val: &Value,
    expr: Value,
    msg: Value,
) -> Result<Value> {
    if truthy(interp, &expr)? {
        let r = safe_repr_str(interp, &expr, false)?;
        return format_and_raise(interp, self_val, msg, format!("{r} is not false"));
    }
    Ok(Value::none())
}

pub(super) fn assert_true(
    interp: &mut Interpreter,
    self_val: &Value,
    expr: Value,
    msg: Value,
) -> Result<Value> {
    if !truthy(interp, &expr)? {
        let r = safe_repr_str(interp, &expr, false)?;
        return format_and_raise(interp, self_val, msg, format!("{r} is not true"));
    }
    Ok(Value::none())
}

pub(super) fn assert_raises(
    interp: &mut Interpreter,
    self_val: &Value,
    expected_exception: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let ctx_cls = with_state(|s| Value::py_class(Rc::clone(&s.assert_raises_cls)))?;
    let ctx = call(interp, ctx_cls, &[expected_exception, self_val.clone()])?;
    let kw_pairs: Vec<(String, Value)> =
        kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let kw_dict = dict_from_kw(&kw_pairs)?;
    method(
        interp,
        &ctx,
        "handle",
        &[
            Value::string("assertRaises"),
            Value::tuple(args.to_vec()),
            kw_dict,
        ],
    )
}

pub(super) fn assert_raises_regex(
    interp: &mut Interpreter,
    self_val: &Value,
    expected_exception: Value,
    expected_regex: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let ctx_cls = with_state(|s| Value::py_class(Rc::clone(&s.assert_raises_cls)))?;
    let ctx = call(
        interp,
        ctx_cls,
        &[expected_exception, self_val.clone(), expected_regex],
    )?;
    let kw_pairs: Vec<(String, Value)> =
        kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let kw_dict = dict_from_kw(&kw_pairs)?;
    method(
        interp,
        &ctx,
        "handle",
        &[
            Value::string("assertRaisesRegex"),
            Value::tuple(args.to_vec()),
            kw_dict,
        ],
    )
}

pub(super) fn assert_warns(
    interp: &mut Interpreter,
    self_val: &Value,
    expected_warning: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let ctx_cls = with_state(|s| Value::py_class(Rc::clone(&s.assert_warns_cls)))?;
    let ctx = call(interp, ctx_cls, &[expected_warning, self_val.clone()])?;
    let kw_pairs: Vec<(String, Value)> =
        kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let kw_dict = dict_from_kw(&kw_pairs)?;
    method(
        interp,
        &ctx,
        "handle",
        &[
            Value::string("assertWarns"),
            Value::tuple(args.to_vec()),
            kw_dict,
        ],
    )
}

pub(super) fn assert_warns_regex(
    interp: &mut Interpreter,
    self_val: &Value,
    expected_warning: Value,
    expected_regex: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let ctx_cls = with_state(|s| Value::py_class(Rc::clone(&s.assert_warns_cls)))?;
    let ctx = call(
        interp,
        ctx_cls,
        &[expected_warning, self_val.clone(), expected_regex],
    )?;
    let kw_pairs: Vec<(String, Value)> =
        kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let kw_dict = dict_from_kw(&kw_pairs)?;
    method(
        interp,
        &ctx,
        "handle",
        &[
            Value::string("assertWarnsRegex"),
            Value::tuple(args.to_vec()),
            kw_dict,
        ],
    )
}

pub(super) fn assert_logs(
    interp: &mut Interpreter,
    self_val: &Value,
    logger: Value,
    level: Value,
    no_logs: bool,
) -> Result<Value> {
    let ctx_cls = with_state(|s| Value::py_class(Rc::clone(&s.assert_logs_cls)))?;
    call(
        interp,
        ctx_cls,
        &[self_val.clone(), logger, level, Value::bool_(no_logs)],
    )
}

pub(super) fn assert_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    first: Value,
    second: Value,
    msg: Value,
) -> Result<Value> {
    let func = method(
        interp,
        self_val,
        "_getAssertEqualityFunc",
        &[first.clone(), second.clone()],
    )?;
    call_kw(interp, func, &[first, second], &[("msg", msg)])?;
    Ok(Value::none())
}

pub(super) fn assert_not_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    first: Value,
    second: Value,
    msg: Value,
) -> Result<Value> {
    if !py_ne(interp, &first, &second)? {
        let r1 = safe_repr_str(interp, &first, false)?;
        let r2 = safe_repr_str(interp, &second, false)?;
        return format_and_raise(interp, self_val, msg, format!("{r1} == {r2}"));
    }
    Ok(Value::none())
}

pub(super) fn assert_almost_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    first: Value,
    second: Value,
    places: Value,
    msg: Value,
    delta: Value,
) -> Result<Value> {
    if py_eq(interp, &first, &second)? {
        return Ok(Value::none());
    }
    if !delta.is_none() && !places.is_none() {
        return Err(type_error("specify delta or places not both"));
    }

    let raw_diff = interp.eval_binary(first.clone(), BinaryOp::Sub, second.clone())?;
    let diff = call(interp, Value::builtin_function("abs"), &[raw_diff])?;

    let standard_msg = if !delta.is_none() {
        if py_le(interp, &diff, &delta)? {
            return Ok(Value::none());
        }
        format!(
            "{} != {} within {} delta ({} difference)",
            safe_repr_str(interp, &first, false)?,
            safe_repr_str(interp, &second, false)?,
            safe_repr_str(interp, &delta, false)?,
            safe_repr_str(interp, &diff, false)?,
        )
    } else {
        let places = if places.is_none() {
            Value::int(7)
        } else {
            places
        };
        let rounded = call(
            interp,
            Value::builtin_function("round"),
            &[diff.clone(), places.clone()],
        )?;
        if py_eq(interp, &rounded, &Value::int(0))? {
            return Ok(Value::none());
        }
        format!(
            "{} != {} within {} places ({} difference)",
            safe_repr_str(interp, &first, false)?,
            safe_repr_str(interp, &second, false)?,
            repr_of(interp, &places)?,
            safe_repr_str(interp, &diff, false)?,
        )
    };
    format_and_raise(interp, self_val, msg, standard_msg)
}

pub(super) fn assert_not_almost_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    first: Value,
    second: Value,
    places: Value,
    msg: Value,
    delta: Value,
) -> Result<Value> {
    if !delta.is_none() && !places.is_none() {
        return Err(type_error("specify delta or places not both"));
    }
    let raw_diff = interp.eval_binary(first.clone(), BinaryOp::Sub, second.clone())?;
    let diff = call(interp, Value::builtin_function("abs"), &[raw_diff])?;
    let are_eq = py_eq(interp, &first, &second)?;

    let standard_msg = if !delta.is_none() {
        if !are_eq && py_gt(interp, &diff, &delta)? {
            return Ok(Value::none());
        }
        format!(
            "{} == {} within {} delta ({} difference)",
            safe_repr_str(interp, &first, false)?,
            safe_repr_str(interp, &second, false)?,
            safe_repr_str(interp, &delta, false)?,
            safe_repr_str(interp, &diff, false)?,
        )
    } else {
        let places = if places.is_none() {
            Value::int(7)
        } else {
            places
        };
        let rounded = call(
            interp,
            Value::builtin_function("round"),
            &[diff, places.clone()],
        )?;
        if !are_eq && py_ne(interp, &rounded, &Value::int(0))? {
            return Ok(Value::none());
        }
        format!(
            "{} == {} within {} places",
            safe_repr_str(interp, &first, false)?,
            safe_repr_str(interp, &second, false)?,
            repr_of(interp, &places)?,
        )
    };
    format_and_raise(interp, self_val, msg, standard_msg)
}

fn capitalize_ascii(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(&chars.as_str().to_lowercase());
            out
        }
    }
}

fn ndiff_pformat(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<String> {
    let pprint_mod = interp.load_module("pprint")?;
    let difflib_mod = interp.load_module("difflib")?;
    let pf_a_val = method(interp, &pprint_mod, "pformat", std::slice::from_ref(a))?;
    let pf_a = str_of(interp, &pf_a_val)?;
    let pf_b_val = method(interp, &pprint_mod, "pformat", std::slice::from_ref(b))?;
    let pf_b = str_of(interp, &pf_b_val)?;
    let lines_a: Vec<Value> = pf_a.lines().map(Value::string).collect();
    let lines_b: Vec<Value> = pf_b.lines().map(Value::string).collect();
    let diff_iter = method(
        interp,
        &difflib_mod,
        "ndiff",
        &[Value::list(lines_a), Value::list(lines_b)],
    )?;
    let diff_lines: Vec<String> = interp
        .collect_iterable(&diff_iter)?
        .into_iter()
        .map(|v| str_of(interp, &v))
        .collect::<Result<Vec<_>>>()?;
    Ok(format!("\n{}", diff_lines.join("\n")))
}

pub(super) fn assert_sequence_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    seq1: Value,
    seq2: Value,
    msg: Value,
    seq_type: Value,
) -> Result<Value> {
    let seq_type_name = if !seq_type.is_none() {
        let name_val = interp.get_attr(&seq_type, "__name__")?;
        let name = str_of(interp, &name_val)?;
        if !isinstance(interp, &seq1, &seq_type)? {
            let r1 = safe_repr_str(interp, &seq1, false)?;
            return Err(raise_failure(
                interp,
                self_val,
                Value::string(format!("First sequence is not a {name}: {r1}")),
            )?);
        }
        if !isinstance(interp, &seq2, &seq_type)? {
            let r2 = safe_repr_str(interp, &seq2, false)?;
            return Err(raise_failure(
                interp,
                self_val,
                Value::string(format!("Second sequence is not a {name}: {r2}")),
            )?);
        }
        name
    } else {
        "sequence".to_string()
    };

    let mut differing: Option<String> = None;
    let mut len1 = 0usize;
    let mut len2 = 0usize;

    match try_catch(interp, |interp| py_len(interp, &seq1))? {
        Ok(l) => len1 = l,
        Err(caught)
            if caught.is_builtin("TypeError") || caught.is_builtin("NotImplementedError") =>
        {
            caught.leave();
            differing = Some(format!(
                "First {seq_type_name} has no length.    Non-sequence?"
            ));
        }
        Err(caught) => return Err(caught.reraise()),
    }

    if differing.is_none() {
        match try_catch(interp, |interp| py_len(interp, &seq2))? {
            Ok(l) => len2 = l,
            Err(caught)
                if caught.is_builtin("TypeError") || caught.is_builtin("NotImplementedError") =>
            {
                caught.leave();
                differing = Some(format!(
                    "Second {seq_type_name} has no length.    Non-sequence?"
                ));
            }
            Err(caught) => return Err(caught.reraise()),
        }
    }

    if differing.is_none() {
        if py_eq(interp, &seq1, &seq2)? {
            return Ok(Value::none());
        }
        let (r1, r2) = common_shorten_repr_pair(interp, &seq1, &seq2)?;
        let mut diff_text = format!(
            "{}s differ: {r1} != {r2}\n",
            capitalize_ascii(&seq_type_name)
        );

        let min_len = len1.min(len2);
        let mut broke_early = false;
        for i in 0..min_len {
            let idx = Value::int(i as i64);
            let item1 = match try_catch(interp, |interp| interp.eval_index(&seq1, idx.clone()))? {
                Ok(v) => v,
                Err(caught)
                    if caught.is_builtin("TypeError")
                        || caught.is_builtin("IndexError")
                        || caught.is_builtin("NotImplementedError") =>
                {
                    caught.leave();
                    diff_text.push_str(&format!(
                        "\nUnable to index element {i} of first {seq_type_name}\n"
                    ));
                    broke_early = true;
                    break;
                }
                Err(caught) => return Err(caught.reraise()),
            };

            let item2 = match try_catch(interp, |interp| interp.eval_index(&seq2, idx.clone()))? {
                Ok(v) => v,
                Err(caught)
                    if caught.is_builtin("TypeError")
                        || caught.is_builtin("IndexError")
                        || caught.is_builtin("NotImplementedError") =>
                {
                    caught.leave();
                    diff_text.push_str(&format!(
                        "\nUnable to index element {i} of second {seq_type_name}\n"
                    ));
                    broke_early = true;
                    break;
                }
                Err(caught) => return Err(caught.reraise()),
            };

            if py_ne(interp, &item1, &item2)? {
                let (ir1, ir2) = common_shorten_repr_pair(interp, &item1, &item2)?;
                diff_text.push_str(&format!("\nFirst differing element {i}:\n{ir1}\n{ir2}\n"));
                broke_early = true;
                break;
            }
        }

        if !broke_early
            && len1 == len2
            && seq_type.is_none()
            && !type_of(&seq1).is_identical_to(&type_of(&seq2))
        {
            return Ok(Value::none());
        }

        if len1 > len2 {
            diff_text.push_str(&format!(
                "\nFirst {seq_type_name} contains {} additional elements.\n",
                len1 - len2
            ));
            match try_catch(interp, |interp| {
                interp.eval_index(&seq1, Value::int(len2 as i64))
            })? {
                Ok(extra) => {
                    let er = safe_repr_str(interp, &extra, false)?;
                    diff_text.push_str(&format!("First extra element {len2}:\n{er}\n"));
                }
                Err(caught)
                    if caught.is_builtin("TypeError")
                        || caught.is_builtin("IndexError")
                        || caught.is_builtin("NotImplementedError") =>
                {
                    caught.leave();
                    diff_text.push_str(&format!(
                        "Unable to index element {len2} of first {seq_type_name}\n"
                    ));
                }
                Err(caught) => return Err(caught.reraise()),
            }
        } else if len1 < len2 {
            diff_text.push_str(&format!(
                "\nSecond {seq_type_name} contains {} additional elements.\n",
                len2 - len1
            ));
            match try_catch(interp, |interp| {
                interp.eval_index(&seq2, Value::int(len1 as i64))
            })? {
                Ok(extra) => {
                    let er = safe_repr_str(interp, &extra, false)?;
                    diff_text.push_str(&format!("First extra element {len1}:\n{er}\n"));
                }
                Err(caught)
                    if caught.is_builtin("TypeError")
                        || caught.is_builtin("IndexError")
                        || caught.is_builtin("NotImplementedError") =>
                {
                    caught.leave();
                    diff_text.push_str(&format!(
                        "Unable to index element {len1} of second {seq_type_name}\n"
                    ));
                }
                Err(caught) => return Err(caught.reraise()),
            }
        }

        differing = Some(diff_text);
    }

    let standard_msg = Value::string(differing.unwrap_or_default());
    let diff_msg = Value::string(ndiff_pformat(interp, &seq1, &seq2)?);
    let truncated = method(
        interp,
        self_val,
        "_truncateMessage",
        &[standard_msg, diff_msg],
    )?;
    let formatted = method(interp, self_val, "_formatMessage", &[msg, truncated])?;
    fail_with(interp, self_val, formatted)
}

pub(super) fn assert_list_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    list1: Value,
    list2: Value,
    msg: Value,
) -> Result<Value> {
    let list_ty = primitive_type("list")?;
    method_kw(
        interp,
        self_val,
        "assertSequenceEqual",
        &[list1, list2, msg],
        &[("seq_type", list_ty)],
    )
}

pub(super) fn assert_tuple_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    tuple1: Value,
    tuple2: Value,
    msg: Value,
) -> Result<Value> {
    let tuple_ty = primitive_type("tuple")?;
    method_kw(
        interp,
        self_val,
        "assertSequenceEqual",
        &[tuple1, tuple2, msg],
        &[("seq_type", tuple_ty)],
    )
}

pub(super) fn assert_set_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    set1: Value,
    set2: Value,
    msg: Value,
) -> Result<Value> {
    let diff1 = match try_catch(interp, |interp| {
        method(interp, &set1, "difference", std::slice::from_ref(&set2))
    })? {
        Ok(d) => d,
        Err(caught) if caught.is_builtin("TypeError") => {
            let es = str_of(interp, &caught.exc)?;
            caught.leave();
            return fail_with(
                interp,
                self_val,
                Value::string(format!("invalid type when attempting set difference: {es}")),
            );
        }
        Err(caught) if caught.is_builtin("AttributeError") => {
            let es = str_of(interp, &caught.exc)?;
            caught.leave();
            return fail_with(
                interp,
                self_val,
                Value::string(format!(
                    "first argument does not support set difference: {es}"
                )),
            );
        }
        Err(caught) => return Err(caught.reraise()),
    };

    let diff2 = match try_catch(interp, |interp| {
        method(interp, &set2, "difference", std::slice::from_ref(&set1))
    })? {
        Ok(d) => d,
        Err(caught) if caught.is_builtin("TypeError") => {
            let es = str_of(interp, &caught.exc)?;
            caught.leave();
            return fail_with(
                interp,
                self_val,
                Value::string(format!("invalid type when attempting set difference: {es}")),
            );
        }
        Err(caught) if caught.is_builtin("AttributeError") => {
            let es = str_of(interp, &caught.exc)?;
            caught.leave();
            return fail_with(
                interp,
                self_val,
                Value::string(format!(
                    "second argument does not support set difference: {es}"
                )),
            );
        }
        Err(caught) => return Err(caught.reraise()),
    };

    let d1_truthy = truthy(interp, &diff1)?;
    let d2_truthy = truthy(interp, &diff2)?;
    if !d1_truthy && !d2_truthy {
        return Ok(Value::none());
    }

    let mut lines = Vec::new();
    if d1_truthy {
        lines.push("Items in the first set but not the second:".to_string());
        for item in interp.collect_iterable(&diff1)? {
            lines.push(repr_of(interp, &item)?);
        }
    }
    if d2_truthy {
        lines.push("Items in the second set but not the first:".to_string());
        for item in interp.collect_iterable(&diff2)? {
            lines.push(repr_of(interp, &item)?);
        }
    }
    format_and_fail(interp, self_val, msg, lines.join("\n"))
}

pub(super) fn assert_in(
    interp: &mut Interpreter,
    self_val: &Value,
    member: Value,
    container: Value,
    msg: Value,
) -> Result<Value> {
    if !py_contains(interp, &member, &container)? {
        let rm = safe_repr_str(interp, &member, false)?;
        let rc = safe_repr_str(interp, &container, false)?;
        return format_and_fail(interp, self_val, msg, format!("{rm} not found in {rc}"));
    }
    Ok(Value::none())
}

pub(super) fn assert_not_in(
    interp: &mut Interpreter,
    self_val: &Value,
    member: Value,
    container: Value,
    msg: Value,
) -> Result<Value> {
    if py_contains(interp, &member, &container)? {
        let rm = safe_repr_str(interp, &member, false)?;
        let rc = safe_repr_str(interp, &container, false)?;
        return format_and_fail(
            interp,
            self_val,
            msg,
            format!("{rm} unexpectedly found in {rc}"),
        );
    }
    Ok(Value::none())
}

pub(super) fn assert_is(
    interp: &mut Interpreter,
    self_val: &Value,
    expr1: Value,
    expr2: Value,
    msg: Value,
) -> Result<Value> {
    if !expr1.is_identical_to(&expr2) {
        let r1 = safe_repr_str(interp, &expr1, false)?;
        let r2 = safe_repr_str(interp, &expr2, false)?;
        return format_and_fail(interp, self_val, msg, format!("{r1} is not {r2}"));
    }
    Ok(Value::none())
}

pub(super) fn assert_is_not(
    interp: &mut Interpreter,
    self_val: &Value,
    expr1: Value,
    expr2: Value,
    msg: Value,
) -> Result<Value> {
    if expr1.is_identical_to(&expr2) {
        let r1 = safe_repr_str(interp, &expr1, false)?;
        return format_and_fail(
            interp,
            self_val,
            msg,
            format!("unexpectedly identical: {r1}"),
        );
    }
    Ok(Value::none())
}

pub(super) fn assert_dict_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    d1: Value,
    d2: Value,
    msg: Value,
) -> Result<Value> {
    let dict_ty = primitive_type("dict")?;
    let _ = method(
        interp,
        self_val,
        "assertIsInstance",
        &[
            d1.clone(),
            dict_ty.clone(),
            Value::string("First argument is not a dictionary"),
        ],
    )?;
    let _ = method(
        interp,
        self_val,
        "assertIsInstance",
        &[
            d2.clone(),
            dict_ty,
            Value::string("Second argument is not a dictionary"),
        ],
    )?;

    if py_ne(interp, &d1, &d2)? {
        let (r1, r2) = common_shorten_repr_pair(interp, &d1, &d2)?;
        let standard_msg = Value::string(format!("{r1} != {r2}"));
        let diff = Value::string(ndiff_pformat(interp, &d1, &d2)?);
        let truncated = method(interp, self_val, "_truncateMessage", &[standard_msg, diff])?;
        let formatted = method(interp, self_val, "_formatMessage", &[msg, truncated])?;
        return fail_with(interp, self_val, formatted);
    }
    Ok(Value::none())
}

pub(super) fn assert_count_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    first: Value,
    second: Value,
    msg: Value,
) -> Result<Value> {
    let first_seq = Value::list(interp.collect_iterable(&first)?);
    let second_seq = Value::list(interp.collect_iterable(&second)?);

    let collections_mod = interp.load_module("collections")?;
    let counter_cls = interp.get_attr(&collections_mod, "Counter")?;

    let differences = match try_catch(interp, |interp| {
        let c1 = call(
            interp,
            counter_cls.clone(),
            std::slice::from_ref(&first_seq),
        )?;
        let c2 = call(interp, counter_cls, std::slice::from_ref(&second_seq))?;
        Ok((c1, c2))
    })? {
        Ok((c1, c2)) => {
            if py_eq(interp, &c1, &c2)? {
                return Ok(Value::none());
            }
            count_diff_hashable(interp, &first_seq, &second_seq)?
        }
        Err(caught) if caught.is_builtin("TypeError") => {
            caught.leave();
            count_diff_all_purpose(interp, &first_seq, &second_seq)?
        }
        Err(caught) => return Err(caught.reraise()),
    };

    if !differences.is_empty() {
        let mut lines = Vec::with_capacity(differences.len());
        for diff in differences {
            let parts = interp.collect_iterable(&diff)?;
            if parts.len() == 3 {
                let a = str_of(interp, &parts[0])?;
                let b = str_of(interp, &parts[1])?;
                let vr = repr_of(interp, &parts[2])?;
                lines.push(format!("First has {a}, Second has {b}:  {vr}"));
            }
        }
        let standard_msg = Value::string("Element counts were not equal:\n");
        let diff_msg = Value::string(lines.join("\n"));
        let truncated = method(
            interp,
            self_val,
            "_truncateMessage",
            &[standard_msg, diff_msg],
        )?;
        let formatted = method(interp, self_val, "_formatMessage", &[msg, truncated])?;
        return fail_with(interp, self_val, formatted);
    }
    Ok(Value::none())
}

pub(super) fn assert_multiline_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    first: Value,
    second: Value,
    msg: Value,
) -> Result<Value> {
    let str_ty = primitive_type("str")?;
    let _ = method(
        interp,
        self_val,
        "assertIsInstance",
        &[
            first.clone(),
            str_ty.clone(),
            Value::string("First argument is not a string"),
        ],
    )?;
    let _ = method(
        interp,
        self_val,
        "assertIsInstance",
        &[
            second.clone(),
            str_ty,
            Value::string("Second argument is not a string"),
        ],
    )?;

    if py_ne(interp, &first, &second)? {
        let s1 = str_of(interp, &first)?;
        let s2 = str_of(interp, &second)?;
        let threshold = interp.get_attr(self_val, "_diffThreshold")?;
        let len1 = Value::int(s1.chars().count() as i64);
        let len2 = Value::int(s2.chars().count() as i64);
        if py_gt(interp, &len1, &threshold)? || py_gt(interp, &len2, &threshold)? {
            let _ = method(
                interp,
                self_val,
                "_baseAssertEqual",
                &[first.clone(), second.clone(), msg.clone()],
            )?;
        }

        let mut first_pre = s1;
        let mut second_pre = s2;
        if !first_pre.is_empty() && !second_pre.is_empty() {
            if !first_pre.ends_with('\n') || !second_pre.ends_with('\n') {
                first_pre.push('\n');
                second_pre.push('\n');
            }
        } else if !second_pre.is_empty() && !second_pre.ends_with('\n') {
            second_pre.push('\n');
        } else if !first_pre.is_empty() && !first_pre.ends_with('\n') {
            first_pre.push('\n');
        }

        let first_lines = method_kw(
            interp,
            &Value::string(first_pre),
            "splitlines",
            &[],
            &[("keepends", Value::bool_(true))],
        )?;
        let second_lines = method_kw(
            interp,
            &Value::string(second_pre),
            "splitlines",
            &[],
            &[("keepends", Value::bool_(true))],
        )?;

        let (r1, r2) = common_shorten_repr_pair(interp, &first, &second)?;
        let standard_msg = Value::string(format!("{r1} != {r2}"));
        let difflib_mod = interp.load_module("difflib")?;
        let ndiff_iter = method(interp, &difflib_mod, "ndiff", &[first_lines, second_lines])?;
        let mut diff_body = String::from("\n");
        for item in interp.collect_iterable(&ndiff_iter)? {
            diff_body.push_str(&str_of(interp, &item)?);
        }
        let truncated = method(
            interp,
            self_val,
            "_truncateMessage",
            &[standard_msg, Value::string(diff_body)],
        )?;
        let formatted = method(interp, self_val, "_formatMessage", &[msg, truncated])?;
        return fail_with(interp, self_val, formatted);
    }
    Ok(Value::none())
}

pub(super) fn assert_less(
    interp: &mut Interpreter,
    self_val: &Value,
    a: Value,
    b: Value,
    msg: Value,
) -> Result<Value> {
    if !py_lt(interp, &a, &b)? {
        let ra = safe_repr_str(interp, &a, false)?;
        let rb = safe_repr_str(interp, &b, false)?;
        return format_and_fail(interp, self_val, msg, format!("{ra} not less than {rb}"));
    }
    Ok(Value::none())
}

pub(super) fn assert_less_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    a: Value,
    b: Value,
    msg: Value,
) -> Result<Value> {
    if !py_le(interp, &a, &b)? {
        let ra = safe_repr_str(interp, &a, false)?;
        let rb = safe_repr_str(interp, &b, false)?;
        return format_and_fail(
            interp,
            self_val,
            msg,
            format!("{ra} not less than or equal to {rb}"),
        );
    }
    Ok(Value::none())
}

pub(super) fn assert_greater(
    interp: &mut Interpreter,
    self_val: &Value,
    a: Value,
    b: Value,
    msg: Value,
) -> Result<Value> {
    if !py_gt(interp, &a, &b)? {
        let ra = safe_repr_str(interp, &a, false)?;
        let rb = safe_repr_str(interp, &b, false)?;
        return format_and_fail(interp, self_val, msg, format!("{ra} not greater than {rb}"));
    }
    Ok(Value::none())
}

pub(super) fn assert_greater_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    a: Value,
    b: Value,
    msg: Value,
) -> Result<Value> {
    if !py_ge(interp, &a, &b)? {
        let ra = safe_repr_str(interp, &a, false)?;
        let rb = safe_repr_str(interp, &b, false)?;
        return format_and_fail(
            interp,
            self_val,
            msg,
            format!("{ra} not greater than or equal to {rb}"),
        );
    }
    Ok(Value::none())
}

pub(super) fn assert_is_none(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: Value,
    msg: Value,
) -> Result<Value> {
    if !obj.is_none() {
        let r = safe_repr_str(interp, &obj, false)?;
        return format_and_fail(interp, self_val, msg, format!("{r} is not None"));
    }
    Ok(Value::none())
}

pub(super) fn assert_is_not_none(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: Value,
    msg: Value,
) -> Result<Value> {
    if obj.is_none() {
        return format_and_fail(interp, self_val, msg, "unexpectedly None".to_string());
    }
    Ok(Value::none())
}

pub(super) fn assert_is_instance(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: Value,
    cls: Value,
    msg: Value,
) -> Result<Value> {
    if !isinstance(interp, &obj, &cls)? {
        let ro = safe_repr_str(interp, &obj, false)?;
        let rc = repr_of(interp, &cls)?;
        return format_and_fail(
            interp,
            self_val,
            msg,
            format!("{ro} is not an instance of {rc}"),
        );
    }
    Ok(Value::none())
}

pub(super) fn assert_not_is_instance(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: Value,
    cls: Value,
    msg: Value,
) -> Result<Value> {
    if isinstance(interp, &obj, &cls)? {
        let ro = safe_repr_str(interp, &obj, false)?;
        let rc = repr_of(interp, &cls)?;
        return format_and_fail(
            interp,
            self_val,
            msg,
            format!("{ro} is an instance of {rc}"),
        );
    }
    Ok(Value::none())
}

pub(super) fn assert_regex(
    interp: &mut Interpreter,
    self_val: &Value,
    text: Value,
    mut expected_regex: Value,
    msg: Value,
) -> Result<Value> {
    let str_bytes = Value::tuple(vec![primitive_type("str")?, primitive_type("bytes")?]);
    if isinstance(interp, &expected_regex, &str_bytes)? {
        if !truthy(interp, &expected_regex)? {
            return Err(crate::error::PyError::named(
                "AssertionError",
                "expected_regex must not be empty.".to_string(),
            ));
        }
        let re_mod = interp.load_module("re")?;
        expected_regex = method(interp, &re_mod, "compile", &[expected_regex])?;
    }
    let found = method(
        interp,
        &expected_regex,
        "search",
        std::slice::from_ref(&text),
    )?;
    if !truthy(interp, &found)? {
        let pat = interp.get_attr(&expected_regex, "pattern")?;
        let pr = repr_of(interp, &pat)?;
        let tr = repr_of(interp, &text)?;
        return format_and_raise(
            interp,
            self_val,
            msg,
            format!("Regex didn't match: {pr} not found in {tr}"),
        );
    }
    Ok(Value::none())
}

pub(super) fn assert_not_regex(
    interp: &mut Interpreter,
    self_val: &Value,
    text: Value,
    mut unexpected_regex: Value,
    msg: Value,
) -> Result<Value> {
    let str_bytes = Value::tuple(vec![primitive_type("str")?, primitive_type("bytes")?]);
    if isinstance(interp, &unexpected_regex, &str_bytes)? {
        let re_mod = interp.load_module("re")?;
        unexpected_regex = method(interp, &re_mod, "compile", &[unexpected_regex])?;
    }
    let found = method(
        interp,
        &unexpected_regex,
        "search",
        std::slice::from_ref(&text),
    )?;
    if truthy(interp, &found)? {
        let start = method(interp, &found, "start", &[])?;
        let end = method(interp, &found, "end", &[])?;
        let slice_obj = call(
            interp,
            Value::builtin_function("slice"),
            &[start, end, Value::none()],
        )?;
        let matched_sub = interp.eval_index(&text, slice_obj)?;
        let mr = repr_of(interp, &matched_sub)?;
        let pat = interp.get_attr(&unexpected_regex, "pattern")?;
        let pr = repr_of(interp, &pat)?;
        let tr = repr_of(interp, &text)?;
        return format_and_raise(
            interp,
            self_val,
            msg,
            format!("Regex matched: {mr} matches {pr} in {tr}"),
        );
    }
    Ok(Value::none())
}
