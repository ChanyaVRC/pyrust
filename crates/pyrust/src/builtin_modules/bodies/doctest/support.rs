//! Shared helpers, per-interpreter `gil_local!` state, option flags, and
//! utility functions for the native Rust `doctest` module.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, class_is_subclass_of, lookup_exc_class, object_class_singleton,
    primitive_class_by_name, value_class, values_are_identical,
};
use crate::value::{PyDict, PyKey, Value, ValueKind};

pub(super) use crate::builtin_modules::bz2::support::{
    ClassRc, call, call_kw, getattr_opt, hasattr, method, repr_of, truthy, type_error, value_error,
};

// ---------------------------------------------------------------------------
// Public `__all__` and option-flag constants matching CPython 3.12.3
// ---------------------------------------------------------------------------

pub(super) const ALL: &[&str] = &[
    // 0. Option Flags
    "register_optionflag",
    "DONT_ACCEPT_TRUE_FOR_1",
    "DONT_ACCEPT_BLANKLINE",
    "NORMALIZE_WHITESPACE",
    "ELLIPSIS",
    "SKIP",
    "IGNORE_EXCEPTION_DETAIL",
    "COMPARISON_FLAGS",
    "REPORT_UDIFF",
    "REPORT_CDIFF",
    "REPORT_NDIFF",
    "REPORT_ONLY_FIRST_FAILURE",
    "REPORTING_FLAGS",
    "FAIL_FAST",
    // 2. Example & DocTest
    "Example",
    "DocTest",
    // 3. Doctest Parser
    "DocTestParser",
    // 4. Doctest Finder
    "DocTestFinder",
    // 5. Doctest Runner
    "DocTestRunner",
    "OutputChecker",
    "DocTestFailure",
    "UnexpectedException",
    "DebugRunner",
    // 6. Test Functions
    "testmod",
    "testfile",
    "run_docstring_examples",
    // 7. Unittest Support
    "DocTestSuite",
    "DocFileSuite",
    "set_unittest_reportflags",
    // 8. Debugging Support
    "script_from_examples",
    "testsource",
    "debug_src",
    "debug",
];

pub(super) const DONT_ACCEPT_TRUE_FOR_1: i64 = 1 << 0;
pub(super) const DONT_ACCEPT_BLANKLINE: i64 = 1 << 1;
pub(super) const NORMALIZE_WHITESPACE: i64 = 1 << 2;
pub(super) const ELLIPSIS: i64 = 1 << 3;
pub(super) const SKIP: i64 = 1 << 4;
pub(super) const IGNORE_EXCEPTION_DETAIL: i64 = 1 << 5;
pub(super) const COMPARISON_FLAGS: i64 = DONT_ACCEPT_TRUE_FOR_1
    | DONT_ACCEPT_BLANKLINE
    | NORMALIZE_WHITESPACE
    | ELLIPSIS
    | SKIP
    | IGNORE_EXCEPTION_DETAIL;

pub(super) const REPORT_UDIFF: i64 = 1 << 6;
pub(super) const REPORT_CDIFF: i64 = 1 << 7;
pub(super) const REPORT_NDIFF: i64 = 1 << 8;
pub(super) const REPORT_ONLY_FIRST_FAILURE: i64 = 1 << 9;
pub(super) const FAIL_FAST: i64 = 1 << 10;
pub(super) const REPORTING_FLAGS: i64 =
    REPORT_UDIFF | REPORT_CDIFF | REPORT_NDIFF | REPORT_ONLY_FIRST_FAILURE | FAIL_FAST;

pub(super) const BLANKLINE_MARKER: &str = "<BLANKLINE>";
pub(super) const ELLIPSIS_MARKER: &str = "...";

pub(super) const STANDARD_OPTION_FLAGS: &[(&str, i64)] = &[
    ("DONT_ACCEPT_TRUE_FOR_1", DONT_ACCEPT_TRUE_FOR_1),
    ("DONT_ACCEPT_BLANKLINE", DONT_ACCEPT_BLANKLINE),
    ("NORMALIZE_WHITESPACE", NORMALIZE_WHITESPACE),
    ("ELLIPSIS", ELLIPSIS),
    ("SKIP", SKIP),
    ("IGNORE_EXCEPTION_DETAIL", IGNORE_EXCEPTION_DETAIL),
    ("REPORT_UDIFF", REPORT_UDIFF),
    ("REPORT_CDIFF", REPORT_CDIFF),
    ("REPORT_NDIFF", REPORT_NDIFF),
    ("REPORT_ONLY_FIRST_FAILURE", REPORT_ONLY_FIRST_FAILURE),
    ("FAIL_FAST", FAIL_FAST),
];

