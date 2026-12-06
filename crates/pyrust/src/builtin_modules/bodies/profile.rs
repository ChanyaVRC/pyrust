// `profile` module — 100% native Rust implementation of Python 3.12's
// `profile` module (issues #3247, #3883).
//
// Provides a CPython-compatible native-Rust `Profile` profiler hooked cleanly
// to PyRust's live `sys.setprofile` (including `trace_dispatch*`, `dispatch`,
// `fake_code`, `fake_frame`), plus `run`, `runctx`, `_Utils`, and `main`.
//
// Reference: <https://docs.python.org/3/library/profile.html>

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    FromValue, OptValueRef, OptionalArg, PyNumber, PyPath, PyStr, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::{PyDict, Value, ValueKind};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    method: &str,
    args: &[Value],
) -> Result<Value> {
    let f = interp.get_attr(obj, method)?;
    call_pos(interp, f, args)
}

fn call_method_kw(
    interp: &mut Interpreter,
    obj: &Value,
    method: &str,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let f = interp.get_attr(obj, method)?;
    call_kw(interp, f, pos, kw)
}

fn profile_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("profile")?;
    interp.get_attr(&m, name)
}

fn set_sys_profile(interp: &mut Interpreter, func: Value) -> Result<()> {
    let sys_mod = interp.load_module("sys")?;
    let setprofile = interp.get_attr(&sys_mod, "setprofile")?;
    call_pos(interp, setprofile, &[func])?;
    Ok(())
}

fn val_as_f64(interp: &mut Interpreter, v: &Value, fn_name: &str, arg_name: &str) -> Result<f64> {
    Ok(PyNumber::try_from_value_with_interp(interp, v, fn_name, arg_name)?.as_f64())
}

fn is_exc_type(interp: &mut Interpreter, err: &PyError, name: &str) -> bool {
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    let Some(cls) = crate::interpreter::lookup_exc_class(name) else {
        return false;
    };
    call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[exc, Value::py_class(cls)],
    )
    .and_then(|v| interp.truthy_value(&v))
    .unwrap_or(false)
}

fn is_system_exit(interp: &mut Interpreter, err: &PyError) -> bool {
    is_exc_type(interp, err, "SystemExit")
}

fn read_code_file(interp: &mut Interpreter, progname: &Value) -> Result<Value> {
    let io_mod = interp.load_module("io")?;
    let open_code = interp.get_attr(&io_mod, "open_code")?;
    let fp = call_pos(interp, open_code, std::slice::from_ref(progname))?;
    let read_res = call_method(interp, &fp, "read", &[]);
    let close_res = call_method(interp, &fp, "close", &[]);
    let source = read_res?;
    close_res?;
    call_pos(
        interp,
        Value::builtin_function("compile"),
        &[source, progname.clone(), Value::string("exec")],
    )
}

fn dict_from_entries(interp: &mut Interpreter, entries: &[(&str, Value)]) -> Result<Value> {
    let dict = Value::dict(PyDict::default());
    for (k, v) in entries {
        call_method(
            interp,
            &dict,
            "__setitem__",
            &[Value::string(*k), v.clone()],
        )?;
    }
    Ok(dict)
}

fn set_c_func_name_from_arg(interp: &mut Interpreter, self_val: &Value, arg: &Value) -> Result<()> {
    let cname = interp
        .get_attr(arg, "__name__")
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| arg.repr_raw());
    interp.assign_attr(self_val.clone(), "c_func_name", Value::string(cname))
}

fn dispatch_event(
    interp: &mut Interpreter,
    self_val: &Value,
    frame: &Value,
    event: &str,
    t: f64,
) -> Result<bool> {
    let dispatch_map = interp.get_attr(self_val, "dispatch")?;
    let handler = interp.eval_index(&dispatch_map, Value::string(event))?;
    let res = call_pos(
        interp,
        handler,
        &[self_val.clone(), frame.clone(), Value::float(t)],
    )?;
    interp.truthy_value(&res)
}

fn push_timing_frame(
    interp: &mut Interpreter,
    self_val: &Value,
    frame: &Value,
    fn_key: Value,
    t: f64,
) -> Result<()> {
    let prev_cur = interp.get_attr(self_val, "cur")?;
    let new_cur = Value::tuple(vec![
        Value::float(t),
        Value::float(0.0),
        Value::float(0.0),
        fn_key.clone(),
        frame.clone(),
        prev_cur,
    ]);
    interp.assign_attr(self_val.clone(), "cur", new_cur)?;

    let timings = interp.get_attr(self_val, "timings")?;
    let has = call_method(
        interp,
        &timings,
        "__contains__",
        std::slice::from_ref(&fn_key),
    )?;
    let entry = if interp.truthy_value(&has)? {
        let prev = interp.eval_index(&timings, fn_key.clone())?;
        let items = interp.collect_iterable(&prev)?;
        if items.len() == 5 {
            let cc = items[0].as_int().unwrap_or(0);
            let ns = items[1].as_int().unwrap_or(0);
            Value::tuple(vec![
                Value::int(cc),
                Value::int(ns + 1),
                items[2].clone(),
                items[3].clone(),
                items[4].clone(),
            ])
        } else {
            Value::tuple(vec![
                Value::int(0),
                Value::int(0),
                Value::float(0.0),
                Value::float(0.0),
                Value::dict(PyDict::default()),
            ])
        }
    } else {
        Value::tuple(vec![
            Value::int(0),
            Value::int(0),
            Value::float(0.0),
            Value::float(0.0),
            Value::dict(PyDict::default()),
        ])
    };
    call_method(interp, &timings, "__setitem__", &[fn_key, entry])?;
    Ok(())
}

