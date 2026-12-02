//! Shared constants, per-interpreter `gil_local!` state, Python interop
//! helpers, formatting/gettext utilities, and exception builders for native
//! `argparse`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_subclass_of, is_stop_iteration_error, lookup_exc_class,
    values_are_identical,
};
use crate::value::{PyClass, PyDict, PyKey, PyModule, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    ClassRc, call, call_kw, compare, getattr_opt, hasattr, int_i64, is_exception, method, repr_of,
    truthy, try_except, type_error, value_error,
};

// ---------------------------------------------------------------------------
// Constants matching CPython 3.12.3 Lib/argparse.py
// ---------------------------------------------------------------------------

pub(super) const VERSION: &str = "1.1";
pub(super) const SUPPRESS: &str = "==SUPPRESS==";
pub(super) const OPTIONAL: &str = "?";
pub(super) const ZERO_OR_MORE: &str = "*";
pub(super) const ONE_OR_MORE: &str = "+";
pub(super) const PARSER: &str = "A...";
pub(super) const REMAINDER: &str = "...";
pub(super) const UNRECOGNIZED_ARGS_ATTR: &str = "_unrecognized_args";

pub(super) const ALL: &[&str] = &[
    "ArgumentParser",
    "ArgumentError",
    "ArgumentTypeError",
    "BooleanOptionalAction",
    "FileType",
    "HelpFormatter",
    "ArgumentDefaultsHelpFormatter",
    "RawDescriptionHelpFormatter",
    "RawTextHelpFormatter",
    "MetavarTypeHelpFormatter",
    "Namespace",
    "Action",
    "ONE_OR_MORE",
    "OPTIONAL",
    "PARSER",
    "REMAINDER",
    "SUPPRESS",
    "ZERO_OR_MORE",
];

// ---------------------------------------------------------------------------
// Per-interpreter state (`gil_local!`)
// ---------------------------------------------------------------------------

pub(super) struct State {
    pub(super) module: Rc<RefCell<PyModule>>,
    pub(super) suppress: Value,
    pub(super) deprecated_default: Value,
    pub(super) argument_error_class: ClassRc,
    pub(super) argument_type_error_class: ClassRc,
    pub(super) help_formatter_class: ClassRc,
    pub(super) metavar_formatter_class: ClassRc,
    pub(super) subactions_iter_class: ClassRc,
    pub(super) choices_pseudo_action_class: ClassRc,
    pub(super) boolean_optional_action_class: ClassRc,
    pub(super) store_action_class: ClassRc,
    pub(super) store_const_action_class: ClassRc,
    pub(super) store_true_action_class: ClassRc,
    pub(super) store_false_action_class: ClassRc,
    pub(super) append_action_class: ClassRc,
    pub(super) append_const_action_class: ClassRc,
    pub(super) count_action_class: ClassRc,
    pub(super) help_action_class: ClassRc,
    pub(super) version_action_class: ClassRc,
    pub(super) sub_parsers_action_class: ClassRc,
    pub(super) extend_action_class: ClassRc,
    pub(super) file_type_class: ClassRc,
    pub(super) namespace_class: ClassRc,
    pub(super) argument_group_class: ClassRc,
    pub(super) mutually_exclusive_group_class: ClassRc,
    pub(super) argument_parser_class: ClassRc,
    pub(super) identity_fn: Value,
    pub(super) whitespace_matcher: Value,
    pub(super) long_break_matcher: Value,
    pub(super) negative_number_matcher: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native methods need the module namespace, canonical sentinel values
//     (`SUPPRESS` and `_deprecated_default` for `is` identity checks), private
//     helper classes (`_Section`, `_MetavarFormatter`, `_SubactionsIter`,
//     `_ChoicesPseudoAction`), class objects for `super(Cls, self)` dispatch,
//     and cached compiled regex patterns (`!Send` `Rc` handles).
// (b) Multi-interpreter / multi-threaded impact: `gil_local!` isolates each
//     interpreter so classes and sentinels never leak across interpreters.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn install_state(state: State) {
    STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

pub(super) fn with_state<R>(f: impl FnOnce(&State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(f)
            .ok_or_else(|| PyError::runtime("argparse: module state is not initialised".into()))
    })
}