// ---------------------------------------------------------------------------
// Per-interpreter state (`gil_local!`)
// ---------------------------------------------------------------------------

pub(super) struct State {
    // Classes
    pub(super) example_cls: ClassRc,
    pub(super) doctest_cls: ClassRc,
    pub(super) parser_cls: ClassRc,
    pub(super) finder_cls: ClassRc,
    pub(super) runner_cls: ClassRc,
    pub(super) checker_cls: ClassRc,
    pub(super) failure_cls: ClassRc,
    pub(super) unexpected_exc_cls: ClassRc,
    pub(super) debug_runner_cls: ClassRc,
    pub(super) spoof_out_cls: ClassRc,
    pub(super) redirecting_pdb_cls: ClassRc,
    pub(super) encoding_writer_cls: ClassRc,
    pub(super) testcase_cls: ClassRc,
    pub(super) skip_testcase_cls: ClassRc,
    pub(super) docfile_case_cls: ClassRc,
    pub(super) doctest_suite_cls: ClassRc,
    // Namedtuple & shared instances
    pub(super) test_results_cls: Value,
    pub(super) default_parser: Value,
    // Live per-interpreter mutable state
    pub(super) optionflags_by_name: Value,
    pub(super) unittest_reportflags: i64,
    pub(super) master: Value,
}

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
            .ok_or_else(|| PyError::runtime("doctest: module state is not initialised".into()))
    })
}

pub(super) fn with_state_mut<R>(f: impl FnOnce(&mut State) -> R) -> Result<R> {
    STATE.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(f)
            .ok_or_else(|| PyError::runtime("doctest: module state is not initialised".into()))
    })
}

// ---------------------------------------------------------------------------
// Class, attribute, and Python protocol helpers
// ---------------------------------------------------------------------------

pub(super) fn class_of(val: Option<Value>, name: &str) -> Result<ClassRc> {
    match val.as_ref().map(Value::kind) {
        Some(ValueKind::PyClass(cls)) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!("doctest: {name} is not a class"))),
    }
}

pub(super) fn set_class_doc(cls: &ClassRc, doc: &str) {
    let mut c = cls.borrow_mut();
    c.attrs.insert("__doc__".to_string(), Value::string(doc));
    c.bump_mutation_version();
}

pub(super) fn set_class_attr(cls: &ClassRc, name: &str, value: Value) {
    let mut c = cls.borrow_mut();
    c.attrs.insert(name.to_string(), value);
    c.bump_mutation_version();
}

pub(super) fn set_class_base(cls: &ClassRc, base: &ClassRc) {
    {
        let mut c = cls.borrow_mut();
        c.base = Some(Rc::clone(base));
        c.extra_bases.clear();
        c.bump_mutation_version();
    }
    base.borrow()
        .subclasses
        .borrow_mut()
        .push(Rc::downgrade(cls));
}

pub(super) fn primitive_type(name: &str) -> Result<Value> {
    if name == "object" {
        return Ok(Value::py_class(object_class_singleton()));
    }
    primitive_class_by_name(name)
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime(format!("doctest: missing builtin type '{name}'")))
}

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
    receiver: &Value,
    name: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let callee = interp.get_attr(receiver, name)?;
    call_kw(interp, callee, pos, kw)
}

pub(super) fn setattr_val(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    val: Value,
) -> Result<()> {
    interp.assign_attr(obj.clone(), name, val)
}

pub(super) fn assertion_error(interp: &mut Interpreter, msg: &str) -> Result<PyError> {
    let cls = lookup_exc_class("AssertionError")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("doctest: missing AssertionError".into()))?;
    raise_exc_cls(interp, &cls, &[Value::string(msg)])
}