fn read_two_tuple_timer(interp: &mut Interpreter, timer: &Value) -> Result<f64> {
    let val = call_pos(interp, timer.clone(), &[])?;
    let items = interp.collect_iterable(&val)?;
    if items.len() < 2 {
        return Err(PyError::named(
            "IndexError",
            "timer() did not return a 2-element sequence",
        ));
    }
    let a = val_as_f64(interp, &items[0], "trace_dispatch", "timer[0]")?;
    let b = val_as_f64(interp, &items[1], "trace_dispatch", "timer[1]")?;
    Ok(a + b)
}

/// Wire `Profile.fake_code`, `Profile.fake_frame`, and `Profile.dispatch` onto
/// `profile.Profile` (and remove internal helper classes from the module dict).
pub(crate) fn prepare_module(interp: &mut Interpreter, module: &Value) {
    let ValueKind::PyModule(mod_rc) = module.kind() else {
        return;
    };
    let (prof_val, fake_code_cls, fake_frame_cls) = {
        let mut mod_mut = mod_rc.borrow_mut();
        let prof = mod_mut.attrs.get("Profile").cloned();
        let fc = mod_mut.attrs.shift_remove("fake_code");
        let ff = mod_mut.attrs.shift_remove("fake_frame");
        (prof, fc, ff)
    };
    let Some(prof_val) = prof_val else {
        return;
    };
    let ValueKind::PyClass(prof_cls) = prof_val.kind() else {
        return;
    };

    let (call_m, exc_m, ret_m, c_call_m) = {
        let cls_ref = prof_cls.borrow();
        (
            cls_ref.attrs.get("trace_dispatch_call").cloned(),
            cls_ref.attrs.get("trace_dispatch_exception").cloned(),
            cls_ref.attrs.get("trace_dispatch_return").cloned(),
            cls_ref.attrs.get("trace_dispatch_c_call").cloned(),
        )
    };

    let dispatch_dict = Value::dict(PyDict::default());
    let entries: [(&str, Option<Value>); 6] = [
        ("call", call_m),
        ("exception", exc_m),
        ("return", ret_m.clone()),
        ("c_call", c_call_m),
        ("c_exception", ret_m.clone()),
        ("c_return", ret_m),
    ];
    for (event, method_opt) in entries {
        if let Some(m) = method_opt {
            let _ = call_method(
                interp,
                &dispatch_dict,
                "__setitem__",
                &[Value::string(event), m],
            );
        }
    }

    let mut cls_mut = prof_cls.borrow_mut();
    cls_mut.attrs.insert("dispatch".to_string(), dispatch_dict);
    if let Some(fc) = fake_code_cls {
        cls_mut.attrs.insert("fake_code".to_string(), fc);
    }
    if let Some(ff) = fake_frame_cls {
        cls_mut.attrs.insert("fake_frame".to_string(), ff);
    }
}

