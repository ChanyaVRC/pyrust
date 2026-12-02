//! Native Rust implementation of `unittest.case` lifecycle, decorators,
//! context managers (`assertRaises*`, `assertWarns*`, `subTest`),
//! `TestCase` core, `FunctionTestCase`, and module cleanups.

use std::collections::HashSet;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value, ValueKind};

use super::support::{
    CleanupEntry, call, call_expanded, call_kw, descriptor_get_method, exc_type_by_name,
    getattr_bool, getattr_opt, getattr_or, is_type_obj, isinstance, issubclass, make_bare_instance,
    method, method_expanded, primitive_type, py_eq, py_hash, py_id, raise_exc_cls,
    raise_exc_cls_from_none, raise_failure, raise_should_stop, raise_skip_test, repr_of,
    setattr_val, str_of, super_of, truthy, try_catch, type_error, type_of, update_wrapper_attrs,
    value_error, warn_msg, with_cm, with_state, with_state_mut,
};
use super::util::{common_shorten_repr_pair, getattr_name_or_str, strclass_str};

pub(super) const DIFF_OMITTED: &str =
    "\nDiff is %s characters long. Set self.maxDiff to None to see it.";

// ---------------------------------------------------------------------------
// Helpers: _addSkip, _addError, _id, _enter_context, module cleanups
// ---------------------------------------------------------------------------

pub(super) fn add_skip_helper(
    interp: &mut Interpreter,
    result: &Value,
    test_case: &Value,
    reason: Value,
) -> Result<()> {
    if let Some(add_skip) = getattr_opt(interp, result, "addSkip")?
        && !add_skip.is_none()
    {
        let _ = call(interp, add_skip, &[test_case.clone(), reason])?;
    } else {
        warn_msg(
            interp,
            "TestResult has no addSkip method, skips not reported",
            "RuntimeWarning",
            2,
        )?;
        let _ = method(
            interp,
            result,
            "addSuccess",
            std::slice::from_ref(test_case),
        )?;
    }
    Ok(())
}

pub(super) fn add_error_helper(
    interp: &mut Interpreter,
    result: &Value,
    test: &Value,
    exc_info: &Value,
) -> Result<()> {
    if !result.is_none() && !exc_info.is_none() {
        let parts = interp.collect_iterable(exc_info)?;
        let exc_type = parts.first().cloned().unwrap_or_else(Value::none);
        let fail_exc = interp.get_attr(test, "failureException")?;
        if issubclass(interp, &exc_type, &fail_exc)? {
            let _ = method(
                interp,
                result,
                "addFailure",
                &[test.clone(), exc_info.clone()],
            )?;
        } else {
            let _ = method(
                interp,
                result,
                "addError",
                &[test.clone(), exc_info.clone()],
            )?;
        }
    }
    Ok(())
}

pub(super) fn enter_context_helper(
    interp: &mut Interpreter,
    cm: Value,
    addcleanup: Value,
) -> Result<Value> {
    let cls = type_of(&cm);
    let enter = getattr_opt(interp, &cls, "__enter__")?;
    let exit = getattr_opt(interp, &cls, "__exit__")?;
    let (Some(enter), Some(exit)) = (enter, exit) else {
        let mod_val = interp.get_attr(&cls, "__module__")?;
        let qual_val = interp.get_attr(&cls, "__qualname__")?;
        let mod_name = str_of(interp, &mod_val)?;
        let qual_name = str_of(interp, &qual_val)?;
        let msg = format!(
            "'{mod_name}.{qual_name}' object does not support the context manager protocol"
        );
        let type_err = exc_type_by_name("TypeError")?;
        return Err(raise_exc_cls_from_none(
            interp,
            &type_err,
            &[Value::string(msg)],
        )?);
    };
    let res = call(interp, enter, std::slice::from_ref(&cm))?;
    let _ = call(
        interp,
        addcleanup,
        &[exit, cm, Value::none(), Value::none(), Value::none()],
    )?;
    Ok(res)
}

pub(super) fn add_module_cleanup(
    func: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    with_state_mut(|s| {
        s.module_cleanups.push(CleanupEntry {
            func,
            args: args.to_vec(),
            kwargs: kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        });
    })?;
    Ok(Value::none())
}

pub(super) fn enter_module_context(interp: &mut Interpreter, cm: Value) -> Result<Value> {
    let add_fn = Value::builtin_function("unittest.addModuleCleanup");
    enter_context_helper(interp, cm, add_fn)
}