pub(super) fn getattr_int(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<i64> {
    let v = interp.get_attr(obj, name)?;
    py_int_val(interp, &v)
}

pub(super) fn getattr_str(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<String> {
    let v = interp.get_attr(obj, name)?;
    str_of(interp, &v)
}

pub(super) fn getattr_expect_str(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
) -> Result<String> {
    let v = interp.get_attr(obj, name)?;
    expect_str(interp, &v)
}

pub(super) fn getattr_truthy(interp: &mut Interpreter, obj: &Value, name: &str) -> Result<bool> {
    let v = interp.get_attr(obj, name)?;
    truthy(interp, &v)
}

pub(super) fn method_truthy(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    args: &[Value],
) -> Result<bool> {
    let v = method(interp, obj, name, args)?;
    truthy(interp, &v)
}

pub(super) fn call_truthy(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<bool> {
    let v = call(interp, callee, args)?;
    truthy(interp, &v)
}

pub(super) fn str_of(interp: &mut Interpreter, val: &Value) -> Result<String> {
    interp.render_value_as_str(val)
}

pub(super) fn type_of(val: &Value) -> Value {
    value_class(val)
}

pub(super) fn is_same_type(a: &Value, b: &Value) -> bool {
    let ta = type_of(a);
    let tb = type_of(b);
    values_are_identical(&ta, &tb)
}

pub(super) fn isinstance(interp: &mut Interpreter, obj: &Value, cls: &Value) -> Result<bool> {
    let r = call(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), cls.clone()],
    )?;
    truthy(interp, &r)
}

pub(super) fn issubclass(interp: &mut Interpreter, cls: &Value, base: &Value) -> Result<bool> {
    let r = call(
        interp,
        Value::builtin_function("issubclass"),
        &[cls.clone(), base.clone()],
    )?;
    truthy(interp, &r)
}

pub(super) fn py_eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let v = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_lt(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    let v = interp.eval_binary(a.clone(), BinaryOp::Lt, b.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_contains(
    interp: &mut Interpreter,
    member: &Value,
    container: &Value,
) -> Result<bool> {
    let v = interp.eval_binary(member.clone(), BinaryOp::In, container.clone())?;
    truthy(interp, &v)
}

pub(super) fn py_len(interp: &mut Interpreter, obj: &Value) -> Result<usize> {
    let v = call(
        interp,
        Value::builtin_function("len"),
        std::slice::from_ref(obj),
    )?;
    match v.kind() {
        ValueKind::Int(n) if n >= 0 => Ok(n as usize),
        _ => Err(value_error("len() returned invalid length")),
    }
}

pub(super) fn py_hash(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    call(
        interp,
        Value::builtin_function("hash"),
        std::slice::from_ref(obj),
    )
}

pub(super) fn py_id(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    call(
        interp,
        Value::builtin_function("id"),
        std::slice::from_ref(obj),
    )
}

pub(super) fn py_int_val(interp: &mut Interpreter, val: &Value) -> Result<i64> {
    match val.kind() {
        ValueKind::Int(n) => Ok(n),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        _ => {
            let n = call(
                interp,
                Value::builtin_function("int"),
                std::slice::from_ref(val),
            )?;
            match n.kind() {
                ValueKind::Int(i) => Ok(i),
                _ => Err(type_error("expected an integer")),
            }
        }
    }
}

pub(super) fn make_test_results(
    interp: &mut Interpreter,
    failed: i64,
    attempted: i64,
) -> Result<Value> {
    let cls = with_state(|s| s.test_results_cls.clone())?;
    call(interp, cls, &[Value::int(failed), Value::int(attempted)])
}

pub(super) fn doctest_module(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("doctest")
}

pub(super) fn get_optionflags_dict(interp: &mut Interpreter) -> Result<Value> {
    if let Ok(m) = doctest_module(interp)
        && let Some(d) = getattr_opt(interp, &m, "OPTIONFLAGS_BY_NAME")?
    {
        return Ok(d);
    }
    with_state(|s| s.optionflags_by_name.clone())
}

pub(super) fn get_unittest_reportflags(interp: &mut Interpreter) -> Result<i64> {
    if let Ok(m) = doctest_module(interp)
        && let Some(v) = getattr_opt(interp, &m, "_unittest_reportflags")?
    {
        return py_int_val(interp, &v);
    }
    with_state(|s| s.unittest_reportflags)
}

pub(super) fn set_unittest_reportflags_value(interp: &mut Interpreter, flags: i64) -> Result<()> {
    with_state_mut(|s| s.unittest_reportflags = flags)?;
    if let Ok(m) = doctest_module(interp) {
        setattr_val(interp, &m, "_unittest_reportflags", Value::int(flags))?;
    }
    Ok(())
}

pub(super) fn get_master(interp: &mut Interpreter) -> Result<Value> {
    if let Ok(m) = doctest_module(interp)
        && let Some(v) = getattr_opt(interp, &m, "master")?
    {
        return Ok(v);
    }
    with_state(|s| s.master.clone())
}

pub(super) fn set_master(interp: &mut Interpreter, val: Value) -> Result<()> {
    with_state_mut(|s| s.master = val.clone())?;
    if let Ok(m) = doctest_module(interp) {
        setattr_val(interp, &m, "master", val)?;
    }
    Ok(())
}

pub(super) fn raise_exc_cls(
    interp: &mut Interpreter,
    exc_cls: &Value,
    args: &[Value],
) -> Result<PyError> {
    let exc = call(interp, exc_cls.clone(), args)?;
    Ok(PyError::raised(exc))
}

pub(super) fn py_print(interp: &mut Interpreter, args: &[Value]) -> Result<()> {
    call(interp, Value::builtin_function("print"), args)?;
    Ok(())
}

pub(super) fn copy_dict_or_new(interp: &mut Interpreter, globs: &Value) -> Result<Value> {
    if globs.is_none() {
        Ok(Value::dict(PyDict::default()))
    } else {
        method(interp, globs, "copy", &[])
    }
}

pub(super) fn expect_str(interp: &mut Interpreter, val: &Value) -> Result<String> {
    if let Some(s) = val.as_str() {
        return Ok(s.to_owned());
    }
    let str_cls = primitive_type("str")?;
    if isinstance(interp, val, &str_cls)? {
        return str_of(interp, val);
    }
    let ty = type_of(val);
    let ty_name = getattr_opt(interp, &ty, "__name__")?
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "object".to_string());
    Err(type_error(format!("expected str, got {ty_name}")))
}

// ---------------------------------------------------------------------------
// Exception catching helper (mirrors unittest/support.rs)
// ---------------------------------------------------------------------------

pub(super) struct CaughtExc {
    pub(super) error: PyError,
    pub(super) exc: Value,
    saved_frames: Option<Vec<pyrust_core::FrameInfo>>,
}

pub(super) fn try_catch<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, CaughtExc>> {
    let saved_frames = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match body(interp) {
        Ok(val) => return Ok(Ok(val)),
        Err(err) => err,
    };
    let Ok(exc) = interp.materialize_pyerror(error.clone()) else {
        return Err(error);
    };
    let catch_lineno = pyrust_core::get_current_vm_line();
    interp.record_caught_exception_traceback(&exc, catch_lineno as u32, false);
    Ok(Err(CaughtExc {
        error,
        exc,
        saved_frames,
    }))
}

impl CaughtExc {
    pub(super) fn exc_type(&self) -> Value {
        match self.exc.kind() {
            ValueKind::PyInstance(instance) => Value::py_class(Rc::clone(&instance.borrow().class)),
            _ => Value::none(),
        }
    }

    pub(super) fn traceback(&self, interp: &mut Interpreter) -> Value {
        interp.exception_traceback_value(&self.exc)
    }

    pub(super) fn exc_info(&self, interp: &mut Interpreter) -> Value {
        let et = self.exc_type();
        let tb = self.traceback(interp);
        Value::tuple(vec![et, self.exc.clone(), tb])
    }

    pub(super) fn is_builtin(&self, name: &str) -> bool {
        let Some(class) = lookup_exc_class(name) else {
            return false;
        };
        match self.exc.kind() {
            ValueKind::PyInstance(instance) => {
                let exc_class = Rc::clone(&instance.borrow().class);
                class_is_subclass_of(&exc_class, &class)
            }
            _ => false,
        }
    }

    pub(super) fn leave(self) {
        pyrust_core::reset_captured_error_frames();
        for frame in self.saved_frames.into_iter().flatten().rev() {
            pyrust_core::record_traceback_frame(frame);
        }
    }

    pub(super) fn reraise(self) -> PyError {
        self.error
    }
}

// ---------------------------------------------------------------------------
// Section 1: Utility functions (CPython 3.12.3 `Lib/doctest.py`)
// ---------------------------------------------------------------------------

/// `_extract_future_flags(globs)`
pub(super) fn extract_future_flags(interp: &mut Interpreter, globs: &Value) -> Result<i64> {
    let future_mod = interp.load_module("__future__")?;
    let all_names_val = interp.get_attr(&future_mod, "all_feature_names")?;
    let all_names = interp.collect_iterable(&all_names_val)?;
    let mut flags: i64 = 0;
    for fname_val in all_names {
        let Some(fname) = fname_val.as_str() else {
            continue;
        };
        let feature = method(interp, globs, "get", &[fname_val.clone(), Value::none()])?;
        if let Some(expected) = getattr_opt(interp, &future_mod, fname)?
            && values_are_identical(&feature, &expected)
        {
            let cf = interp.get_attr(&feature, "compiler_flag")?;
            flags |= py_int_val(interp, &cf)?;
        }
    }
    Ok(flags)
}

/// Internal module normalization where `native_depth` is already adjusted for
/// the fact that native Rust functions do not push Python stack frames.
pub(super) fn normalize_module_native(
    interp: &mut Interpreter,
    module: &Value,
    native_depth: i64,
) -> Result<Value> {
    let inspect_mod = interp.load_module("inspect")?;
    let is_mod = method(
        interp,
        &inspect_mod,
        "ismodule",
        std::slice::from_ref(module),
    )?;
    if truthy(interp, &is_mod)? {
        return Ok(module.clone());
    }
    let str_cls = primitive_type("str")?;
    if isinstance(interp, module, &str_cls)? {
        let empty = Value::dict(PyDict::default());
        let fromlist = Value::list(vec![Value::string("*")]);
        return call(
            interp,
            Value::builtin_function("__import__"),
            &[module.clone(), empty.clone(), empty, fromlist],
        );
    }
    if module.is_none() {
        let sys_mod = interp.load_module("sys")?;
        let modules = interp.get_attr(&sys_mod, "modules")?;
        let mod_name = if let Some(getfmn) = getattr_opt(interp, &sys_mod, "_getframemodulename")? {
            match try_catch(interp, |interp| {
                call(interp, getfmn, &[Value::int(native_depth)])
            })? {
                Ok(name) => Some(name),
                Err(caught) => {
                    if caught.is_builtin("ValueError") || caught.is_builtin("AttributeError") {
                        caught.leave();
                        None
                    } else {
                        return Err(caught.reraise());
                    }
                }
            }
        } else {
            None
        };
        let mod_name = match mod_name {
            Some(n) if !n.is_none() => Some(n),
            _ => {
                if let Some(getframe) = getattr_opt(interp, &sys_mod, "_getframe")? {
                    match try_catch(interp, |interp| {
                        let frame = call(interp, getframe, &[Value::int(native_depth)])?;
                        let f_globals = interp.get_attr(&frame, "f_globals")?;
                        method(
                            interp,
                            &f_globals,
                            "__getitem__",
                            &[Value::string("__name__")],
                        )
                    })? {
                        Ok(n) => Some(n),
                        Err(caught) => {
                            if caught.is_builtin("ValueError")
                                || caught.is_builtin("KeyError")
                                || caught.is_builtin("AttributeError")
                            {
                                caught.leave();
                                None
                            } else {
                                return Err(caught.reraise());
                            }
                        }
                    }
                } else {
                    None
                }
            }
        };
        if let Some(name_val) = mod_name {
            match try_catch(interp, |interp| {
                method(interp, &modules, "__getitem__", &[name_val])
            })? {
                Ok(m) => return Ok(m),
                Err(caught) => {
                    if caught.is_builtin("KeyError") {
                        caught.leave();
                        return Ok(Value::none());
                    }
                    return Err(caught.reraise());
                }
            }
        }
        return Ok(Value::none());
    }
    Err(type_error("Expected a module, string, or None"))
}

/// `_newline_convert(data)` — universal newline conversion (`\r\n` and `\r` -> `\n`).
pub(super) fn newline_convert_str(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

pub(super) fn newline_convert(interp: &mut Interpreter, data: &Value) -> Result<Value> {
    let text = if let Some(s) = data.as_str() {
        s.to_owned()
    } else {
        let bytes_ty = primitive_type("bytes")?;
        let ba_ty = primitive_type("bytearray")?;
        let tup = Value::tuple(vec![bytes_ty, ba_ty]);
        if isinstance(interp, data, &tup)? {
            let decoded = method(interp, data, "decode", &[Value::string("utf-8")])?;
            expect_str(interp, &decoded)?
        } else {
            expect_str(interp, data)?
        }
    };
    Ok(Value::string(newline_convert_str(&text)))
}

/// `_module_relative_path(module, test_path)`
pub(super) fn module_relative_path(
    interp: &mut Interpreter,
    module: &Value,
    test_path: &str,
) -> Result<String> {
    let inspect_mod = interp.load_module("inspect")?;
    let is_mod = method(
        interp,
        &inspect_mod,
        "ismodule",
        std::slice::from_ref(module),
    )?;
    if !truthy(interp, &is_mod)? {
        let r = repr_of(interp, module)?;
        return Err(type_error(format!("Expected a module: {r}")));
    }
    if test_path.starts_with('/') {
        return Err(value_error(
            "Module-relative files may not have absolute paths",
        ));
    }

    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let parts: Vec<Value> = test_path.split('/').map(Value::string).collect();
    let joined_rel = method(interp, &os_path, "join", &parts)?;
    let joined_rel_s = expect_str(interp, &joined_rel)?;

    let basedir: String = if hasattr(interp, module, "__file__")? {
        let mfile = interp.get_attr(module, "__file__")?;
        let split = method(interp, &os_path, "split", &[mfile])?;
        let items = interp.collect_iterable(&split)?;
        expect_str(interp, &items[0])?
    } else {
        let mname = interp.get_attr(module, "__name__")?;
        let mname_s = expect_str(interp, &mname)?;
        if mname_s == "__main__" {
            let sys_mod = interp.load_module("sys")?;
            let argv = interp.get_attr(&sys_mod, "argv")?;
            let argv_items = interp.collect_iterable(&argv)?;
            if !argv_items.is_empty() && argv_items[0].as_str().is_some_and(|s| !s.is_empty()) {
                let split = method(interp, &os_path, "split", &[argv_items[0].clone()])?;
                let items = interp.collect_iterable(&split)?;
                expect_str(interp, &items[0])?
            } else {
                let curdir = interp.get_attr(&os_mod, "curdir")?;
                expect_str(interp, &curdir)?
            }
        } else {
            if let Some(mpath) = getattr_opt(interp, module, "__path__")? {
                let dirs = interp.collect_iterable(&mpath)?;
                for directory in dirs {
                    let full = method(
                        interp,
                        &os_path,
                        "join",
                        &[directory, Value::string(&joined_rel_s)],
                    )?;
                    let exists = method(interp, &os_path, "exists", std::slice::from_ref(&full))?;
                    if truthy(interp, &exists)? {
                        return expect_str(interp, &full);
                    }
                }
            }
            let r = repr_of(interp, &mname)?;
            return Err(value_error(format!(
                "Can't resolve paths relative to the module {r} (it has no __file__)"
            )));
        }
    };

    let full = method(
        interp,
        &os_path,
        "join",
        &[Value::string(&basedir), Value::string(&joined_rel_s)],
    )?;
    expect_str(interp, &full)
}

/// `_load_testfile(filename, package, module_relative, encoding)`
pub(super) fn load_testfile_internal(
    interp: &mut Interpreter,
    filename: &str,
    package: &Value,
    module_relative: bool,
    encoding: &str,
    native_depth: i64,
) -> Result<(String, String)> {
    let mut resolved_filename = filename.to_owned();
    if module_relative {
        let pkg = normalize_module_native(interp, package, native_depth)?;
        resolved_filename = module_relative_path(interp, &pkg, filename)?;
        let mut loader = getattr_opt(interp, &pkg, "__loader__")?.unwrap_or_else(Value::none);
        if loader.is_none()
            && let Some(spec) = getattr_opt(interp, &pkg, "__spec__")?
            && !spec.is_none()
            && let Some(spec_loader) = getattr_opt(interp, &spec, "loader")?
        {
            loader = spec_loader;
        }
        if !loader.is_none() && hasattr(interp, &loader, "get_data")? {
            let raw = method(
                interp,
                &loader,
                "get_data",
                &[Value::string(&resolved_filename)],
            )?;
            let decoded = method(interp, &raw, "decode", &[Value::string(encoding)])?;
            let text = expect_str(interp, &decoded)?;
            return Ok((newline_convert_str(&text), resolved_filename));
        }
    }
    let f = call_kw(
        interp,
        Value::builtin_function("open"),
        &[Value::string(&resolved_filename)],
        &[("encoding", Value::string(encoding))],
    )?;
    let read_res = method(interp, &f, "read", &[]);
    let _ = method(interp, &f, "close", &[]);
    let text_val = read_res?;
    let text = expect_str(interp, &text_val)?;
    Ok((text, resolved_filename))
}

/// `_indent(s, indent=4)` — add `indent` spaces to the start of every non-blank line.
/// Matches `re.sub('(?m)^(?!$)', indent * ' ', s)` exactly.
pub(super) fn indent_str(s: &str, indent: usize) -> String {
    if s.is_empty() {
        return String::new();
    }
    let pad = " ".repeat(indent);
    let mut out = String::with_capacity(s.len() + indent * 4);
    let mut start = 0;
    for (idx, ch) in s.char_indices() {
        if ch == '\n' {
            let line = &s[start..idx];
            if !line.is_empty() {
                out.push_str(&pad);
                out.push_str(line);
            }
            out.push('\n');
            start = idx + 1;
        }
    }
    if start < s.len() {
        let tail = &s[start..];
        if !tail.is_empty() {
            out.push_str(&pad);
            out.push_str(tail);
        }
    }
    out
}

/// `_exception_traceback(exc_info)`
pub(super) fn exception_traceback(interp: &mut Interpreter, exc_info: &Value) -> Result<String> {
    let io_mod = interp.load_module("io")?;
    let stringio_cls = interp.get_attr(&io_mod, "StringIO")?;
    let excout = call(interp, stringio_cls, &[])?;
    let parts = interp.collect_iterable(exc_info)?;
    if parts.len() != 3 {
        return Err(value_error("exc_info must be a 3-tuple"));
    }
    let tb_mod = interp.load_module("traceback")?;
    let print_exc = interp.get_attr(&tb_mod, "print_exception")?;
    call_kw(
        interp,
        print_exc,
        &[parts[0].clone(), parts[1].clone(), parts[2].clone()],
        &[("file", excout.clone())],
    )?;
    let val = method(interp, &excout, "getvalue", &[])?;
    expect_str(interp, &val)
}

/// `_ellipsis_match(want, got)` — worst-case linear-time ellipsis matching.
pub(super) fn ellipsis_match(want: &str, got: &str) -> bool {
    if !want.contains(ELLIPSIS_MARKER) {
        return want == got;
    }

    let mut ws: Vec<&str> = want.split(ELLIPSIS_MARKER).collect();
    debug_assert!(ws.len() >= 2);

    let mut startpos: usize = 0;
    let mut endpos: usize = got.len();

    let first = ws[0];
    if !first.is_empty() {
        if got.starts_with(first) {
            startpos = first.len();
            ws.remove(0);
        } else {
            return false;
        }
    }

    if let Some(&last) = ws.last()
        && !last.is_empty()
    {
        if got.ends_with(last) {
            endpos = endpos.saturating_sub(last.len());
            ws.pop();
        } else {
            return false;
        }
    }

    if startpos > endpos {
        return false;
    }

    for w in ws {
        if w.is_empty() {
            continue;
        }
        match got[startpos..endpos].find(w) {
            Some(rel) => startpos += rel + w.len(),
            None => return false,
        }
    }

    true
}

/// `_comment_line(line)`
pub(super) fn comment_line(line: &str) -> String {
    let trimmed = line.trim_end();
    if !trimmed.is_empty() {
        format!("# {trimmed}")
    } else {
        "#".to_string()
    }
}

/// `_strip_exception_details(msg)`
pub(super) fn strip_exception_details(msg: &str) -> &str {
    let mut start = 0;
    let mut end = msg.len();
    if let Some(i) = msg.find('\n') {
        end = i;
    }
    if let Some(i) = msg[..end].find(':') {
        end = i;
    }
    if let Some(i) = msg[..end].rfind('.') {
        start = i + 1;
    }
    &msg[start..end]
}

// ---------------------------------------------------------------------------
// `_SpoofOut` & `_OutputRedirectingPdb` & `_EncodingWriter` implementations
// ---------------------------------------------------------------------------

pub(super) fn spoof_out_getvalue(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let io_mod = interp.load_module("io")?;
    let stringio_cls = interp.get_attr(&io_mod, "StringIO")?;
    let base_getvalue = interp.get_attr(&stringio_cls, "getvalue")?;
    let res = call(interp, base_getvalue, std::slice::from_ref(self_val))?;
    let mut s = expect_str(interp, &res)?;
    if !s.is_empty() && !s.ends_with('\n') {
        s.push('\n');
    }
    Ok(Value::string(s))
}

pub(super) fn spoof_out_truncate(
    interp: &mut Interpreter,
    self_val: &Value,
    size: Value,
) -> Result<Value> {
    method(interp, self_val, "seek", &[size])?;
    let io_mod = interp.load_module("io")?;
    let stringio_cls = interp.get_attr(&io_mod, "StringIO")?;
    let base_truncate = interp.get_attr(&stringio_cls, "truncate")?;
    call(interp, base_truncate, std::slice::from_ref(self_val))
}

pub(super) fn redirecting_pdb_init(
    interp: &mut Interpreter,
    self_val: &Value,
    out: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "_OutputRedirectingPdb__out", out.clone())?;
    setattr_val(
        interp,
        self_val,
        "_OutputRedirectingPdb__debugger_used",
        Value::bool_(false),
    )?;
    let pdb_mod = interp.load_module("pdb")?;
    let pdb_cls = interp.get_attr(&pdb_mod, "Pdb")?;
    let pdb_init = interp.get_attr(&pdb_cls, "__init__")?;
    call_kw(
        interp,
        pdb_init,
        std::slice::from_ref(self_val),
        &[("stdout", out), ("nosigint", Value::bool_(true))],
    )?;
    setattr_val(interp, self_val, "use_rawinput", Value::int(1))?;
    Ok(Value::none())
}

pub(super) fn redirecting_pdb_set_trace(
    interp: &mut Interpreter,
    self_val: &Value,
    frame: Value,
) -> Result<Value> {
    setattr_val(
        interp,
        self_val,
        "_OutputRedirectingPdb__debugger_used",
        Value::bool_(true),
    )?;
    let frame = if frame.is_none() {
        let sys_mod = interp.load_module("sys")?;
        let getframe = interp.get_attr(&sys_mod, "_getframe")?;
        // Native method has no Python frame; sys._getframe(0) is the caller's frame.
        call(interp, getframe, &[Value::int(0)])?
    } else {
        frame
    };
    let pdb_mod = interp.load_module("pdb")?;
    let pdb_cls = interp.get_attr(&pdb_mod, "Pdb")?;
    let base_set_trace = interp.get_attr(&pdb_cls, "set_trace")?;
    call(interp, base_set_trace, &[self_val.clone(), frame])
}

pub(super) fn redirecting_pdb_set_continue(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let used = interp.get_attr(self_val, "_OutputRedirectingPdb__debugger_used")?;
    if truthy(interp, &used)? {
        let pdb_mod = interp.load_module("pdb")?;
        let pdb_cls = interp.get_attr(&pdb_mod, "Pdb")?;
        let base_set_continue = interp.get_attr(&pdb_cls, "set_continue")?;
        call(interp, base_set_continue, std::slice::from_ref(self_val))?;
    }
    Ok(Value::none())
}

pub(super) fn redirecting_pdb_trace_dispatch(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
) -> Result<Value> {
    let sys_mod = interp.load_module("sys")?;
    let save_stdout = interp.get_attr(&sys_mod, "stdout")?;
    let out = interp.get_attr(self_val, "_OutputRedirectingPdb__out")?;
    setattr_val(interp, &sys_mod, "stdout", out)?;
    let pdb_mod = interp.load_module("pdb")?;
    let pdb_cls = interp.get_attr(&pdb_mod, "Pdb")?;
    let base_td = interp.get_attr(&pdb_cls, "trace_dispatch")?;
    let mut call_args = Vec::with_capacity(args.len() + 1);
    call_args.push(self_val.clone());
    call_args.extend_from_slice(args);
    let res = call(interp, base_td, &call_args);
    let _ = setattr_val(interp, &sys_mod, "stdout", save_stdout);
    res
}

pub(super) fn encoding_writer_init(
    interp: &mut Interpreter,
    self_val: &Value,
    stream: Value,
    encoding: Value,
) -> Result<Value> {
    setattr_val(interp, self_val, "_stream", stream)?;
    setattr_val(interp, self_val, "_encoding", encoding)?;
    Ok(Value::none())
}

pub(super) fn encoding_writer_call(
    interp: &mut Interpreter,
    self_val: &Value,
    s: Value,
) -> Result<Value> {
    let stream = interp.get_attr(self_val, "_stream")?;
    let encoding = interp.get_attr(self_val, "_encoding")?;
    let encoded = method(
        interp,
        &s,
        "encode",
        &[encoding.clone(), Value::string("backslashreplace")],
    )?;
    let decoded = call(interp, Value::builtin_function("str"), &[encoded, encoding])?;
    method(interp, &stream, "write", &[decoded])
}

pub(super) fn build_doctest_dunder_test(test_class_val: Value) -> Result<Value> {
    let d = Value::dict(PyDict::default());
    d.dict_insert(PyKey::str_from("_TestClass"), test_class_val)?;
    d.dict_insert(
        PyKey::str_from("string"),
        Value::string(
            "\n                      Example of a string object, searched as-is.\n                      >>> x = 1; y = 2\n                      >>> x + y, x * y\n                      (3, 2)\n                      ",
        ),
    )?;
    d.dict_insert(
        PyKey::str_from("bool-int equivalence"),
        Value::string(
            "\n                                    In 2.2, boolean expressions displayed\n                                    0 or 1.  By default, we still accept\n                                    them.  This can be disabled by passing\n                                    DONT_ACCEPT_TRUE_FOR_1 to the new\n                                    optionflags argument.\n                                    >>> 4 == 4\n                                    1\n                                    >>> 4 == 4\n                                    True\n                                    >>> 4 > 4\n                                    0\n                                    >>> 4 > 4\n                                    False\n                                    ",
        ),
    )?;
    d.dict_insert(
        PyKey::str_from("blank lines"),
        Value::string(
            "\n                Blank lines can be marked with <BLANKLINE>:\n                    >>> print('foo\\n\\nbar\\n')\n                    foo\n                    <BLANKLINE>\n                    bar\n                    <BLANKLINE>\n            ",
        ),
    )?;
    d.dict_insert(
        PyKey::str_from("ellipsis"),
        Value::string(
            "\n                If the ellipsis flag is used, then '...' can be used to\n                elide substrings in the desired output:\n                    >>> print(list(range(1000))) #doctest: +ELLIPSIS\n                    [0, 1, 2, ..., 999]\n            ",
        ),
    )?;
    d.dict_insert(
        PyKey::str_from("whitespace normalization"),
        Value::string(
            "\n                If the whitespace normalization flag is used, then\n                differences in whitespace are ignored.\n                    >>> print(list(range(30))) #doctest: +NORMALIZE_WHITESPACE\n                    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14,\n                     15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,\n                     27, 28, 29]\n            ",
        ),
    )?;
    Ok(d)
}