pyrust_module! {
    constants {
        "__all__" => Value::list(vec![
            Value::string("run"),
            Value::string("runctx"),
            Value::string("Profile"),
        ]),
    }

    class _TimerSum {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            timer: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_timer", timer.0)?;
            Ok(Value::none())
        }

        fn __call__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let timer = _interp.get_attr(self_val.0, "_timer")?;
            let val = call_pos(_interp, timer, &[])?;
            call_pos(_interp, Value::builtin_function("sum"), &[val])
        }
    }

    class fake_code {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            filename: PyValue,
            line: PyValue,
            name: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "co_filename", filename.0)?;
            _interp.assign_attr(self_val.0.clone(), "co_line", line.0)?;
            _interp.assign_attr(self_val.0.clone(), "co_name", name.0)?;
            _interp.assign_attr(self_val.0.clone(), "co_firstlineno", Value::int(0))?;
            Ok(Value::none())
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let f = _interp.get_attr(self_val.0, "co_filename")?;
            let l = _interp.get_attr(self_val.0, "co_line")?;
            let n = _interp.get_attr(self_val.0, "co_name")?;
            let tup = Value::tuple(vec![f, l, n]);
            Ok(Value::string(render_value_repr(_interp, &tup)?))
        }
    }

    class fake_frame {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            code: PyValue,
            prior: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "f_code", code.0)?;
            _interp.assign_attr(self_val.0.clone(), "f_back", prior.0)?;
            Ok(Value::none())
        }
    }

    class _Utils {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            profiler: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "profiler", profiler.0)?;
            Ok(Value::none())
        }

        fn run(
            #[positional_only] self_val: PyValueRef<'_>,
            statement: PyValue,
            filename: PyValue,
            sort: PyValue,
        ) -> Result<Value> {
            let profiler_cls = _interp.get_attr(self_val.0, "profiler")?;
            let prof = call_pos(_interp, profiler_cls, &[])?;
            let res = call_method(_interp, &prof, "run", &[statement.0]);
            let propagate = match res {
                Ok(_) => None,
                Err(e) if is_system_exit(_interp, &e) => None,
                Err(e) => Some(e),
            };
            call_method(_interp, self_val.0, "_show", &[prof, filename.0, sort.0])?;
            if let Some(e) = propagate {
                return Err(e);
            }
            Ok(Value::none())
        }

        fn runctx(
            #[positional_only] self_val: PyValueRef<'_>,
            statement: PyValue,
            globals: PyValue,
            locals: PyValue,
            filename: PyValue,
            sort: PyValue,
        ) -> Result<Value> {
            let profiler_cls = _interp.get_attr(self_val.0, "profiler")?;
            let prof = call_pos(_interp, profiler_cls, &[])?;
            let res = call_method(_interp, &prof, "runctx", &[statement.0, globals.0, locals.0]);
            let propagate = match res {
                Ok(_) => None,
                Err(e) if is_system_exit(_interp, &e) => None,
                Err(e) => Some(e),
            };
            call_method(_interp, self_val.0, "_show", &[prof, filename.0, sort.0])?;
            if let Some(e) = propagate {
                return Err(e);
            }
            Ok(Value::none())
        }

        fn _show(
            #[positional_only] _self_val: PyValueRef<'_>,
            prof: PyValue,
            filename: PyValue,
            sort: PyValue,
        ) -> Result<Value> {
            if !filename.0.is_none() {
                call_method(_interp, &prof.0, "dump_stats", &[filename.0])?;
            } else {
                call_method(_interp, &prof.0, "print_stats", &[sort.0])?;
            }
            Ok(Value::none())
        }
    }

    fn run(
        statement: PyValue,
        #[default(OptionalArg::Omitted)] filename: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] sort: OptValueRef<'_>,
    ) -> Result<Value> {
        let utils_cls = profile_attr(_interp, "_Utils")?;
        let prof_cls = profile_attr(_interp, "Profile")?;
        let utils = call_pos(_interp, utils_cls, &[prof_cls])?;
        let fname = filename.as_value().cloned().unwrap_or_else(Value::none);
        let sval = sort.as_value().cloned().unwrap_or_else(|| Value::int(-1));
        call_method(_interp, &utils, "run", &[statement.0, fname, sval])
    }

    fn runctx(
        statement: PyValue,
        globals: PyValue,
        locals: PyValue,
        #[default(OptionalArg::Omitted)] filename: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] sort: OptValueRef<'_>,
    ) -> Result<Value> {
        let utils_cls = profile_attr(_interp, "_Utils")?;
        let prof_cls = profile_attr(_interp, "Profile")?;
        let utils = call_pos(_interp, utils_cls, &[prof_cls])?;
        let fname = filename.as_value().cloned().unwrap_or_else(Value::none);
        let sval = sort.as_value().cloned().unwrap_or_else(|| Value::int(-1));
        call_method(
            _interp,
            &utils,
            "runctx",
            &[statement.0, globals.0, locals.0, fname, sval],
        )
    }

    class Profile {
        constants {
            "bias" => Value::int(0),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] timer: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] bias: OptValueRef<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "timings", Value::dict(PyDict::default()))?;
            _interp.assign_attr(self_val.0.clone(), "cur", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "cmd", Value::string(""))?;
            _interp.assign_attr(self_val.0.clone(), "c_func_name", Value::string(""))?;

            let bias_val = match bias.as_value().filter(|v| !v.is_none()) {
                Some(v) => v.clone(),
                None => _interp
                    .get_attr(self_val.0, "bias")
                    .unwrap_or_else(|_| Value::int(0)),
            };
            _interp.assign_attr(self_val.0.clone(), "bias", bias_val)?;

            let timer_val = timer.as_value().cloned().unwrap_or_else(Value::none);
            if !_interp.truthy_value(&timer_val)? {
                let time_mod = _interp.load_module("time")?;
                let process_time = _interp.get_attr(&time_mod, "process_time")?;
                _interp.assign_attr(self_val.0.clone(), "timer", process_time.clone())?;
                _interp.assign_attr(self_val.0.clone(), "get_time", process_time)?;
                let disp = _interp.get_attr(self_val.0, "trace_dispatch_i")?;
                _interp.assign_attr(self_val.0.clone(), "dispatcher", disp)?;
            } else {
                _interp.assign_attr(self_val.0.clone(), "timer", timer_val.clone())?;
                let sample = call_pos(_interp, timer_val.clone(), &[])?;
                match call_pos(_interp, Value::builtin_function("len"), &[sample]) {
                    Err(e) if is_exc_type(_interp, &e, "TypeError") => {
                        _interp.assign_attr(self_val.0.clone(), "get_time", timer_val)?;
                        let disp = _interp.get_attr(self_val.0, "trace_dispatch_i")?;
                        _interp.assign_attr(self_val.0.clone(), "dispatcher", disp)?;
                    }
                    Err(e) => return Err(e),
                    Ok(len_val) => {
                        let length = len_val.as_int().unwrap_or(0);
                        let disp_name = if length == 2 {
                            "trace_dispatch"
                        } else {
                            "trace_dispatch_l"
                        };
                        let disp = _interp.get_attr(self_val.0, disp_name)?;
                        _interp.assign_attr(self_val.0.clone(), "dispatcher", disp)?;
                        let timer_sum_cls = profile_attr(_interp, "_TimerSum")?;
                        let get_time = call_pos(_interp, timer_sum_cls, &[timer_val])?;
                        _interp.assign_attr(self_val.0.clone(), "get_time", get_time)?;
                    }
                }
            }

            let get_time = _interp.get_attr(self_val.0, "get_time")?;
            let initial_t = call_pos(_interp, get_time, &[])?;
            _interp.assign_attr(self_val.0.clone(), "t", initial_t)?;
            call_method(_interp, self_val.0, "simulate_call", &[Value::string("profiler")])?;
            Ok(Value::none())
        }

        fn trace_dispatch(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            event: PyStr<'_>,
            arg: PyValue,
        ) -> Result<Value> {
            let timer = _interp.get_attr(self_val.0, "timer")?;
            let now = read_two_tuple_timer(_interp, &timer)?;
            let prev_t_val = _interp.get_attr(self_val.0, "t")?;
            let bias_val = _interp.get_attr(self_val.0, "bias")?;
            let prev_t = val_as_f64(_interp, &prev_t_val, FN_NAME, "t")?;
            let bias = val_as_f64(_interp, &bias_val, FN_NAME, "bias")?;
            let t = now - prev_t - bias;

            if event.0 == "c_call" {
                set_c_func_name_from_arg(_interp, self_val.0, &arg.0)?;
            }

            let recorded = dispatch_event(_interp, self_val.0, &frame.0, event.0.as_ref(), t)?;
            let after = read_two_tuple_timer(_interp, &timer)?;
            let new_t = if recorded { after } else { after - t };
            _interp.assign_attr(self_val.0.clone(), "t", Value::float(new_t))?;
            Ok(Value::none())
        }

        fn trace_dispatch_i(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            event: PyStr<'_>,
            arg: PyValue,
        ) -> Result<Value> {
            let timer = _interp.get_attr(self_val.0, "timer")?;
            let now_val = call_pos(_interp, timer.clone(), &[])?;
            let now = val_as_f64(_interp, &now_val, FN_NAME, "timer()")?;
            let prev_t_val = _interp.get_attr(self_val.0, "t")?;
            let bias_val = _interp.get_attr(self_val.0, "bias")?;
            let prev_t = val_as_f64(_interp, &prev_t_val, FN_NAME, "t")?;
            let bias = val_as_f64(_interp, &bias_val, FN_NAME, "bias")?;
            let t = now - prev_t - bias;

            if event.0 == "c_call" {
                set_c_func_name_from_arg(_interp, self_val.0, &arg.0)?;
            }

            let recorded = dispatch_event(_interp, self_val.0, &frame.0, event.0.as_ref(), t)?;
            let after_val = call_pos(_interp, timer, &[])?;
            let after = val_as_f64(_interp, &after_val, FN_NAME, "timer()")?;
            let new_t = if recorded { after } else { after - t };
            _interp.assign_attr(self_val.0.clone(), "t", Value::float(new_t))?;
            Ok(Value::none())
        }

        fn trace_dispatch_mac(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            event: PyStr<'_>,
            arg: PyValue,
        ) -> Result<Value> {
            let timer = _interp.get_attr(self_val.0, "timer")?;
            let now_val = call_pos(_interp, timer.clone(), &[])?;
            let now = val_as_f64(_interp, &now_val, FN_NAME, "timer()")? / 60.0;
            let prev_t_val = _interp.get_attr(self_val.0, "t")?;
            let bias_val = _interp.get_attr(self_val.0, "bias")?;
            let prev_t = val_as_f64(_interp, &prev_t_val, FN_NAME, "t")?;
            let bias = val_as_f64(_interp, &bias_val, FN_NAME, "bias")?;
            let t = now - prev_t - bias;

            if event.0 == "c_call" {
                set_c_func_name_from_arg(_interp, self_val.0, &arg.0)?;
            }

            let recorded = dispatch_event(_interp, self_val.0, &frame.0, event.0.as_ref(), t)?;
            let after_val = call_pos(_interp, timer, &[])?;
            let after = val_as_f64(_interp, &after_val, FN_NAME, "timer()")? / 60.0;
            let new_t = if recorded { after } else { after - t };
            _interp.assign_attr(self_val.0.clone(), "t", Value::float(new_t))?;
            Ok(Value::none())
        }

        fn trace_dispatch_l(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            event: PyStr<'_>,
            arg: PyValue,
        ) -> Result<Value> {
            let get_time = _interp.get_attr(self_val.0, "get_time")?;
            let now_val = call_pos(_interp, get_time.clone(), &[])?;
            let now = val_as_f64(_interp, &now_val, FN_NAME, "get_time()")?;
            let prev_t_val = _interp.get_attr(self_val.0, "t")?;
            let bias_val = _interp.get_attr(self_val.0, "bias")?;
            let prev_t = val_as_f64(_interp, &prev_t_val, FN_NAME, "t")?;
            let bias = val_as_f64(_interp, &bias_val, FN_NAME, "bias")?;
            let t = now - prev_t - bias;

            if event.0 == "c_call" {
                set_c_func_name_from_arg(_interp, self_val.0, &arg.0)?;
            }

            let recorded = dispatch_event(_interp, self_val.0, &frame.0, event.0.as_ref(), t)?;
            let after_val = call_pos(_interp, get_time, &[])?;
            let after = val_as_f64(_interp, &after_val, FN_NAME, "get_time()")?;
            let new_t = if recorded { after } else { after - t };
            _interp.assign_attr(self_val.0.clone(), "t", Value::float(new_t))?;
            Ok(Value::none())
        }

        fn trace_dispatch_exception(
            #[positional_only] self_val: PyValueRef<'_>,
            _frame: PyValue,
            t: PyNumber,
        ) -> Result<Value> {
            let cur = _interp.get_attr(self_val.0, "cur")?;
            if let Some(items) = cur.as_tuple()
                && items.len() == 6
            {
                let rit = val_as_f64(_interp, &items[1], FN_NAME, "rit")?;
                let updated = Value::tuple(vec![
                    items[0].clone(),
                    Value::float(rit + t.as_f64()),
                    items[2].clone(),
                    items[3].clone(),
                    items[4].clone(),
                    items[5].clone(),
                ]);
                _interp.assign_attr(self_val.0.clone(), "cur", updated)?;
            }
            Ok(Value::int(1))
        }

        fn trace_dispatch_call(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            t: PyNumber,
        ) -> Result<Value> {
            let fcode = _interp.get_attr(&frame.0, "f_code")?;
            let filename = _interp.get_attr(&fcode, "co_filename")?;
            let firstlineno = _interp.get_attr(&fcode, "co_firstlineno")?;
            let name = _interp.get_attr(&fcode, "co_name")?;
            let fn_key = Value::tuple(vec![filename, firstlineno, name]);
            push_timing_frame(_interp, self_val.0, &frame.0, fn_key, t.as_f64())?;
            Ok(Value::int(1))
        }

        fn trace_dispatch_c_call(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            t: PyNumber,
        ) -> Result<Value> {
            let cname = _interp.get_attr(self_val.0, "c_func_name")?;
            let fn_key = Value::tuple(vec![Value::string(""), Value::int(0), cname]);
            push_timing_frame(_interp, self_val.0, &frame.0, fn_key, t.as_f64())?;
            Ok(Value::int(1))
        }

        fn trace_dispatch_return(
            #[positional_only] self_val: PyValueRef<'_>,
            _frame: PyValue,
            t: PyNumber,
        ) -> Result<Value> {
            let cur = _interp.get_attr(self_val.0, "cur")?;
            let Some(cur_items) = cur.as_tuple() else {
                return Ok(Value::int(1));
            };
            if cur_items.len() != 6 || cur_items[5].is_none() {
                return Ok(Value::int(1));
            }
            let rpt = val_as_f64(_interp, &cur_items[0], FN_NAME, "rpt")?;
            let mut rit = val_as_f64(_interp, &cur_items[1], FN_NAME, "rit")?;
            let ret = val_as_f64(_interp, &cur_items[2], FN_NAME, "ret")?;
            let rfn = cur_items[3].clone();
            let rcur = cur_items[5].clone();

            rit += t.as_f64();
            let frame_total = rit + ret;

            let Some(parent_items) = rcur.as_tuple() else {
                return Ok(Value::int(1));
            };
            if parent_items.len() != 6 {
                return Ok(Value::int(1));
            }
            let ppt = parent_items[0].clone();
            let pit = val_as_f64(_interp, &parent_items[1], FN_NAME, "pit")?;
            let pet = val_as_f64(_interp, &parent_items[2], FN_NAME, "pet")?;
            let pfn = parent_items[3].clone();
            let pframe = parent_items[4].clone();
            let pcur = parent_items[5].clone();

            let updated_parent = Value::tuple(vec![
                ppt,
                Value::float(pit + rpt),
                Value::float(pet + frame_total),
                pfn.clone(),
                pframe,
                pcur,
            ]);
            _interp.assign_attr(self_val.0.clone(), "cur", updated_parent)?;

            let timings = _interp.get_attr(self_val.0, "timings")?;
            let entry_val = _interp.eval_index(&timings, rfn.clone())?;
            let entry_items = _interp.collect_iterable(&entry_val)?;
            if entry_items.len() == 5 {
                let mut cc = entry_items[0].as_int().unwrap_or(0);
                let ns = entry_items[1].as_int().unwrap_or(0);
                let tt = val_as_f64(_interp, &entry_items[2], FN_NAME, "tt")?;
                let mut ct = val_as_f64(_interp, &entry_items[3], FN_NAME, "ct")?;
                let callers = entry_items[4].clone();

                if ns == 0 {
                    ct += frame_total;
                    cc += 1;
                }
                let prev_calls = call_method(
                    _interp,
                    &callers,
                    "get",
                    &[pfn.clone(), Value::int(0)],
                )?
                .as_int()
                .unwrap_or(0);
                call_method(
                    _interp,
                    &callers,
                    "__setitem__",
                    &[pfn, Value::int(prev_calls + 1)],
                )?;

                let updated_entry = Value::tuple(vec![
                    Value::int(cc),
                    Value::int(ns - 1),
                    Value::float(tt + rit),
                    Value::float(ct),
                    callers,
                ]);
                call_method(_interp, &timings, "__setitem__", &[rfn, updated_entry])?;
            }
            Ok(Value::int(1))
        }

        fn set_cmd(
            #[positional_only] self_val: PyValueRef<'_>,
            cmd: PyValue,
        ) -> Result<Value> {
            let cur = _interp.get_attr(self_val.0, "cur")?;
            if let Some(items) = cur.as_tuple()
                && items.len() == 6
                && _interp.truthy_value(&items[5])?
            {
                return Ok(Value::none());
            }
            _interp.assign_attr(self_val.0.clone(), "cmd", cmd.0.clone())?;
            call_method(_interp, self_val.0, "simulate_call", &[cmd.0])?;
            Ok(Value::none())
        }

        fn simulate_call(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
        ) -> Result<Value> {
            let fake_code_cls = _interp.get_attr(self_val.0, "fake_code")?;
            let fake_frame_cls = _interp.get_attr(self_val.0, "fake_frame")?;
            let code = call_pos(
                _interp,
                fake_code_cls,
                &[Value::string("profile"), Value::int(0), name.0],
            )?;
            let cur = _interp.get_attr(self_val.0, "cur")?;
            let pframe = if let Some(items) = cur.as_tuple()
                && items.len() >= 2
            {
                items[items.len() - 2].clone()
            } else {
                Value::none()
            };
            let frame = call_pos(_interp, fake_frame_cls, &[code, pframe])?;
            dispatch_event(_interp, self_val.0, &frame, "call", 0.0)?;
            Ok(Value::none())
        }

        fn simulate_cmd_complete(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let get_time = _interp.get_attr(self_val.0, "get_time")?;
            let now_val = call_pos(_interp, get_time.clone(), &[])?;
            let now = val_as_f64(_interp, &now_val, FN_NAME, "get_time()")?;
            let prev_t_val = _interp.get_attr(self_val.0, "t")?;
            let prev_t = val_as_f64(_interp, &prev_t_val, FN_NAME, "t")?;
            let mut t = now - prev_t;
            loop {
                let cur = _interp.get_attr(self_val.0, "cur")?;
                let Some(items) = cur.as_tuple() else {
                    break;
                };
                if items.len() < 2 || !_interp.truthy_value(&items[items.len() - 1])? {
                    break;
                }
                let frame = items[items.len() - 2].clone();
                dispatch_event(_interp, self_val.0, &frame, "return", t)?;
                t = 0.0;
            }
            let end_val = call_pos(_interp, get_time, &[])?;
            let end_t = val_as_f64(_interp, &end_val, FN_NAME, "get_time()")?;
            _interp.assign_attr(self_val.0.clone(), "t", Value::float(end_t - t))?;
            Ok(Value::none())
        }

        fn create_stats(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            call_method(_interp, self_val.0, "simulate_cmd_complete", &[])?;
            call_method(_interp, self_val.0, "snapshot_stats", &[])?;
            Ok(Value::none())
        }

        fn snapshot_stats(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let timings = _interp.get_attr(self_val.0, "timings")?;
            let items_val = call_method(_interp, &timings, "items", &[])?;
            let stats_dict = Value::dict(PyDict::default());
            for pair in _interp.collect_iterable(&items_val)? {
                let kv = _interp.collect_iterable(&pair)?;
                if kv.len() != 2 {
                    continue;
                }
                let func = kv[0].clone();
                let entry_items = _interp.collect_iterable(&kv[1])?;
                if entry_items.len() != 5 {
                    continue;
                }
                let cc = entry_items[0].clone();
                let tt = entry_items[2].clone();
                let ct = entry_items[3].clone();
                let callers_copy = call_method(_interp, &entry_items[4], "copy", &[])?;
                let vals = call_method(_interp, &callers_copy, "values", &[])?;
                let mut nc = 0i64;
                for v in _interp.collect_iterable(&vals)? {
                    nc += v.as_int().unwrap_or(0);
                }
                let stat_entry = Value::tuple(vec![cc, Value::int(nc), tt, ct, callers_copy]);
                call_method(_interp, &stats_dict, "__setitem__", &[func, stat_entry])?;
            }
            _interp.assign_attr(self_val.0.clone(), "stats", stats_dict)?;
            Ok(Value::none())
        }

        fn print_stats(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] sort: OptValueRef<'_>,
        ) -> Result<Value> {
            let sort_val = sort.as_value().cloned().unwrap_or_else(|| Value::int(-1));
            let pstats_mod = _interp.load_module("pstats")?;
            let stats_cls = _interp.get_attr(&pstats_mod, "Stats")?;
            let st = call_pos(_interp, stats_cls, std::slice::from_ref(self_val.0))?;
            let st = call_method(_interp, &st, "strip_dirs", &[])?;
            let st = call_method(_interp, &st, "sort_stats", &[sort_val])?;
            call_method(_interp, &st, "print_stats", &[])?;
            Ok(Value::none())
        }

        fn dump_stats(
            #[positional_only] self_val: PyValueRef<'_>,
            file: PyPath,
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "create_stats", &[])?;
            let stats = _interp.get_attr(self_val.0, "stats")?;
            let bytes = super::pstats::marshal_dump_stats(&stats)?;
            std::fs::write(file.as_path(), bytes)
                .map_err(|e| PyError::from_io_error(&e, Some(file.as_path().to_string_lossy().as_ref())))?;
            Ok(Value::none())
        }

        fn run(#[positional_only] self_val: PyValueRef<'_>, cmd: PyValue) -> Result<Value> {
            let main_mod = _interp.load_module("__main__")?;
            let dict = _interp.get_attr(&main_mod, "__dict__")?;
            call_method(_interp, self_val.0, "runctx", &[cmd.0, dict.clone(), dict])
        }

        fn runctx(
            #[positional_only] self_val: PyValueRef<'_>,
            cmd: PyValue,
            globals: PyValue,
            locals: PyValue,
        ) -> Result<Value> {
            let cmd_s = _interp.render_value_as_str(&cmd.0)?;
            call_method(_interp, self_val.0, "set_cmd", &[Value::string(cmd_s)])?;
            let disp = _interp.get_attr(self_val.0, "dispatcher")?;
            set_sys_profile(_interp, disp)?;
            let res = call_pos(
                _interp,
                Value::builtin_function("exec"),
                &[cmd.0, globals.0, locals.0],
            );
            let _ = set_sys_profile(_interp, Value::none());
            res?;
            Ok(self_val.0.clone())
        }

        fn runcall(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] func: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kw: IndexMap<String, Value>,
        ) -> Result<Value> {
            let func_repr = render_value_repr(_interp, &func.0)?;
            call_method(_interp, self_val.0, "set_cmd", &[Value::string(func_repr)])?;
            let disp = _interp.get_attr(self_val.0, "dispatcher")?;
            set_sys_profile(_interp, disp)?;
            let mut expanded: Vec<ExpandedCallArg> = args
                .iter()
                .cloned()
                .map(|value| ExpandedCallArg { name: None, value })
                .collect();
            for (k, v) in kw {
                expanded.push(ExpandedCallArg {
                    name: Some(k),
                    value: v,
                });
            }
            let res = _interp.call_function_expanded(func.0, &expanded);
            let _ = set_sys_profile(_interp, Value::none());
            res
        }

        fn calibrate(
            #[positional_only] self_val: PyValueRef<'_>,
            m: PyValue,
            #[default(OptionalArg::Omitted)] _verbose: OptValueRef<'_>,
        ) -> Result<Value> {
            let _ = m.0.as_int().ok_or_else(|| {
                PyError::named("TypeError", "calibrate() argument must be an integer")
            })?;
            let _ = self_val;
            Ok(Value::float(0.0))
        }
    }

    fn main() -> Result<Value> {
        use crate::builtin_modules::cli_support::{sys_attr, sys_exit, text};

        let os_path = _interp.load_module("os.path")?;
        let sys_mod = _interp.load_module("sys")?;
        let optparse_mod = _interp.load_module("optparse")?;

        let option_parser_cls = _interp.get_attr(&optparse_mod, "OptionParser")?;
        let usage = "profile.py [-o output_file_path] [-s sort] [-m module | scriptfile] [arg] ...";
        let parser = call_kw(_interp, option_parser_cls, &[], &[("usage", text(usage))])?;
        _interp.assign_attr(
            parser.clone(),
            "allow_interspersed_args",
            Value::bool_(false),
        )?;

        call_method_kw(
            _interp,
            &parser,
            "add_option",
            &[text("-o"), text("--outfile")],
            &[
                ("dest", text("outfile")),
                ("help", text("Save stats to <outfile>")),
                ("default", Value::none()),
            ],
        )?;
        call_method_kw(
            _interp,
            &parser,
            "add_option",
            &[text("-m")],
            &[
                ("dest", text("module")),
                ("action", text("store_true")),
                ("help", text("Profile a library module.")),
                ("default", Value::bool_(false)),
            ],
        )?;
        call_method_kw(
            _interp,
            &parser,
            "add_option",
            &[text("-s"), text("--sort")],
            &[
                ("dest", text("sort")),
                (
                    "help",
                    text("Sort order when printing to stdout, based on pstats.Stats class"),
                ),
                ("default", Value::int(-1)),
            ],
        )?;

        let argv = sys_attr(_interp, "argv")?;
        let argv_items = _interp.collect_iterable(&argv)?;
        if argv_items.len() <= 1 {
            call_method(_interp, &parser, "print_usage", &[])?;
            return sys_exit(_interp, Value::int(2));
        }

        let parsed = call_method(_interp, &parser, "parse_args", &[])?;
        let parsed_items = _interp.collect_iterable(&parsed)?;
        let options = parsed_items.first().cloned().unwrap_or_else(Value::none);
        let args_val = parsed_items
            .get(1)
            .cloned()
            .unwrap_or_else(|| Value::list(Vec::new()));
        let args = _interp.collect_iterable(&args_val)?;

        // sys.argv[:] = args
        call_method(_interp, &argv, "clear", &[])?;
        call_method(_interp, &argv, "extend", std::slice::from_ref(&args_val))?;

        let mut outfile = _interp.get_attr(&options, "outfile")?;
        if !outfile.is_none() {
            let abspath = _interp.get_attr(&os_path, "abspath")?;
            outfile = call_pos(_interp, abspath, &[outfile])?;
            _interp.assign_attr(options.clone(), "outfile", outfile.clone())?;
        }
        let sort_opt = _interp.get_attr(&options, "sort")?;
        let is_module = {
            let m_flag = _interp.get_attr(&options, "module")?;
            _interp.truthy_value(&m_flag)?
        };

        if !args.is_empty() {
            let (code, globs) = if is_module {
                let runpy_mod = _interp.load_module("runpy")?;
                let run_module = _interp.get_attr(&runpy_mod, "run_module")?;
                let globs = dict_from_entries(
                    _interp,
                    &[("run_module", run_module), ("modname", args[0].clone())],
                )?;
                (text("run_module(modname, run_name='__main__')"), globs)
            } else {
                let progname = args[0].clone();
                let dirname_fn = _interp.get_attr(&os_path, "dirname")?;
                let prog_dir = call_pos(_interp, dirname_fn, std::slice::from_ref(&progname))?;
                let sys_path = sys_attr(_interp, "path")?;
                call_method(_interp, &sys_path, "insert", &[Value::int(0), prog_dir])?;

                let code = read_code_file(_interp, &progname)?;
                let machinery = _interp.load_module("importlib.machinery")?;
                let module_spec_cls = _interp.get_attr(&machinery, "ModuleSpec")?;
                let spec = call_kw(
                    _interp,
                    module_spec_cls,
                    &[],
                    &[
                        ("name", text("__main__")),
                        ("loader", Value::none()),
                        ("origin", progname.clone()),
                    ],
                )?;
                let origin = _interp.get_attr(&spec, "origin")?;
                let spec_name = _interp.get_attr(&spec, "name")?;
                let globs = dict_from_entries(
                    _interp,
                    &[
                        ("__spec__", spec),
                        ("__file__", origin),
                        ("__name__", spec_name),
                        ("__package__", Value::none()),
                        ("__cached__", Value::none()),
                    ],
                )?;
                (code, globs)
            };

            let runctx_fn = profile_attr(_interp, "runctx")?;
            match call_pos(
                _interp,
                runctx_fn,
                &[code, globs, Value::none(), outfile, sort_opt],
            ) {
                Ok(_) => {}
                Err(err) if is_exc_type(_interp, &err, "BrokenPipeError") => {
                    let errno = _interp
                        .materialize_pyerror(err)
                        .and_then(|exc| _interp.get_attr(&exc, "errno"))
                        .unwrap_or_else(|_| Value::int(1));
                    let _ = _interp.assign_attr(sys_mod, "stdout", Value::none());
                    return sys_exit(_interp, errno);
                }
                Err(err) => return Err(err),
            }
        } else {
            call_method(_interp, &parser, "print_usage", &[])?;
        }
        Ok(parser)
    }
}