pub(super) fn do_module_cleanups(interp: &mut Interpreter) -> Result<Value> {
    let mut exceptions: Vec<PyError> = Vec::new();
    loop {
        let entry = with_state_mut(|s| s.module_cleanups.pop())?;
        let Some(entry) = entry else {
            break;
        };
        match try_catch(interp, |interp| {
            call_expanded(interp, entry.func, &entry.args, &entry.kwargs)
        })? {
            Ok(_) => {}
            Err(caught) if caught.is_exception() => {
                let err = caught.reraise();
                exceptions.push(err);
            }
            Err(caught) => return Err(caught.reraise()),
        }
    }
    if let Some(first) = exceptions.into_iter().next() {
        return Err(first);
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Decorators: skip, skipIf, skipUnless, expectedFailure
// ---------------------------------------------------------------------------

pub(super) fn skip_fn(interp: &mut Interpreter, reason: Value) -> Result<Value> {
    let types_mod = interp.load_module("types")?;
    let func_type = interp.get_attr(&types_mod, "FunctionType")?;
    if isinstance(interp, &reason, &func_type)? {
        return apply_skip_decorator(interp, Value::string(""), reason);
    }
    let dec_cls = with_state(|s| Rc::clone(&s.skip_decorator_cls))?;
    let dec = make_bare_instance(&dec_cls);
    setattr_val(interp, &dec, "_reason", reason)?;
    Ok(dec)
}

pub(super) fn apply_skip_decorator(
    interp: &mut Interpreter,
    reason: Value,
    mut test_item: Value,
) -> Result<Value> {
    if !is_type_obj(&test_item) {
        let wrapper_cls = with_state(|s| Rc::clone(&s.skip_wrapper_cls))?;
        let wrapper = make_bare_instance(&wrapper_cls);
        setattr_val(interp, &wrapper, "_reason", reason.clone())?;
        setattr_val(interp, &wrapper, "_wrapped", test_item.clone())?;
        update_wrapper_attrs(interp, &wrapper, &test_item)?;
        test_item = wrapper;
    }
    setattr_val(interp, &test_item, "__unittest_skip__", Value::bool_(true))?;
    setattr_val(interp, &test_item, "__unittest_skip_why__", reason)?;
    Ok(test_item)
}

pub(super) fn skip_decorator_call(
    interp: &mut Interpreter,
    self_val: &Value,
    test_item: Value,
) -> Result<Value> {
    let reason = interp.get_attr(self_val, "_reason")?;
    apply_skip_decorator(interp, reason, test_item)
}

pub(super) fn skip_wrapper_call(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let reason = interp.get_attr(self_val, "_reason")?;
    let cls = with_state(|s| Value::py_class(Rc::clone(&s.skip_test_cls)))?;
    Err(raise_exc_cls(interp, &cls, &[reason])?)
}

pub(super) fn skip_wrapper_get(
    interp: &mut Interpreter,
    self_val: &Value,
    obj: &Value,
) -> Result<Value> {
    descriptor_get_method(interp, self_val, obj)
}

pub(super) fn skip_if_fn(
    interp: &mut Interpreter,
    condition: Value,
    reason: Value,
) -> Result<Value> {
    if truthy(interp, &condition)? {
        skip_fn(interp, reason)
    } else {
        Ok(Value::builtin_function("unittest._id"))
    }
}

pub(super) fn skip_unless_fn(
    interp: &mut Interpreter,
    condition: Value,
    reason: Value,
) -> Result<Value> {
    if !truthy(interp, &condition)? {
        skip_fn(interp, reason)
    } else {
        Ok(Value::builtin_function("unittest._id"))
    }
}

pub(super) fn expected_failure_fn(interp: &mut Interpreter, test_item: Value) -> Result<Value> {
    setattr_val(
        interp,
        &test_item,
        "__unittest_expecting_failure__",
        Value::bool_(true),
    )?;
    Ok(test_item)
}

// ---------------------------------------------------------------------------
// _TestPartExecutor & _Outcome
// ---------------------------------------------------------------------------

pub(super) fn test_part_executor_init(
    interp: &mut Interpreter,
    self_val: &Value,
    outcome: Value,
    test_case: Value,
    sub_test: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "outcome", outcome)?;
    setattr_val(interp, self_val, "test_case", test_case)?;
    setattr_val(interp, self_val, "subTest", sub_test)?;
    setattr_val(interp, self_val, "old_success", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn test_part_executor_enter(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let outcome = interp.get_attr(self_val, "outcome")?;
    let old = interp.get_attr(&outcome, "success")?;
    setattr_val(interp, self_val, "old_success", old)?;
    setattr_val(interp, &outcome, "success", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn test_part_executor_exit(
    interp: &mut Interpreter,
    self_val: &Value,
    exc_type: Value,
    exc_val: Value,
    exc_tb: Value,
) -> Result<Value> {
    let outcome = interp.get_attr(self_val, "outcome")?;
    let test_case = interp.get_attr(self_val, "test_case")?;
    let is_subtest_val = interp.get_attr(self_val, "subTest")?;
    let is_subtest = truthy(interp, &is_subtest_val)?;

    let body_res: Result<Value> = (|| {
        if exc_type.is_none() {
            let outcome_ok = interp.get_attr(&outcome, "success")?;
            if is_subtest && truthy(interp, &outcome_ok)? {
                let result = interp.get_attr(&outcome, "result")?;
                let parent_tc = interp.get_attr(&test_case, "test_case")?;
                let _ = method(
                    interp,
                    &result,
                    "addSubTest",
                    &[parent_tc, test_case.clone(), Value::none()],
                )?;
            }
            return Ok(Value::bool_(false));
        }

        let ki_cls = exc_type_by_name("KeyboardInterrupt")?;
        if issubclass(interp, &exc_type, &ki_cls)? {
            return Ok(Value::bool_(false));
        }

        let skip_cls = with_state(|s| Value::py_class(Rc::clone(&s.skip_test_cls)))?;
        if issubclass(interp, &exc_type, &skip_cls)? {
            setattr_val(interp, &outcome, "success", Value::bool_(false))?;
            let result = interp.get_attr(&outcome, "result")?;
            let why = Value::string(str_of(interp, &exc_val)?);
            add_skip_helper(interp, &result, &test_case, why)?;
            return Ok(Value::bool_(true));
        }

        let stop_cls = with_state(|s| Value::py_class(Rc::clone(&s.should_stop_cls)))?;
        if issubclass(interp, &exc_type, &stop_cls)? {
            return Ok(Value::bool_(true));
        }

        let exc_info = Value::tuple(vec![exc_type, exc_val, exc_tb]);
        let expecting_val = interp.get_attr(&outcome, "expecting_failure")?;
        if truthy(interp, &expecting_val)? {
            setattr_val(interp, &outcome, "expectedFailure", exc_info)?;
        } else {
            setattr_val(interp, &outcome, "success", Value::bool_(false))?;
            let result = interp.get_attr(&outcome, "result")?;
            if is_subtest {
                let parent_tc = interp.get_attr(&test_case, "test_case")?;
                let _ = method(
                    interp,
                    &result,
                    "addSubTest",
                    &[parent_tc, test_case.clone(), exc_info],
                )?;
            } else {
                add_error_helper(interp, &result, &test_case, &exc_info)?;
            }
        }
        Ok(Value::bool_(true))
    })();

    // finally: outcome.success = outcome.success and self.old_success
    let cur_success_val = interp.get_attr(&outcome, "success")?;
    let cur_success = truthy(interp, &cur_success_val)?;
    let old_success_val = interp.get_attr(self_val, "old_success")?;
    let old_success = truthy(interp, &old_success_val)?;
    setattr_val(
        interp,
        &outcome,
        "success",
        Value::bool_(cur_success && old_success),
    )?;
    body_res
}

pub(super) fn outcome_init(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
) -> Result<Value> {
    let supports_subtests = super::support::hasattr(interp, &result, "addSubTest")?;
    setattr_val(interp, self_val, "expecting_failure", Value::bool_(false))?;
    setattr_val(interp, self_val, "result", result)?;
    setattr_val(
        interp,
        self_val,
        "result_supports_subtests",
        Value::bool_(supports_subtests),
    )?;
    setattr_val(interp, self_val, "success", Value::bool_(true))?;
    setattr_val(interp, self_val, "expectedFailure", Value::none())?;
    Ok(Value::none())
}

pub(super) fn outcome_test_part_executor(
    interp: &mut Interpreter,
    self_val: &Value,
    test_case: Value,
    sub_test: Value,
) -> Result<Value> {
    let exec_cls = with_state(|s| Value::py_class(Rc::clone(&s.test_part_executor_cls)))?;
    call(interp, exec_cls, &[self_val.clone(), test_case, sub_test])
}

// ---------------------------------------------------------------------------
// _BaseTestCaseContext, _AssertRaisesBaseContext, _AssertRaisesContext,
// _AssertWarnsContext
// ---------------------------------------------------------------------------

fn is_subtype(interp: &mut Interpreter, expected: &Value, basetype: &Value) -> Result<bool> {
    if let ValueKind::Tuple(items) = expected.kind() {
        for item in items.iter() {
            if !is_subtype(interp, item, basetype)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    Ok(is_type_obj(expected) && issubclass(interp, expected, basetype)?)
}

fn collect_warning_classes(expected: &Value, out: &mut Vec<Value>) {
    if let ValueKind::Tuple(items) = expected.kind() {
        for item in items.iter() {
            collect_warning_classes(item, out);
        }
    } else {
        out.push(expected.clone());
    }
}

pub(super) fn base_ctx_init(
    interp: &mut Interpreter,
    self_val: &Value,
    test_case: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "test_case", test_case)?;
    Ok(Value::none())
}

pub(super) fn base_ctx_raise_failure(
    interp: &mut Interpreter,
    self_val: &Value,
    standard_msg: Value,
) -> Result<Value> {
    let tc = interp.get_attr(self_val, "test_case")?;
    let self_msg = interp.get_attr(self_val, "msg")?;
    let formatted = method(interp, &tc, "_formatMessage", &[self_msg, standard_msg])?;
    Err(raise_failure(interp, &tc, formatted)?)
}

pub(super) fn assert_raises_base_init(
    interp: &mut Interpreter,
    self_val: &Value,
    expected: Value,
    test_case: Value,
    expected_regex: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "test_case", test_case)?;
    setattr_val(interp, self_val, "expected", expected)?;
    let compiled_regex = if expected_regex.is_none() {
        Value::none()
    } else {
        let re_mod = interp.load_module("re")?;
        method(interp, &re_mod, "compile", &[expected_regex])?
    };
    setattr_val(interp, self_val, "expected_regex", compiled_regex)?;
    setattr_val(interp, self_val, "obj_name", Value::none())?;
    setattr_val(interp, self_val, "msg", Value::none())?;
    Ok(Value::none())
}

pub(super) fn assert_raises_base_handle(
    interp: &mut Interpreter,
    self_val: &Value,
    name: Value,
    args: Value,
    kwargs: Value,
) -> Result<Value> {
    let expected = interp.get_attr(self_val, "expected")?;
    let base_type = interp.get_attr(self_val, "_base_type")?;
    if !is_subtype(interp, &expected, &base_type)? {
        let name_s = str_of(interp, &name)?;
        let base_str_val = interp.get_attr(self_val, "_base_type_str")?;
        let base_str = str_of(interp, &base_str_val)?;
        return Err(type_error(format!("{name_s}() arg 1 must be {base_str}")));
    }

    let pos_items = interp.collect_iterable(&args)?;
    let mut kw_pairs: Vec<(String, Value)> = Vec::new();
    if let Some(dict) = kwargs.as_dict() {
        for (k, v) in dict.iter() {
            let ks = match k {
                crate::value::PyKey::Str(s) => s.to_string(),
                _ => {
                    let kv = crate::interpreter::key_to_value(k.clone());
                    str_of(interp, &kv)?
                }
            };
            kw_pairs.push((ks, v.clone()));
        }
    }

    if pos_items.is_empty() {
        let mut msg = Value::none();
        let mut remaining_kw = Vec::new();
        for (k, v) in kw_pairs {
            if k == "msg" {
                msg = v;
            } else {
                remaining_kw.push((k, v));
            }
        }
        setattr_val(interp, self_val, "msg", msg)?;
        if let Some((bad_key, _)) = remaining_kw.first() {
            let key_repr = repr_of(interp, &Value::string(bad_key))?;
            return Err(type_error(format!(
                "{key_repr} is an invalid keyword argument for this function"
            )));
        }
        return Ok(self_val.clone());
    }

    let callable_obj = pos_items[0].clone();
    let call_pos = &pos_items[1..];
    let obj_name = getattr_name_or_str(interp, &callable_obj)?;
    setattr_val(interp, self_val, "obj_name", Value::string(obj_name))?;

    let _ = with_cm(interp, self_val, |interp, _| {
        call_expanded(interp, callable_obj, call_pos, &kw_pairs)
    })?;
    Ok(Value::none())
}

pub(super) fn assert_raises_exit(
    interp: &mut Interpreter,
    self_val: &Value,
    exc_type: Value,
    exc_value: Value,
    tb: Value,
) -> Result<Value> {
    let expected = interp.get_attr(self_val, "expected")?;
    if exc_type.is_none() {
        let exc_name = getattr_name_or_str(interp, &expected)?;
        let obj_name = interp.get_attr(self_val, "obj_name")?;
        let std_msg = if truthy(interp, &obj_name)? {
            let on = str_of(interp, &obj_name)?;
            format!("{exc_name} not raised by {on}")
        } else {
            format!("{exc_name} not raised")
        };
        let _ = method(interp, self_val, "_raiseFailure", &[Value::string(std_msg)])?;
        return Ok(Value::bool_(false));
    } else {
        let tb_mod = interp.load_module("traceback")?;
        if let Some(clear_fn) = getattr_opt(interp, &tb_mod, "clear_frames")? {
            let _ = call(interp, clear_fn, &[tb]);
        }
    }

    if !issubclass(interp, &exc_type, &expected)? {
        return Ok(Value::bool_(false));
    }

    let cleaned_exc = if let Some(wtb) = getattr_opt(interp, &exc_value, "with_traceback")? {
        call(interp, wtb, &[Value::none()])?
    } else {
        exc_value.clone()
    };
    setattr_val(interp, self_val, "exception", cleaned_exc)?;

    let expected_regex = interp.get_attr(self_val, "expected_regex")?;
    if expected_regex.is_none() {
        return Ok(Value::bool_(true));
    }

    let exc_str = str_of(interp, &exc_value)?;
    let matched = method(
        interp,
        &expected_regex,
        "search",
        &[Value::string(&exc_str)],
    )?;
    if !truthy(interp, &matched)? {
        let pat_val = interp.get_attr(&expected_regex, "pattern")?;
        let pat = str_of(interp, &pat_val)?;
        let msg = format!("\"{pat}\" does not match \"{exc_str}\"");
        let _ = method(interp, self_val, "_raiseFailure", &[Value::string(msg)])?;
    }
    Ok(Value::bool_(true))
}

pub(super) fn assert_warns_enter(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let sys_mod = interp.load_module("sys")?;
    let modules = interp.get_attr(&sys_mod, "modules")?;
    let mod_vals_iter = method(interp, &modules, "values", &[])?;
    let mod_vals = interp.collect_iterable(&mod_vals_iter)?;
    for v in mod_vals {
        if let Some(reg) = getattr_opt(interp, &v, "__warningregistry__")?
            && truthy(interp, &reg)?
        {
            let _ = setattr_val(
                interp,
                &v,
                "__warningregistry__",
                Value::dict(PyDict::default()),
            );
        }
    }

    let warnings_mod = interp.load_module("warnings")?;
    let catch_fn = interp.get_attr(&warnings_mod, "catch_warnings")?;
    let wm = call_kw(interp, catch_fn, &[], &[("record", Value::bool_(true))])?;
    setattr_val(interp, self_val, "warnings_manager", wm.clone())?;
    let warnings_list = method(interp, &wm, "__enter__", &[])?;
    setattr_val(interp, self_val, "warnings", warnings_list)?;

    let expected = interp.get_attr(self_val, "expected")?;
    let mut cats = Vec::new();
    collect_warning_classes(&expected, &mut cats);
    let simplefilter = interp.get_attr(&warnings_mod, "simplefilter")?;
    for cat in cats {
        let _ = call(
            interp,
            simplefilter.clone(),
            &[Value::string("always"), cat],
        )?;
    }
    Ok(self_val.clone())
}

pub(super) fn assert_warns_exit(
    interp: &mut Interpreter,
    self_val: &Value,
    exc_type: Value,
    exc_value: Value,
    tb: Value,
) -> Result<Value> {
    let wm = interp.get_attr(self_val, "warnings_manager")?;
    let _ = method(interp, &wm, "__exit__", &[exc_type.clone(), exc_value, tb])?;
    if !exc_type.is_none() {
        return Ok(Value::none());
    }

    let expected = interp.get_attr(self_val, "expected")?;
    let exc_name = getattr_name_or_str(interp, &expected)?;
    let expected_regex = interp.get_attr(self_val, "expected_regex")?;
    let warnings_attr = interp.get_attr(self_val, "warnings")?;
    let warnings_list = interp.collect_iterable(&warnings_attr)?;

    let mut first_matching: Option<Value> = None;
    for m in warnings_list {
        let w = interp.get_attr(&m, "message")?;
        if !isinstance(interp, &w, &expected)? {
            continue;
        }
        if first_matching.is_none() {
            first_matching = Some(w.clone());
        }
        if !expected_regex.is_none() {
            let ws = str_of(interp, &w)?;
            let matched = method(interp, &expected_regex, "search", &[Value::string(ws)])?;
            if !truthy(interp, &matched)? {
                continue;
            }
        }
        let filename = interp.get_attr(&m, "filename")?;
        let lineno = interp.get_attr(&m, "lineno")?;
        setattr_val(interp, self_val, "warning", w)?;
        setattr_val(interp, self_val, "filename", filename)?;
        setattr_val(interp, self_val, "lineno", lineno)?;
        return Ok(Value::none());
    }

    if let Some(first_w) = first_matching {
        let pat_val = interp.get_attr(&expected_regex, "pattern")?;
        let pat = str_of(interp, &pat_val)?;
        let ws = str_of(interp, &first_w)?;
        let msg = format!("\"{pat}\" does not match \"{ws}\"");
        let _ = method(interp, self_val, "_raiseFailure", &[Value::string(msg)])?;
        return Ok(Value::none());
    }

    let obj_name = interp.get_attr(self_val, "obj_name")?;
    let std_msg = if truthy(interp, &obj_name)? {
        let on = str_of(interp, &obj_name)?;
        format!("{exc_name} not triggered by {on}")
    } else {
        format!("{exc_name} not triggered")
    };
    let _ = method(interp, self_val, "_raiseFailure", &[Value::string(std_msg)])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// _OrderedChainMap.__iter__
// ---------------------------------------------------------------------------

pub(super) fn ordered_chain_map_iter(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let maps_attr = interp.get_attr(self_val, "maps")?;
    let maps = interp.collect_iterable(&maps_attr)?;
    let seen = Value::set(crate::value::PySet::default());
    let mut ordered = Vec::new();
    for mapping in maps {
        for k in interp.collect_iterable(&mapping)? {
            if !super::support::py_contains(interp, &k, &seen)? {
                let _ = method(interp, &seen, "add", std::slice::from_ref(&k))?;
                ordered.push(k);
            }
        }
    }
    call(
        interp,
        Value::builtin_function("iter"),
        &[Value::list(ordered)],
    )
}

// ---------------------------------------------------------------------------
// TestCase lifecycle & infrastructure
// ---------------------------------------------------------------------------

pub(super) fn test_case_init_subclass(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let cls_val = args
        .first()
        .map(|a| a.value.clone())
        .ok_or_else(|| type_error("TestCase.__init_subclass__() missing cls argument"))?;
    setattr_val(interp, &cls_val, "_classSetupFailed", Value::bool_(false))?;
    setattr_val(interp, &cls_val, "_class_cleanups", Value::list(Vec::new()))?;
    let tc_cls = with_state(|s| Rc::clone(&s.test_case_cls))?;
    let sup = super_of(interp, &tc_cls, &cls_val)?;
    let init_sub = interp.get_attr(&sup, "__init_subclass__")?;
    interp.call_function_expanded(init_sub, &args[1..])
}

pub(super) fn test_case_init(
    interp: &mut Interpreter,
    self_val: &Value,
    method_name: Value,
) -> Result<Value> {
    let method_name_str = str_of(interp, &method_name)?;
    setattr_val(interp, self_val, "_testMethodName", method_name.clone())?;
    setattr_val(interp, self_val, "_outcome", Value::none())?;
    setattr_val(interp, self_val, "_testMethodDoc", Value::string("No test"))?;

    match try_catch(interp, |interp| interp.get_attr(self_val, &method_name_str))? {
        Ok(test_method) => {
            let doc = getattr_or(interp, &test_method, "__doc__", Value::none())?;
            setattr_val(interp, self_val, "_testMethodDoc", doc)?;
        }
        Err(caught) if caught.is_builtin("AttributeError") => {
            caught.leave();
            if method_name_str != "runTest" {
                let cls_val = interp.get_attr(self_val, "__class__")?;
                let cls_str = str_of(interp, &cls_val)?;
                return Err(value_error(format!(
                    "no such test method in {cls_str}: {method_name_str}"
                )));
            }
        }
        Err(caught) => return Err(caught.reraise()),
    }

    setattr_val(interp, self_val, "_cleanups", Value::list(Vec::new()))?;
    setattr_val(interp, self_val, "_subtest", Value::none())?;
    setattr_val(
        interp,
        self_val,
        "_type_equality_funcs",
        Value::dict(PyDict::default()),
    )?;

    let type_funcs = [
        ("dict", "assertDictEqual"),
        ("list", "assertListEqual"),
        ("tuple", "assertTupleEqual"),
        ("set", "assertSetEqual"),
        ("frozenset", "assertSetEqual"),
        ("str", "assertMultiLineEqual"),
    ];
    for (type_name, fn_name) in type_funcs {
        let ty = primitive_type(type_name)?;
        let _ = method(
            interp,
            self_val,
            "addTypeEqualityFunc",
            &[ty, Value::string(fn_name)],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn test_case_add_type_equality_func(
    interp: &mut Interpreter,
    self_val: &Value,
    typeobj: Value,
    function: Value,
) -> Result<Value> {
    let funcs = interp.get_attr(self_val, "_type_equality_funcs")?;
    let _ = method(interp, &funcs, "__setitem__", &[typeobj, function])?;
    Ok(Value::none())
}

pub(super) fn test_case_add_cleanup(
    interp: &mut Interpreter,
    self_val: &Value,
    function: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let cleanups = interp.get_attr(self_val, "_cleanups")?;
    let kw_pairs: Vec<(String, Value)> =
        kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let kw_dict = super::support::dict_from_kw(&kw_pairs)?;
    let entry = Value::tuple(vec![function, Value::tuple(args.to_vec()), kw_dict]);
    let _ = method(interp, &cleanups, "append", &[entry])?;
    Ok(Value::none())
}

pub(super) fn test_case_enter_context(
    interp: &mut Interpreter,
    self_val: &Value,
    cm: Value,
) -> Result<Value> {
    let add_cleanup = interp.get_attr(self_val, "addCleanup")?;
    enter_context_helper(interp, cm, add_cleanup)
}

pub(super) fn test_case_add_class_cleanup(
    interp: &mut Interpreter,
    cls_val: &Value,
    function: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let cleanups = interp.get_attr(cls_val, "_class_cleanups")?;
    let kw_pairs: Vec<(String, Value)> =
        kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let kw_dict = super::support::dict_from_kw(&kw_pairs)?;
    let entry = Value::tuple(vec![function, Value::tuple(args.to_vec()), kw_dict]);
    let _ = method(interp, &cleanups, "append", &[entry])?;
    Ok(Value::none())
}

pub(super) fn test_case_enter_class_context(
    interp: &mut Interpreter,
    cls_val: &Value,
    cm: Value,
) -> Result<Value> {
    let add_cleanup = interp.get_attr(cls_val, "addClassCleanup")?;
    enter_context_helper(interp, cm, add_cleanup)
}

pub(super) fn test_case_default_test_result(interp: &mut Interpreter) -> Result<Value> {
    let cls = with_state(|s| Value::py_class(Rc::clone(&s.test_result_cls)))?;
    call(interp, cls, &[])
}

pub(super) fn test_case_short_description(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let doc = interp.get_attr(self_val, "_testMethodDoc")?;
    if !truthy(interp, &doc)? {
        return Ok(Value::none());
    }
    let s = str_of(interp, &doc)?;
    let first_line = s.trim().split('\n').next().unwrap_or("").trim();
    Ok(Value::string(first_line))
}

pub(super) fn test_case_id(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cls_str = strclass_str(interp, &cls)?;
    let mname_val = interp.get_attr(self_val, "_testMethodName")?;
    let mname = str_of(interp, &mname_val)?;
    Ok(Value::string(format!("{cls_str}.{mname}")))
}

pub(super) fn test_case_eq(
    interp: &mut Interpreter,
    self_val: &Value,
    other: Value,
) -> Result<Value> {
    if !type_of(self_val).is_identical_to(&type_of(&other)) {
        return Ok(Value::not_implemented());
    }
    let a = interp.get_attr(self_val, "_testMethodName")?;
    let b = interp.get_attr(&other, "_testMethodName")?;
    Ok(Value::bool_(py_eq(interp, &a, &b)?))
}

pub(super) fn test_case_hash(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let t = type_of(self_val);
    let m = interp.get_attr(self_val, "_testMethodName")?;
    py_hash(interp, &Value::tuple(vec![t, m]))
}

pub(super) fn test_case_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cls_str = strclass_str(interp, &cls)?;
    let mname_val = interp.get_attr(self_val, "_testMethodName")?;
    let mname = str_of(interp, &mname_val)?;
    Ok(Value::string(format!("{mname} ({cls_str}.{mname})")))
}

pub(super) fn test_case_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cls_str = strclass_str(interp, &cls)?;
    let mname_val = interp.get_attr(self_val, "_testMethodName")?;
    let mname = str_of(interp, &mname_val)?;
    Ok(Value::string(format!("<{cls_str} testMethod={mname}>")))
}

pub(super) fn test_case_subtest(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Option<Value>,
    params: &IndexMap<String, Value>,
) -> Result<Value> {
    let actual_msg = match msg {
        Some(m) => m,
        None => with_state(|s| s.subtest_msg_sentinel.clone())?,
    };
    let kw_pairs: Vec<(String, Value)> =
        params.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let params_dict = super::support::dict_from_kw(&kw_pairs)?;
    let ctx_cls = with_state(|s| Value::py_class(Rc::clone(&s.subtest_context_cls)))?;
    call(
        interp,
        ctx_cls,
        &[self_val.clone(), actual_msg, params_dict],
    )
}

pub(super) fn test_case_add_expected_failure(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
    exc_info: Value,
) -> Result<Value> {
    if let Some(add_ef) = getattr_opt(interp, &result, "addExpectedFailure")? {
        let _ = call(interp, add_ef, &[self_val.clone(), exc_info])?;
    } else {
        warn_msg(
            interp,
            "TestResult has no addExpectedFailure method, reporting as passes",
            "RuntimeWarning",
            2,
        )?;
        let _ = method(
            interp,
            &result,
            "addSuccess",
            std::slice::from_ref(self_val),
        )?;
    }
    Ok(Value::none())
}

pub(super) fn test_case_add_unexpected_success(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
) -> Result<Value> {
    if let Some(add_us) = getattr_opt(interp, &result, "addUnexpectedSuccess")? {
        let _ = call(interp, add_us, std::slice::from_ref(self_val))?;
    } else {
        warn_msg(
            interp,
            "TestResult has no addUnexpectedSuccess method, reporting as failure",
            "RuntimeWarning",
            2,
        )?;
        let us_cls = with_state(|s| Value::py_class(Rc::clone(&s.unexpected_success_cls)))?;
        let exc = call(interp, us_cls.clone(), &[])?;
        let exc_info = Value::tuple(vec![us_cls, exc, Value::none()]);
        let _ = method(interp, &result, "addFailure", &[self_val.clone(), exc_info])?;
    }
    Ok(Value::none())
}

pub(super) fn test_case_add_duration(
    interp: &mut Interpreter,
    self_val: &Value,
    result: Value,
    elapsed: Value,
) -> Result<Value> {
    if let Some(add_dur) = getattr_opt(interp, &result, "addDuration")? {
        let _ = call(interp, add_dur, &[self_val.clone(), elapsed])?;
    } else {
        warn_msg(
            interp,
            "TestResult has no addDuration method",
            "RuntimeWarning",
            2,
        )?;
    }
    Ok(Value::none())
}

pub(super) fn test_case_call_test_method(
    interp: &mut Interpreter,
    test_method: Value,
) -> Result<Value> {
    let ret = call(interp, test_method.clone(), &[])?;
    if !ret.is_none() {
        let ms = str_of(interp, &test_method)?;
        warn_msg(
            interp,
            &format!("It is deprecated to return a value that is not None from a test case ({ms})"),
            "DeprecationWarning",
            3,
        )?;
    }
    Ok(Value::none())
}

pub(super) fn test_case_call_cleanup(
    interp: &mut Interpreter,
    function: Value,
    args: &[Value],
    kwargs: &IndexMap<String, Value>,
) -> Result<Value> {
    let kw: Vec<(String, Value)> = kwargs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let _ = call_expanded(interp, function, args, &kw)?;
    Ok(Value::none())
}

pub(super) fn test_case_run(
    interp: &mut Interpreter,
    self_val: &Value,
    result_arg: Value,
) -> Result<Value> {
    let (result, stop_test_run) = if result_arg.is_none() {
        let res = method(interp, self_val, "defaultTestResult", &[])?;
        let start_run = getattr_opt(interp, &res, "startTestRun")?;
        let stop_run = getattr_opt(interp, &res, "stopTestRun")?;
        if let Some(sr) = start_run
            && !sr.is_none()
        {
            let _ = call(interp, sr, &[])?;
        }
        (res, stop_run.filter(|v| !v.is_none()))
    } else {
        (result_arg, None)
    };

    let _ = method(interp, &result, "startTest", std::slice::from_ref(self_val))?;

    let run_body: Result<()> = (|| {
        let mname_val = interp.get_attr(self_val, "_testMethodName")?;
        let mname = str_of(interp, &mname_val)?;
        let test_method = interp.get_attr(self_val, &mname)?;
        let self_cls = interp.get_attr(self_val, "__class__")?;

        let cls_skip = getattr_bool(interp, &self_cls, "__unittest_skip__", false)?;
        let method_skip = getattr_bool(interp, &test_method, "__unittest_skip__", false)?;
        if cls_skip || method_skip {
            let cls_why = getattr_or(
                interp,
                &self_cls,
                "__unittest_skip_why__",
                Value::string(""),
            )?;
            let why = if truthy(interp, &cls_why)? {
                cls_why
            } else {
                getattr_or(
                    interp,
                    &test_method,
                    "__unittest_skip_why__",
                    Value::string(""),
                )?
            };
            add_skip_helper(interp, &result, self_val, why)?;
            return Ok(());
        }

        let expecting_failure =
            getattr_bool(interp, self_val, "__unittest_expecting_failure__", false)?
                || getattr_bool(
                    interp,
                    &test_method,
                    "__unittest_expecting_failure__",
                    false,
                )?;

        let outcome_cls = with_state(|s| Value::py_class(Rc::clone(&s.outcome_cls)))?;
        let outcome = call(interp, outcome_cls, std::slice::from_ref(&result))?;

        let time_mod = interp.load_module("time")?;
        let perf_counter = interp.get_attr(&time_mod, "perf_counter")?;
        let start_time = call(interp, perf_counter.clone(), &[])?;

        let inner_res: Result<()> = (|| {
            setattr_val(interp, self_val, "_outcome", outcome.clone())?;

            let exec_setup = method(
                interp,
                &outcome,
                "testPartExecutor",
                std::slice::from_ref(self_val),
            )?;
            let _ = with_cm(interp, &exec_setup, |interp, _| {
                method(interp, self_val, "_callSetUp", &[])
            })?;

            let outcome_ok = interp.get_attr(&outcome, "success")?;
            if truthy(interp, &outcome_ok)? {
                setattr_val(
                    interp,
                    &outcome,
                    "expecting_failure",
                    Value::bool_(expecting_failure),
                )?;
                let exec_test = method(
                    interp,
                    &outcome,
                    "testPartExecutor",
                    std::slice::from_ref(self_val),
                )?;
                let _ = with_cm(interp, &exec_test, |interp, _| {
                    method(
                        interp,
                        self_val,
                        "_callTestMethod",
                        std::slice::from_ref(&test_method),
                    )
                })?;
                setattr_val(interp, &outcome, "expecting_failure", Value::bool_(false))?;
                let exec_td = method(
                    interp,
                    &outcome,
                    "testPartExecutor",
                    std::slice::from_ref(self_val),
                )?;
                let _ = with_cm(interp, &exec_td, |interp, _| {
                    method(interp, self_val, "_callTearDown", &[])
                })?;
            }

            let _ = method(interp, self_val, "doCleanups", &[])?;

            let end_time = call(interp, perf_counter, &[])?;
            let elapsed = interp.eval_binary(end_time, BinaryOp::Sub, start_time)?;
            let _ = method(interp, self_val, "_addDuration", &[result.clone(), elapsed])?;

            let outcome_ok = interp.get_attr(&outcome, "success")?;
            if truthy(interp, &outcome_ok)? {
                if expecting_failure {
                    let ef = interp.get_attr(&outcome, "expectedFailure")?;
                    if truthy(interp, &ef)? {
                        let _ = method(
                            interp,
                            self_val,
                            "_addExpectedFailure",
                            &[result.clone(), ef],
                        )?;
                    } else {
                        let _ = method(
                            interp,
                            self_val,
                            "_addUnexpectedSuccess",
                            std::slice::from_ref(&result),
                        )?;
                    }
                } else {
                    let _ = method(
                        interp,
                        &result,
                        "addSuccess",
                        std::slice::from_ref(self_val),
                    )?;
                }
            }
            Ok(())
        })();

        // finally cleanup
        let _ = setattr_val(interp, &outcome, "expectedFailure", Value::none());
        let _ = setattr_val(interp, self_val, "_outcome", Value::none());
        inner_res
    })();

    let stop_res = method(interp, &result, "stopTest", std::slice::from_ref(self_val));
    let stop_run_res = if let Some(sr) = stop_test_run {
        call(interp, sr, &[])
    } else {
        Ok(Value::none())
    };
    run_body?;
    stop_res?;
    stop_run_res?;
    Ok(result)
}

pub(super) fn test_case_do_cleanups(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let outcome = interp.get_attr(self_val, "_outcome")?;
    let outcome = if truthy(interp, &outcome)? {
        outcome
    } else {
        let outcome_cls = with_state(|s| Value::py_class(Rc::clone(&s.outcome_cls)))?;
        call(interp, outcome_cls, &[])?
    };

    let cleanups = interp.get_attr(self_val, "_cleanups")?;
    while truthy(interp, &cleanups)? {
        let item = method(interp, &cleanups, "pop", &[])?;
        let parts = interp.collect_iterable(&item)?;
        if parts.len() != 3 {
            continue;
        }
        let func = parts[0].clone();
        let pos_args = interp.collect_iterable(&parts[1])?;
        let kw_pairs = dict_to_kw_pairs(interp, &parts[2])?;
        let mut call_pos = Vec::with_capacity(1 + pos_args.len());
        call_pos.push(func);
        call_pos.extend(pos_args);

        let exec = method(
            interp,
            &outcome,
            "testPartExecutor",
            std::slice::from_ref(self_val),
        )?;
        let _ = with_cm(interp, &exec, |interp, _| {
            method_expanded(interp, self_val, "_callCleanup", &call_pos, &kw_pairs)
        })?;
    }
    interp.get_attr(&outcome, "success")
}

pub(super) fn test_case_do_class_cleanups(
    interp: &mut Interpreter,
    cls_val: &Value,
) -> Result<Value> {
    let td_excs = Value::list(Vec::new());
    setattr_val(interp, cls_val, "tearDown_exceptions", td_excs.clone())?;
    let cleanups = interp.get_attr(cls_val, "_class_cleanups")?;
    while truthy(interp, &cleanups)? {
        let item = method(interp, &cleanups, "pop", &[])?;
        let parts = interp.collect_iterable(&item)?;
        if parts.len() != 3 {
            continue;
        }
        let func = parts[0].clone();
        let pos_args = interp.collect_iterable(&parts[1])?;
        let kw_pairs = dict_to_kw_pairs(interp, &parts[2])?;
        match try_catch(interp, |interp| {
            call_expanded(interp, func, &pos_args, &kw_pairs)
        })? {
            Ok(_) => {}
            Err(caught) if caught.is_exception() => {
                let info = caught.exc_info(interp);
                caught.leave();
                let _ = method(interp, &td_excs, "append", &[info])?;
            }
            Err(caught) => return Err(caught.reraise()),
        }
    }
    Ok(Value::none())
}

pub(super) fn test_case_debug(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let mname_val = interp.get_attr(self_val, "_testMethodName")?;
    let mname = str_of(interp, &mname_val)?;
    let test_method = interp.get_attr(self_val, &mname)?;
    let self_cls = interp.get_attr(self_val, "__class__")?;

    let cls_skip = getattr_bool(interp, &self_cls, "__unittest_skip__", false)?;
    let method_skip = getattr_bool(interp, &test_method, "__unittest_skip__", false)?;
    if cls_skip || method_skip {
        let cls_why = getattr_or(
            interp,
            &self_cls,
            "__unittest_skip_why__",
            Value::string(""),
        )?;
        let why = if truthy(interp, &cls_why)? {
            cls_why
        } else {
            getattr_or(
                interp,
                &test_method,
                "__unittest_skip_why__",
                Value::string(""),
            )?
        };
        let why_s = str_of(interp, &why)?;
        return Err(raise_skip_test(interp, &why_s)?);
    }

    let _ = method(interp, self_val, "_callSetUp", &[])?;
    let _ = method(interp, self_val, "_callTestMethod", &[test_method])?;
    let _ = method(interp, self_val, "_callTearDown", &[])?;

    let cleanups = interp.get_attr(self_val, "_cleanups")?;
    while truthy(interp, &cleanups)? {
        let item = method(interp, &cleanups, "pop", &[])?;
        let parts = interp.collect_iterable(&item)?;
        if parts.len() != 3 {
            continue;
        }
        let func = parts[0].clone();
        let pos_args = interp.collect_iterable(&parts[1])?;
        let kw_pairs = dict_to_kw_pairs(interp, &parts[2])?;
        let mut call_pos = Vec::with_capacity(1 + pos_args.len());
        call_pos.push(func);
        call_pos.extend(pos_args);
        let _ = method_expanded(interp, self_val, "_callCleanup", &call_pos, &kw_pairs)?;
    }
    Ok(Value::none())
}

pub(super) fn test_case_format_message(
    interp: &mut Interpreter,
    self_val: &Value,
    msg: Value,
    standard_msg: Value,
) -> Result<Value> {
    if !getattr_bool(interp, self_val, "longMessage", true)? {
        return Ok(if truthy(interp, &msg)? {
            msg
        } else {
            standard_msg
        });
    }
    if msg.is_none() {
        return Ok(standard_msg);
    }
    let std_s = str_of(interp, &standard_msg)?;
    let msg_s = str_of(interp, &msg)?;
    Ok(Value::string(format!("{std_s} : {msg_s}")))
}

pub(super) fn test_case_truncate_message(
    interp: &mut Interpreter,
    self_val: &Value,
    message: Value,
    diff: Value,
) -> Result<Value> {
    let msg_s = str_of(interp, &message)?;
    let diff_s = str_of(interp, &diff)?;
    let max_diff = interp.get_attr(self_val, "maxDiff")?;
    if max_diff.is_none() {
        return Ok(Value::string(format!("{msg_s}{diff_s}")));
    }
    let diff_len = diff_s.chars().count();
    let max_val = Value::int(diff_len as i64);
    if super::support::py_le(interp, &max_val, &max_diff)? {
        Ok(Value::string(format!("{msg_s}{diff_s}")))
    } else {
        Ok(Value::string(format!(
            "{msg_s}\nDiff is {diff_len} characters long. Set self.maxDiff to None to see it."
        )))
    }
}

pub(super) fn test_case_get_assert_equality_func(
    interp: &mut Interpreter,
    self_val: &Value,
    first: Value,
    second: Value,
) -> Result<Value> {
    let t1 = type_of(&first);
    let t2 = type_of(&second);
    if t1.is_identical_to(&t2) {
        let funcs = interp.get_attr(self_val, "_type_equality_funcs")?;
        let asserter = method(interp, &funcs, "get", &[t1])?;
        if !asserter.is_none() {
            if let Some(name) = asserter.as_str() {
                return interp.get_attr(self_val, name);
            }
            return Ok(asserter);
        }
    }
    interp.get_attr(self_val, "_baseAssertEqual")
}

pub(super) fn test_case_base_assert_equal(
    interp: &mut Interpreter,
    self_val: &Value,
    first: Value,
    second: Value,
    msg: Value,
) -> Result<Value> {
    if !py_eq(interp, &first, &second)? {
        let (r1, r2) = common_shorten_repr_pair(interp, &first, &second)?;
        let standard_msg = Value::string(format!("{r1} != {r2}"));
        let formatted = method(interp, self_val, "_formatMessage", &[msg, standard_msg])?;
        return Err(raise_failure(interp, self_val, formatted)?);
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// FunctionTestCase
// ---------------------------------------------------------------------------

pub(super) fn function_test_case_init(
    interp: &mut Interpreter,
    self_val: &Value,
    test_func: Value,
    set_up: Value,
    tear_down: Value,
    description: Value,
) -> Result<Value> {
    let ftc_cls = with_state(|s| Rc::clone(&s.function_test_case_cls))?;
    let sup = super_of(interp, &ftc_cls, self_val)?;
    let _ = method(interp, &sup, "__init__", &[])?;
    setattr_val(interp, self_val, "_setUpFunc", set_up)?;
    setattr_val(interp, self_val, "_tearDownFunc", tear_down)?;
    setattr_val(interp, self_val, "_testFunc", test_func)?;
    setattr_val(interp, self_val, "_description", description)?;
    Ok(Value::none())
}

pub(super) fn function_test_case_setup(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let f = interp.get_attr(self_val, "_setUpFunc")?;
    if !f.is_none() {
        let _ = call(interp, f, &[])?;
    }
    Ok(Value::none())
}

pub(super) fn function_test_case_teardown(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let f = interp.get_attr(self_val, "_tearDownFunc")?;
    if !f.is_none() {
        let _ = call(interp, f, &[])?;
    }
    Ok(Value::none())
}

pub(super) fn function_test_case_run_test(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let f = interp.get_attr(self_val, "_testFunc")?;
    let _ = call(interp, f, &[])?;
    Ok(Value::none())
}

pub(super) fn function_test_case_id(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let f = interp.get_attr(self_val, "_testFunc")?;
    interp.get_attr(&f, "__name__")
}

pub(super) fn function_test_case_eq(
    interp: &mut Interpreter,
    self_val: &Value,
    other: Value,
) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    if !isinstance(interp, &other, &cls)? {
        return Ok(Value::not_implemented());
    }
    for attr in ["_setUpFunc", "_tearDownFunc", "_testFunc", "_description"] {
        let a = interp.get_attr(self_val, attr)?;
        let b = interp.get_attr(&other, attr)?;
        if !py_eq(interp, &a, &b)? {
            return Ok(Value::bool_(false));
        }
    }
    Ok(Value::bool_(true))
}

pub(super) fn function_test_case_hash(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let tup = Value::tuple(vec![
        type_of(self_val),
        interp.get_attr(self_val, "_setUpFunc")?,
        interp.get_attr(self_val, "_tearDownFunc")?,
        interp.get_attr(self_val, "_testFunc")?,
        interp.get_attr(self_val, "_description")?,
    ]);
    py_hash(interp, &tup)
}

pub(super) fn function_test_case_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cls_str = strclass_str(interp, &cls)?;
    let f = interp.get_attr(self_val, "_testFunc")?;
    let fname_val = interp.get_attr(&f, "__name__")?;
    let fname = str_of(interp, &fname_val)?;
    Ok(Value::string(format!("{cls_str} ({fname})")))
}

pub(super) fn function_test_case_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cls_str = strclass_str(interp, &cls)?;
    let f = interp.get_attr(self_val, "_testFunc")?;
    let fs = str_of(interp, &f)?;
    Ok(Value::string(format!("<{cls_str} tec={fs}>")))
}

pub(super) fn function_test_case_short_description(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let desc = interp.get_attr(self_val, "_description")?;
    if !desc.is_none() {
        return Ok(desc);
    }
    let f = interp.get_attr(self_val, "_testFunc")?;
    let doc = getattr_or(interp, &f, "__doc__", Value::none())?;
    if !truthy(interp, &doc)? {
        return Ok(Value::none());
    }
    let s = str_of(interp, &doc)?;
    let first = s.split('\n').next().unwrap_or("").trim();
    if first.is_empty() {
        Ok(Value::none())
    } else {
        Ok(Value::string(first))
    }
}

// ---------------------------------------------------------------------------
// _SubTestContext & _SubTest
// ---------------------------------------------------------------------------

pub(super) fn subtest_ctx_init(
    interp: &mut Interpreter,
    self_val: &Value,
    test_case: Value,
    msg: Value,
    params: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "test_case", test_case)?;
    setattr_val(interp, self_val, "msg", msg)?;
    setattr_val(interp, self_val, "params", params)?;
    setattr_val(interp, self_val, "_active", Value::bool_(false))?;
    setattr_val(interp, self_val, "_parent", Value::none())?;
    setattr_val(interp, self_val, "_executor", Value::none())?;
    Ok(Value::none())
}

pub(super) fn subtest_ctx_enter(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let tc = interp.get_attr(self_val, "test_case")?;
    let outcome = interp.get_attr(&tc, "_outcome")?;
    if outcome.is_none() {
        return Ok(Value::none());
    }
    let supports = interp.get_attr(&outcome, "result_supports_subtests")?;
    if !truthy(interp, &supports)? {
        return Ok(Value::none());
    }
    setattr_val(interp, self_val, "_active", Value::bool_(true))?;
    let parent = interp.get_attr(&tc, "_subtest")?;
    setattr_val(interp, self_val, "_parent", parent.clone())?;
    let params = interp.get_attr(self_val, "params")?;
    let params_map = if parent.is_none() {
        let ocm_cls = with_state(|s| Value::py_class(Rc::clone(&s.ordered_chain_map_cls)))?;
        call(interp, ocm_cls, &[params])?
    } else {
        let parent_params = interp.get_attr(&parent, "params")?;
        method(interp, &parent_params, "new_child", &[params])?
    };
    let msg = interp.get_attr(self_val, "msg")?;
    let subtest_cls = with_state(|s| Value::py_class(Rc::clone(&s.subtest_cls)))?;
    let subtest = call(interp, subtest_cls, &[tc.clone(), msg, params_map])?;
    setattr_val(interp, &tc, "_subtest", subtest.clone())?;

    let executor = super::support::method_kw(
        interp,
        &outcome,
        "testPartExecutor",
        &[subtest],
        &[("subTest", Value::bool_(true))],
    )?;
    setattr_val(interp, self_val, "_executor", executor.clone())?;
    let _ = method(interp, &executor, "__enter__", &[])?;
    Ok(Value::none())
}

pub(super) fn subtest_ctx_exit(
    interp: &mut Interpreter,
    self_val: &Value,
    exc_type: Value,
    exc_val: Value,
    exc_tb: Value,
) -> Result<Value> {
    let active_val = interp.get_attr(self_val, "_active")?;
    if !truthy(interp, &active_val)? {
        return Ok(Value::bool_(false));
    }
    let tc = interp.get_attr(self_val, "test_case")?;
    let parent = interp.get_attr(self_val, "_parent")?;

    let body_res: Result<Value> = (|| {
        let executor = interp.get_attr(self_val, "_executor")?;
        let suppress = method(
            interp,
            &executor,
            "__exit__",
            &[exc_type.clone(), exc_val, exc_tb],
        )?;
        if !truthy(interp, &suppress)? && !exc_type.is_none() {
            return Ok(Value::bool_(false));
        }
        let outcome = interp.get_attr(&tc, "_outcome")?;
        let outcome_ok = interp.get_attr(&outcome, "success")?;
        if !truthy(interp, &outcome_ok)? {
            let result = interp.get_attr(&outcome, "result")?;
            if !result.is_none() && getattr_bool(interp, &result, "failfast", false)? {
                return Err(raise_should_stop(interp)?);
            }
        } else {
            let ef_val = interp.get_attr(&outcome, "expectedFailure")?;
            if truthy(interp, &ef_val)? {
                return Err(raise_should_stop(interp)?);
            }
        }
        Ok(Value::bool_(!exc_type.is_none()))
    })();

    let _ = setattr_val(interp, &tc, "_subtest", parent);
    body_res
}

pub(super) fn subtest_init(
    interp: &mut Interpreter,
    self_val: &Value,
    test_case: Value,
    message: Value,
    params: Value,
) -> Result<Value> {
    let sub_cls = with_state(|s| Rc::clone(&s.subtest_cls))?;
    let sup = super_of(interp, &sub_cls, self_val)?;
    let _ = method(interp, &sup, "__init__", &[])?;
    setattr_val(interp, self_val, "_message", message)?;
    setattr_val(interp, self_val, "test_case", test_case.clone())?;
    setattr_val(interp, self_val, "params", params)?;
    let fail_exc = interp.get_attr(&test_case, "failureException")?;
    setattr_val(interp, self_val, "failureException", fail_exc)?;
    Ok(Value::none())
}

pub(super) fn subtest_sub_description(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let sentinel = with_state(|s| s.subtest_msg_sentinel.clone())?;
    let msg = interp.get_attr(self_val, "_message")?;
    let mut parts = Vec::new();
    if !msg.is_identical_to(&sentinel) {
        let ms = str_of(interp, &msg)?;
        parts.push(format!("[{ms}]"));
    }
    let params = interp.get_attr(self_val, "params")?;
    if truthy(interp, &params)? {
        let items_iter = method(interp, &params, "items", &[])?;
        let items = interp.collect_iterable(&items_iter)?;
        let mut p_strs = Vec::new();
        for pair in items {
            let kv = interp.collect_iterable(&pair)?;
            if kv.len() == 2 {
                let k = str_of(interp, &kv[0])?;
                let vr = repr_of(interp, &kv[1])?;
                p_strs.push(format!("{k}={vr}"));
            }
        }
        parts.push(format!("({})", p_strs.join(", ")));
    }
    if parts.is_empty() {
        Ok(Value::string("(<subtest>)"))
    } else {
        Ok(Value::string(parts.join(" ")))
    }
}

pub(super) fn subtest_id(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let tc = interp.get_attr(self_val, "test_case")?;
    let tc_id_val = method(interp, &tc, "id", &[])?;
    let tc_id = str_of(interp, &tc_id_val)?;
    let desc_val = method(interp, self_val, "_subDescription", &[])?;
    let desc = str_of(interp, &desc_val)?;
    Ok(Value::string(format!("{tc_id} {desc}")))
}

pub(super) fn subtest_short_description(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let tc = interp.get_attr(self_val, "test_case")?;
    method(interp, &tc, "shortDescription", &[])
}

pub(super) fn subtest_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let tc = interp.get_attr(self_val, "test_case")?;
    let tc_str = str_of(interp, &tc)?;
    let desc_val = method(interp, self_val, "_subDescription", &[])?;
    let desc = str_of(interp, &desc_val)?;
    Ok(Value::string(format!("{tc_str} {desc}")))
}

/// Convert a Python dict (from stored cleanup entries) into `Vec<(String, Value)>`.
pub(super) fn dict_to_kw_pairs(
    interp: &mut Interpreter,
    dict_val: &Value,
) -> Result<Vec<(String, Value)>> {
    let mut out = Vec::new();
    if let Some(d) = dict_val.as_dict() {
        for (k, v) in d.iter() {
            let ks = match k {
                crate::value::PyKey::Str(s) => s.to_string(),
                _ => {
                    let kv = crate::interpreter::key_to_value(k.clone());
                    str_of(interp, &kv)?
                }
            };
            out.push((ks, v.clone()));
        }
    }
    Ok(out)
}

// Keep unused imports clean
#[allow(dead_code)]
fn _keep_hashset(_: HashSet<i64>, _: fn(&mut Interpreter, &Value) -> Result<Value>) {
    let _ = py_id;
}