pub(super) fn mod_attr(name: &str) -> Result<Option<Value>> {
    with_state(|s| s.module.borrow().get_attr_value(name))
}

pub(super) fn suppress_val() -> Result<Value> {
    with_state(|s| s.suppress.clone())
}

pub(super) fn is_suppress(v: &Value) -> Result<bool> {
    with_state(|s| values_are_identical(v, &s.suppress))
}

pub(super) fn deprecated_default_val() -> Result<Value> {
    with_state(|s| s.deprecated_default.clone())
}

pub(super) fn is_deprecated_default(v: &Value) -> Result<bool> {
    with_state(|s| values_are_identical(v, &s.deprecated_default))
}

pub(super) fn class_of(val: Option<Value>, name: &str) -> Result<ClassRc> {
    match val.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(cls)) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!("argparse: {name} is not a class"))),
    }
}

pub(super) fn set_class_doc(cls: &Rc<RefCell<PyClass>>, doc: &str) {
    cls.borrow_mut()
        .attrs
        .insert("__doc__".to_string(), Value::string(doc));
}

// ---------------------------------------------------------------------------
// Python interop helpers
// ---------------------------------------------------------------------------

pub(super) fn call_expanded(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some(k.clone()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

pub(super) fn method_kw(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_kw(interp, callee, pos, kw)
}

pub(super) fn method_expanded(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call_expanded(interp, callee, pos, kw)
}

pub(super) fn super_method_kw(
    interp: &mut Interpreter,
    cls: ClassRc,
    self_val: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let proxy = call(
        interp,
        Value::builtin_function("super"),
        &[Value::py_class(cls), self_val.clone()],
    )?;
    method_kw(interp, &proxy, name, pos, kw)
}

pub(super) fn super_method_expanded(
    interp: &mut Interpreter,
    cls: ClassRc,
    self_val: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let proxy = call(
        interp,
        Value::builtin_function("super"),
        &[Value::py_class(cls), self_val.clone()],
    )?;
    method_expanded(interp, &proxy, name, pos, kw)
}

pub(super) fn isinstance(interp: &mut Interpreter, obj: &Value, cls: &Value) -> Result<bool> {
    let res = call(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls.clone()],
    )?;
    truthy(interp, &res)
}

pub(super) fn is_str_value(interp: &mut Interpreter, v: &Value) -> Result<bool> {
    match v.kind() {
        ValueKind::Str(_) => Ok(true),
        ValueKind::PyInstance(_) => {
            let str_cls = crate::interpreter::primitive_class_by_name("str")
                .map(Value::py_class)
                .ok_or_else(|| PyError::runtime("missing str class".into()))?;
            isinstance(interp, v, &str_cls)
        }
        _ => Ok(false),
    }
}

pub(super) fn is_tuple_value(interp: &mut Interpreter, v: &Value) -> Result<bool> {
    match v.kind() {
        ValueKind::Tuple(_) => Ok(true),
        ValueKind::PyInstance(_) => {
            let tuple_cls = crate::interpreter::primitive_class_by_name("tuple")
                .map(Value::py_class)
                .ok_or_else(|| PyError::runtime("missing tuple class".into()))?;
            isinstance(interp, v, &tuple_cls)
        }
        _ => Ok(false),
    }
}

pub(super) fn is_callable(interp: &mut Interpreter, v: &Value) -> Result<bool> {
    let res = call(
        interp,
        Value::builtin_function("callable"),
        std::slice::from_ref(v),
    )?;
    truthy(interp, &res)
}

pub(super) fn str_text(interp: &mut Interpreter, v: &Value) -> Result<String> {
    if let ValueKind::Str(s) = v.kind() {
        return Ok(s.to_string());
    }
    let s = call(
        interp,
        Value::builtin_function("str"),
        std::slice::from_ref(v),
    )?;
    match s.kind() {
        ValueKind::Str(t) => Ok(t.to_string()),
        _ => Ok(String::new()),
    }
}

pub(super) fn delattr(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<()> {
    call(
        interp,
        Value::builtin_function("delattr"),
        &[obj.clone(), Value::string(name)],
    )?;
    Ok(())
}

pub(super) fn py_len(interp: &mut Interpreter, obj: &Value) -> Result<usize> {
    let n = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(obj),
    )?;
    let i = int_i64(&n).unwrap_or(0);
    Ok(if i < 0 { 0 } else { i as usize })
}

pub(super) fn attr_str(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<String> {
    let val = interp.get_attr(obj, name)?;
    str_text(interp, &val)
}

pub(super) fn iter_to_vec(interp: &mut Interpreter, iterable: &Value) -> Result<Vec<Value>> {
    match iterable.kind() {
        ValueKind::List(r) => return Ok(r.clone()),
        ValueKind::Tuple(r) => return Ok(r.to_vec()),
        _ => {}
    }
    let it = call(
        interp,
        Value::builtin_function("iter"),
        std::slice::from_ref(iterable),
    )?;
    let next_fn = Value::builtin_function("next");
    let mut out = Vec::new();
    loop {
        match call(interp, next_fn.clone(), std::slice::from_ref(&it)) {
            Ok(item) => out.push(item),
            Err(err) if is_stop_iteration_error(&err) => break,
            Err(err) => return Err(err),
        }
    }
    Ok(out)
}

pub(super) fn dict_from_pairs(pairs: &[(&str, Value)]) -> Value {
    let mut d = PyDict::default();
    for (k, v) in pairs {
        d.insert(PyKey::str_from(k), v.clone());
    }
    Value::dict(d)
}

pub(super) fn class_name_of(interp: &mut Interpreter, obj: &Value) -> Result<String> {
    let ty = call(
        interp,
        Value::builtin_function("type"),
        std::slice::from_ref(obj),
    )?;
    let name = interp.get_attr(&ty, "__name__")?;
    str_text(interp, &name)
}

pub(super) fn is_exc_class(interp: &mut Interpreter, err: &PyError, class: &ClassRc) -> bool {
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    let ValueKind::PyInstance(instance) = exc.kind() else {
        return false;
    };
    let exc_class = Rc::clone(&instance.borrow().class);
    class_is_subclass_of(&exc_class, class)
}

pub(super) fn try_except_class<T>(
    interp: &mut Interpreter,
    class: &ClassRc,
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, PyError>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match f(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    if !is_exc_class(interp, &error, class) {
        return Err(error);
    }
    pyrust_core::reset_captured_error_frames();
    for frame in saved.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
    Ok(Err(error))
}

pub(super) fn try_except_names<T>(
    interp: &mut Interpreter,
    names: &[&str],
    f: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, PyError>> {
    let saved = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match f(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    if !names.iter().any(|name| is_exception(interp, &error, name)) {
        return Err(error);
    }
    pyrust_core::reset_captured_error_frames();
    for frame in saved.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
    Ok(Err(error))
}

// ---------------------------------------------------------------------------
// Localization (`_`, `ngettext`) and `%` formatting
// ---------------------------------------------------------------------------

pub(super) fn gettext(interp: &mut Interpreter, msg: &str) -> Result<String> {
    if let Some(f) = mod_attr("_")? {
        let res = call(interp, f, &[Value::string(msg)])?;
        return str_text(interp, &res);
    }
    Ok(msg.to_string())
}

pub(super) fn gettext_val(interp: &mut Interpreter, val: &Value) -> Result<Value> {
    if let Some(f) = mod_attr("_")? {
        return call(interp, f, std::slice::from_ref(val));
    }
    Ok(val.clone())
}

pub(super) fn ngettext(
    interp: &mut Interpreter,
    singular: &str,
    plural: &str,
    n: Value,
) -> Result<String> {
    if let Some(f) = mod_attr("ngettext")? {
        let res = call(
            interp,
            f,
            &[Value::string(singular), Value::string(plural), n],
        )?;
        return str_text(interp, &res);
    }
    let eq_one = compare(interp, &n, BinaryOp::Eq, &Value::int(1))?;
    Ok(if eq_one {
        singular.to_string()
    } else {
        plural.to_string()
    })
}

pub(super) fn format_mapping(
    interp: &mut Interpreter,
    template: &str,
    mapping: Value,
) -> Result<String> {
    if !template.contains('%') {
        return Ok(template.to_string());
    }
    let res = match try_except(interp, "TypeError", |interp| {
        interp.eval_binary(Value::string(template), BinaryOp::Mod, mapping.clone())
    })? {
        Ok(v) => v,
        Err(err) => {
            if !template.replace("%%", "").contains("%(") {
                interp.eval_binary(
                    Value::string(template),
                    BinaryOp::Mod,
                    Value::tuple(Vec::new()),
                )?
            } else {
                return Err(err);
            }
        }
    };
    str_text(interp, &res)
}

pub(super) fn format_percent(
    interp: &mut Interpreter,
    template: &str,
    rhs: Value,
) -> Result<String> {
    let res = interp.eval_binary(Value::string(template), BinaryOp::Mod, rhs)?;
    str_text(interp, &res)
}

// ---------------------------------------------------------------------------
// Warnings & argparse exceptions
// ---------------------------------------------------------------------------

pub(super) fn warn_deprecated(interp: &mut Interpreter, message: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".into()))?;
    // Native functions push no Python frame, so stacklevel=1 targets the caller.
    call(
        interp,
        warn,
        &[Value::string(message), category, Value::int(1)],
    )?;
    Ok(())
}

pub(super) fn warn_default(interp: &mut Interpreter, message: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    call(interp, warn, &[Value::string(message)])?;
    Ok(())
}

pub(super) fn raise_argument_error(
    interp: &mut Interpreter,
    argument: Value,
    message: &str,
) -> PyError {
    let cls = match with_state(|s| Rc::clone(&s.argument_error_class)) {
        Ok(c) => c,
        Err(e) => return e,
    };
    match call(
        interp,
        Value::py_class(cls),
        &[argument, Value::string(message)],
    ) {
        Ok(exc) => PyError::raised(exc),
        Err(e) => e,
    }
}

pub(super) fn raise_argument_type_error(interp: &mut Interpreter, message: &str) -> PyError {
    let cls = match with_state(|s| Rc::clone(&s.argument_type_error_class)) {
        Ok(c) => c,
        Err(e) => return e,
    };
    match call(interp, Value::py_class(cls), &[Value::string(message)]) {
        Ok(exc) => PyError::raised(exc),
        Err(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Shared module helpers (`_copy_items`, `_get_action_name`)
// ---------------------------------------------------------------------------

pub(super) fn copy_items(interp: &mut Interpreter, items: &Value) -> Result<Value> {
    if items.is_none() {
        return Ok(Value::list(Vec::new()));
    }
    if let ValueKind::List(r) = items.kind() {
        return Ok(Value::list(r.clone()));
    }
    let copy_mod = interp.load_module("copy")?;
    method(interp, &copy_mod, "copy", std::slice::from_ref(items))
}

pub(super) fn get_action_name(interp: &mut Interpreter, argument: &Value) -> Result<Value> {
    if argument.is_none() {
        return Ok(Value::none());
    }
    let option_strings = interp.get_attr(argument, "option_strings")?;
    if truthy(interp, &option_strings)? {
        let items = iter_to_vec(interp, &option_strings)?;
        let mut parts = Vec::with_capacity(items.len());
        for item in items {
            parts.push(str_text(interp, &item)?);
        }
        return Ok(Value::string(parts.join("/")));
    }
    let metavar = interp.get_attr(argument, "metavar")?;
    if !metavar.is_none() && !is_suppress(&metavar)? {
        let eq_suppress = compare(interp, &metavar, BinaryOp::Eq, &suppress_val()?)?;
        if !eq_suppress {
            return Ok(metavar);
        }
    }
    let dest = interp.get_attr(argument, "dest")?;
    if !dest.is_none() && !is_suppress(&dest)? {
        let eq_suppress = compare(interp, &dest, BinaryOp::Eq, &suppress_val()?)?;
        if !eq_suppress {
            return Ok(dest);
        }
    }
    let choices = interp.get_attr(argument, "choices")?;
    if truthy(interp, &choices)? {
        let items = iter_to_vec(interp, &choices)?;
        let mut parts = Vec::with_capacity(items.len());
        for item in items {
            parts.push(str_text(interp, &item)?);
        }
        return Ok(Value::string(format!("{{{}}}", parts.join(","))));
    }
    Ok(Value::none())
}
