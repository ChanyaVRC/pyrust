// `timeit` module — 100% native Rust port of CPython 3.12.3's `Lib/timeit.py`
// (issues #3227, #3514); no Python source is injected.
//
// `Lib/timeit.py` is the `Timer` class (it renders `template` around the
// statement / setup, `compile`s the result under the file name
// `<timeit-src>` and `exec`s it to obtain the `inner` timing function), the
// `timeit()` / `repeat()` conveniences, and the `main()` command-line driver.
// The port mirrors it line by line and keeps its late-bound structure: every
// step goes back through `self` / the module namespace — `self.inner`,
// `self.timer`, `self.timeit(...)`, the module globals `template`,
// `reindent`, `dummy_src_name`, `gc`, `itertools`, `Timer`, ... — so
// subclasses, monkey-patching and user-replaced globals behave as in CPython.
// Compiling and executing the timed source is the point of the module, so it
// goes through the interpreter's own `compile` / `exec` builtins exactly as
// CPython does.
//
// Reference: <https://docs.python.org/3.12/library/timeit.html>

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, extract_str_value, is_str_or_str_subclass};
use crate::value::{PyKey, Value, ValueKind};

#[path = "timeit/docs.rs"]
mod docs;

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_TIMER_INIT: Sig = sig(
    "Timer.__init__",
    &["self", "stmt", "setup", "timer", "globals"],
    4,
);
const SIG_PRINT_EXC: Sig = sig("Timer.print_exc", &["self", "file"], 1);
const SIG_TIMER_TIMEIT: Sig = sig("Timer.timeit", &["self", "number"], 1);
const SIG_TIMER_REPEAT: Sig = sig("Timer.repeat", &["self", "repeat", "number"], 2);
const SIG_AUTORANGE: Sig = sig("Timer.autorange", &["self", "callback"], 1);
const SIG_REINDENT: Sig = sig("reindent", &["src", "indent"], 0);
const SIG_TIMEIT: Sig = sig(
    "timeit",
    &["stmt", "setup", "timer", "number", "globals"],
    5,
);
const SIG_REPEAT: Sig = sig(
    "repeat",
    &["stmt", "setup", "timer", "repeat", "number", "globals"],
    6,
);
const SIG_MAIN: Sig = Sig {
    qualname: "main",
    params: &["args"],
    defaults: 1,
    kwonly: &["_wrap_timer"],
    var_kw: false,
};
const SIG_VERBOSE_CALLBACK: Sig = sig(
    "main.<locals>.callback",
    &["precision", "number", "time_taken"],
    0,
);

/// `__all__`.
const ALL: &[&str] = &["Timer", "timeit", "repeat", "default_timer"];

const DEFAULT_NUMBER: i64 = 1_000_000;
const DEFAULT_REPEAT: i64 = 5;

/// `units`, ordered as `format_time` scans them (descending scale).
const UNITS: &[(&str, f64)] = &[("sec", 1.0), ("msec", 1e-3), ("usec", 1e-6), ("nsec", 1e-9)];

/// Registry name of the hidden verbose-mode callback of `main()`.
const VERBOSE_CALLBACK: &str = "timeit._verbose_callback";

// ---------------------------------------------------------------------------
// Interpreter plumbing
// ---------------------------------------------------------------------------

fn call_pos(interp: &mut Interpreter, callee: Value, pos: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = pos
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
    kws: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    expanded.extend(kws.iter().map(|(name, value)| ExpandedCallArg {
        name: Some((*name).to_string()),
        value: value.clone(),
    }));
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

fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    interp.truthy_value(value)
}

fn binary(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<Value> {
    interp.eval_binary(a.clone(), op, b.clone())
}

/// `a <op> b` as a truth value.
fn test(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<bool> {
    let res = binary(interp, a, op, b)?;
    truthy(interp, &res)
}

/// A builtin function (`compile`, `exec`, `len`, ...).
fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

fn call_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let func = builtin(interp, name)?;
    call_pos(interp, func, args)
}

/// `print(*values, **kwargs)`.
fn print_values(interp: &mut Interpreter, values: &[Value], kws: &[(&str, Value)]) -> Result<()> {
    let print = builtin(interp, "print")?;
    call_kw(interp, print, values, kws)?;
    Ok(())
}

/// `sys.stderr`.
fn sys_stderr(interp: &mut Interpreter) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    interp.get_attr(&sys, "stderr")
}

fn str_of(value: &Value) -> Option<String> {
    if is_str_or_str_subclass(value) {
        Some(extract_str_value(value))
    } else {
        None
    }
}

// --- the module namespace (CPython's function globals) ----------------------

fn this_module(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("timeit")
}

/// A module global of `timeit`.
fn global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = this_module(interp)?;
    interp.get_attr(&module, name)
}

/// `time.perf_counter`: the value `default_timer` had at definition time.
fn default_timer_value(interp: &mut Interpreter) -> Result<Value> {
    let time = interp.load_module("time")?;
    interp.get_attr(&time, "perf_counter")
}

/// `callable(value)`.
fn is_callable(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    let res = call_builtin(interp, "callable", std::slice::from_ref(value))?;
    truthy(interp, &res)
}

/// `d[key]` for a dict `d` and a `str` key.
fn dict_get_str(interp: &mut Interpreter, dict: &Value, key: &str) -> Result<Value> {
    call_method(interp, dict, "__getitem__", &[Value::string(key)])
}

/// `d[key] = value` for a dict `d` and a `str` key.
fn dict_set_str(dict: &Value, key: &str, value: Value) -> Result<()> {
    dict.dict_insert(PyKey::str_from(key), value).map(|_| ())
}

// ---------------------------------------------------------------------------
// Timer
// ---------------------------------------------------------------------------

/// `Timer.__init__(self, stmt="pass", setup="pass", timer=default_timer,
/// globals=None)`.
fn timer_init(
    interp: &mut Interpreter,
    this: &Value,
    stmt: Value,
    setup: Value,
    timer: Value,
    globals: Value,
) -> Result<()> {
    interp.assign_attr(this.clone(), "timer", timer)?;
    let local_ns = Value::dict(crate::value::PyDict::default());
    let global_ns = if matches!(globals.kind(), ValueKind::None) {
        // `_globals()`: the namespace of the `timeit` module itself.
        let module = this_module(interp)?;
        interp.get_attr(&module, "__dict__")?
    } else {
        globals
    };
    let mut init = String::new();
    let stmtprefix: String;
    let dummy_src_name = global(interp, "dummy_src_name")?;
    let setup_src: Value;
    if let Some(text) = str_of(&setup) {
        // Check that the code can be compiled outside a function.
        call_builtin(
            interp,
            "compile",
            &[setup.clone(), dummy_src_name.clone(), Value::string("exec")],
        )?;
        stmtprefix = format!("{text}\n");
        let reindent = global(interp, "reindent")?;
        setup_src = call_pos(interp, reindent, &[setup, Value::int(4)])?;
    } else if is_callable(interp, &setup)? {
        dict_set_str(&local_ns, "_setup", setup)?;
        init.push_str(", _setup=_setup");
        stmtprefix = String::new();
        setup_src = Value::string("_setup()");
    } else {
        return Err(PyError::named(
            "ValueError",
            "setup is neither a string nor callable",
        ));
    }
    let stmt_src: Value;
    if let Some(text) = str_of(&stmt) {
        // Check that the code can be compiled outside a function.
        let combined = Value::string(format!("{stmtprefix}{text}"));
        call_builtin(
            interp,
            "compile",
            &[combined, dummy_src_name.clone(), Value::string("exec")],
        )?;
        let reindent = global(interp, "reindent")?;
        stmt_src = call_pos(interp, reindent, &[stmt, Value::int(8)])?;
    } else if is_callable(interp, &stmt)? {
        dict_set_str(&local_ns, "_stmt", stmt)?;
        init.push_str(", _stmt=_stmt");
        stmt_src = Value::string("_stmt()");
    } else {
        return Err(PyError::named(
            "ValueError",
            "stmt is neither a string nor callable",
        ));
    }
    let template = global(interp, "template")?;
    let format = interp.get_attr(&template, "format")?;
    let src = call_kw(
        interp,
        format,
        &[],
        &[
            ("stmt", stmt_src),
            ("setup", setup_src),
            ("init", Value::string(init)),
        ],
    )?;
    // Save for traceback display.
    interp.assign_attr(this.clone(), "src", src.clone())?;
    let code = call_builtin(
        interp,
        "compile",
        &[src, dummy_src_name, Value::string("exec")],
    )?;
    call_builtin(interp, "exec", &[code, global_ns, local_ns.clone()])?;
    let inner = dict_get_str(interp, &local_ns, "inner")?;
    interp.assign_attr(this.clone(), "inner", inner)?;
    Ok(())
}

/// `Timer.print_exc(self, file=None)`.
fn timer_print_exc(interp: &mut Interpreter, this: &Value, file: Value) -> Result<()> {
    let linecache = interp.load_module("linecache")?;
    let traceback = interp.load_module("traceback")?;
    let src = interp.get_attr(this, "src")?;
    if !matches!(src.kind(), ValueKind::None) {
        let size = call_builtin(interp, "len", std::slice::from_ref(&src))?;
        let lines = call_method(interp, &src, "split", &[Value::string("\n")])?;
        let dummy_src_name = global(interp, "dummy_src_name")?;
        let entry = Value::tuple(vec![size, Value::none(), lines, dummy_src_name.clone()]);
        let cache = interp.get_attr(&linecache, "cache")?;
        call_method(interp, &cache, "__setitem__", &[dummy_src_name, entry])?;
    }
    // else the source is already stored somewhere else
    let print_exc = interp.get_attr(&traceback, "print_exc")?;
    call_kw(interp, print_exc, &[], &[("file", file)])?;
    Ok(())
}

/// `Timer.timeit(self, number=default_number)`.
fn timer_timeit(interp: &mut Interpreter, this: &Value, number: Value) -> Result<Value> {
    let itertools = global(interp, "itertools")?;
    let repeat = interp.get_attr(&itertools, "repeat")?;
    let it = call_pos(interp, repeat, &[Value::none(), number])?;
    let gc = global(interp, "gc")?;
    let gcold = call_method(interp, &gc, "isenabled", &[])?;
    let gcold = truthy(interp, &gcold)?;
    call_method(interp, &gc, "disable", &[])?;
    let timing = (|| {
        let inner = interp.get_attr(this, "inner")?;
        let timer = interp.get_attr(this, "timer")?;
        call_pos(interp, inner, &[it, timer])
    })();
    if gcold {
        let enabled = call_method(interp, &gc, "enable", &[]);
        if let Err(err) = enabled
            && timing.is_ok()
        {
            return Err(err);
        }
    }
    timing
}

/// `Timer.repeat(self, repeat=default_repeat, number=default_number)`.
fn timer_repeat(
    interp: &mut Interpreter,
    this: &Value,
    repeat: Value,
    number: Value,
) -> Result<Value> {
    let mut results = Vec::new();
    let range = call_builtin(interp, "range", &[repeat])?;
    for _ in interp.collect_iterable(&range)? {
        results.push(call_method(
            interp,
            this,
            "timeit",
            std::slice::from_ref(&number),
        )?);
    }
    Ok(Value::list(results))
}

/// `Timer.autorange(self, callback=None)`.
fn timer_autorange(interp: &mut Interpreter, this: &Value, callback: Value) -> Result<Value> {
    let mut i = Value::int(1);
    let target = Value::float(0.2);
    loop {
        for j in [1_i64, 2, 5] {
            let number = binary(interp, &i, BinaryOp::Mul, &Value::int(j))?;
            let time_taken = call_method(interp, this, "timeit", std::slice::from_ref(&number))?;
            if truthy(interp, &callback)? {
                call_pos(
                    interp,
                    callback.clone(),
                    &[number.clone(), time_taken.clone()],
                )?;
            }
            if test(interp, &time_taken, BinaryOp::Ge, &target)? {
                return Ok(Value::tuple(vec![number, time_taken]));
            }
        }
        i = binary(interp, &i, BinaryOp::Mul, &Value::int(10))?;
    }
}

// ---------------------------------------------------------------------------
// main()
// ---------------------------------------------------------------------------

/// `main.<locals>.callback(number, time_taken)` of verbose mode.
fn verbose_callback(
    interp: &mut Interpreter,
    precision: Value,
    number: Value,
    time_taken: Value,
) -> Result<()> {
    let msg = Value::string("{num} loop{s} -> {secs:.{prec}g} secs");
    let plural = test(interp, &number, BinaryOp::Ne, &Value::int(1))?;
    let format = interp.get_attr(&msg, "format")?;
    let line = call_kw(
        interp,
        format,
        &[],
        &[
            ("num", number),
            ("s", Value::string(if plural { "s" } else { "" })),
            ("secs", time_taken),
            ("prec", precision),
        ],
    )?;
    print_values(interp, &[line], &[])
}

/// `"%.*g %s" % (precision, dt / scale, unit)` with `scale` picked as
/// `main.<locals>.format_time` does.
fn format_time(
    interp: &mut Interpreter,
    dt: &Value,
    time_unit: Option<&str>,
    precision: i64,
) -> Result<String> {
    let (scale, unit) = match time_unit {
        Some(unit) => {
            let scale = UNITS
                .iter()
                .find(|(name, _)| *name == unit)
                .map_or(1.0, |(_, scale)| *scale);
            (scale, unit)
        }
        None => {
            let mut picked = UNITS[UNITS.len() - 1];
            for &(name, scale) in UNITS {
                picked = (name, scale);
                if test(interp, dt, BinaryOp::Ge, &Value::float(scale))? {
                    break;
                }
            }
            (picked.1, picked.0)
        }
    };
    let scaled = binary(interp, dt, BinaryOp::Div, &Value::float(scale))?;
    let args = Value::tuple(vec![Value::int(precision), scaled, Value::string(unit)]);
    let out = binary(interp, &Value::string("%.*g %s"), BinaryOp::Mod, &args)?;
    Ok(extract_str_value(&out))
}

/// Run `body` as the `try:` of a bare `except:` that prints the timed code's
/// traceback with `t.print_exc()` and makes `main()` return 1.
fn try_timed<T>(
    interp: &mut Interpreter,
    t: &Value,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, Value>> {
    let saved_frames = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match body(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    let Ok(exc) = interp.materialize_pyerror(error.clone()) else {
        return Err(error);
    };
    // The `except:` clause's `__traceback__` is the frames captured while the
    // error unwound out of the timed code.
    let catch_lineno = pyrust_core::get_current_vm_line();
    interp.record_caught_exception_traceback(&exc, catch_lineno as u32, false);
    // Inside the `except:` clause `sys.exception()` is the caught exception.
    let previous = interp.active_exception.replace(exc);
    let printed = call_method(interp, t, "print_exc", &[]);
    interp.active_exception = previous;
    // Leaving the handler drops the frames captured while it unwound.
    pyrust_core::reset_captured_error_frames();
    for frame in saved_frames.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
    printed?;
    Ok(Err(Value::int(1)))
}

/// `main(args=None, *, _wrap_timer=None)`.
fn main_impl(interp: &mut Interpreter, args: Value, wrap_timer: Value) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    let args = if matches!(args.kind(), ValueKind::None) {
        // `sys.argv[1:]`
        let argv = interp.get_attr(&sys, "argv")?;
        let items = interp.collect_iterable(&argv)?;
        Value::list(items.into_iter().skip(1).collect())
    } else {
        args
    };
    let getopt = interp.load_module("getopt")?;
    let parsed = {
        let getopt_fn = interp.get_attr(&getopt, "getopt")?;
        let long = Value::list(
            [
                "number=", "setup=", "repeat=", "process", "verbose", "unit=", "help",
            ]
            .into_iter()
            .map(Value::string)
            .collect(),
        );
        call_pos(
            interp,
            getopt_fn,
            &[args, Value::string("n:u:s:r:pvh"), long],
        )
    };
    let parsed = match parsed {
        Ok(parsed) => parsed,
        Err(error) => {
            let Ok(exc) = interp.materialize_pyerror(error.clone()) else {
                return Err(error);
            };
            let getopt_error = interp.get_attr(&getopt, "error")?;
            let matches = call_builtin(interp, "isinstance", &[exc.clone(), getopt_error])?;
            if !truthy(interp, &matches)? {
                return Err(error);
            }
            pyrust_core::reset_captured_error_frames();
            print_values(interp, &[exc], &[])?;
            print_values(
                interp,
                &[Value::string("use -h/--help for command line help")],
                &[],
            )?;
            return Ok(Value::int(2));
        }
    };
    let [opts, args] = <[Value; 2]>::try_from(interp.collect_iterable(&parsed)?)
        .map_err(|_| PyError::named("ValueError", "getopt returned an unexpected result"))?;

    let mut timer = default_timer_value(interp)?;
    let stmt = {
        let joined = call_method(interp, &Value::string("\n"), "join", &[args])?;
        if truthy(interp, &joined)? {
            joined
        } else {
            Value::string("pass")
        }
    };
    let mut number = Value::int(0); // auto-determine
    let mut setup: Vec<Value> = Vec::new();
    let mut repeat = Value::int(DEFAULT_REPEAT);
    let mut verbose = 0_i64;
    let mut time_unit: Option<String> = None;
    let mut precision = 3_i64;
    for item in interp.collect_iterable(&opts)? {
        let pair = interp.collect_iterable(&item)?;
        let [o, a] = <[Value; 2]>::try_from(pair)
            .map_err(|_| PyError::named("ValueError", "getopt returned an unexpected option"))?;
        let o = extract_str_value(&o);
        match o.as_str() {
            "-n" | "--number" => number = call_builtin(interp, "int", &[a])?,
            "-s" | "--setup" => setup.push(a),
            "-u" | "--unit" => {
                let name = extract_str_value(&a);
                if UNITS.iter().any(|(unit, _)| *unit == name) {
                    time_unit = Some(name);
                } else {
                    let stderr = sys_stderr(interp)?;
                    print_values(
                        interp,
                        &[Value::string(
                            "Unrecognized unit. Please select nsec, usec, msec, or sec.",
                        )],
                        &[("file", stderr)],
                    )?;
                    return Ok(Value::int(2));
                }
            }
            "-r" | "--repeat" => {
                repeat = call_builtin(interp, "int", &[a])?;
                if test(interp, &repeat, BinaryOp::Le, &Value::int(0))? {
                    repeat = Value::int(1);
                }
            }
            "-p" | "--process" => {
                let time = interp.load_module("time")?;
                timer = interp.get_attr(&time, "process_time")?;
            }
            "-v" | "--verbose" => {
                if verbose != 0 {
                    precision += 1;
                }
                verbose += 1;
            }
            "-h" | "--help" => {
                let doc = global(interp, "__doc__")?;
                print_values(interp, &[doc], &[("end", Value::string(" "))])?;
                return Ok(Value::int(0));
            }
            _ => {}
        }
    }
    let setup = {
        let joined = call_method(interp, &Value::string("\n"), "join", &[Value::list(setup)])?;
        if truthy(interp, &joined)? {
            joined
        } else {
            Value::string("pass")
        }
    };

    // Include the current directory, so that local imports work (sys.path
    // contains the directory of this script, rather than the current
    // directory).
    let os = interp.load_module("os")?;
    let path = interp.get_attr(&sys, "path")?;
    let curdir = interp.get_attr(&os, "curdir")?;
    call_method(interp, &path, "insert", &[Value::int(0), curdir])?;
    if !matches!(wrap_timer.kind(), ValueKind::None) {
        timer = call_pos(interp, wrap_timer, &[timer])?;
    }

    let timer_class = global(interp, "Timer")?;
    let t = call_pos(interp, timer_class, &[stmt, setup, timer])?;
    if test(interp, &number, BinaryOp::Eq, &Value::int(0))? {
        // determine number so that 0.2 <= total time < 2.0
        let callback = if verbose != 0 {
            let functools = interp.load_module("functools")?;
            let partial = interp.get_attr(&functools, "partial")?;
            call_pos(
                interp,
                partial,
                &[
                    Value::builtin_function(VERBOSE_CALLBACK),
                    Value::int(precision),
                ],
            )?
        } else {
            Value::none()
        };
        let ranged = try_timed(interp, &t, |interp| {
            call_method(interp, &t, "autorange", &[callback])
        })?;
        let ranged = match ranged {
            Ok(ranged) => ranged,
            Err(code) => return Ok(code),
        };
        let pair = interp.collect_iterable(&ranged)?;
        number = match <[Value; 2]>::try_from(pair) {
            Ok([number, _]) => number,
            Err(items) => {
                return Err(PyError::named(
                    "ValueError",
                    if items.len() < 2 {
                        format!(
                            "not enough values to unpack (expected 2, got {})",
                            items.len()
                        )
                    } else {
                        format!(
                            "too many values to unpack (expected 2, got {})",
                            items.len()
                        )
                    },
                ));
            }
        };
        if verbose != 0 {
            print_values(interp, &[], &[])?;
        }
    }

    let raw_timings = try_timed(interp, &t, |interp| {
        call_method(interp, &t, "repeat", &[repeat.clone(), number.clone()])
    })?;
    let raw_timings = match raw_timings {
        Ok(raw_timings) => raw_timings,
        Err(code) => return Ok(code),
    };
    let raw_list = interp.collect_iterable(&raw_timings)?;

    let unit = time_unit.as_deref();
    if verbose != 0 {
        let mut formatted = Vec::with_capacity(raw_list.len());
        for dt in &raw_list {
            formatted.push(Value::string(format_time(interp, dt, unit, precision)?));
        }
        let joined = call_method(
            interp,
            &Value::string(", "),
            "join",
            &[Value::list(formatted)],
        )?;
        let line = binary(
            interp,
            &Value::string("raw times: %s"),
            BinaryOp::Mod,
            &joined,
        )?;
        print_values(interp, &[line], &[])?;
        print_values(interp, &[], &[])?;
    }
    let mut timings = Vec::with_capacity(raw_list.len());
    for dt in &raw_list {
        timings.push(binary(interp, dt, BinaryOp::Div, &number)?);
    }
    let timings = Value::list(timings);

    let best = call_builtin(interp, "min", std::slice::from_ref(&timings))?;
    let plural = test(interp, &number, BinaryOp::Ne, &Value::int(1))?;
    let best_text = format_time(interp, &best, unit, precision)?;
    let line = binary(
        interp,
        &Value::string("%d loop%s, best of %d: %s per loop"),
        BinaryOp::Mod,
        &Value::tuple(vec![
            number.clone(),
            Value::string(if plural { "s" } else { "" }),
            repeat.clone(),
            Value::string(best_text.clone()),
        ]),
    )?;
    print_values(interp, &[line], &[])?;

    let best = call_builtin(interp, "min", std::slice::from_ref(&timings))?;
    let worst = call_builtin(interp, "max", std::slice::from_ref(&timings))?;
    let four_best = binary(interp, &best, BinaryOp::Mul, &Value::int(4))?;
    if test(interp, &worst, BinaryOp::Ge, &four_best)? {
        let warnings = interp.load_module("warnings")?;
        let warn_explicit = interp.get_attr(&warnings, "warn_explicit")?;
        let worst_text = format_time(interp, &worst, unit, precision)?;
        let best_text = format_time(interp, &best, unit, precision)?;
        let message = format!(
            "The test results are likely unreliable. The worst time ({worst_text}) was more than four times slower than the best time ({best_text})."
        );
        let user_warning = builtin(interp, "UserWarning")?;
        call_pos(
            interp,
            warn_explicit,
            &[
                Value::string(message),
                user_warning,
                Value::string(""),
                Value::int(0),
            ],
        )?;
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Module setup
// ---------------------------------------------------------------------------

fn all_list() -> Value {
    Value::list(ALL.iter().map(|name| Value::string(*name)).collect())
}

/// The docstring of a native `timeit` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Bind the names `Lib/timeit.py` creates at import time that are not
/// callables: the `import`ed modules, `default_timer` and `_globals`.
pub(crate) fn prepare_module(interp: &mut Interpreter, module: &Value) {
    // `import gc, itertools, sys, time`
    for name in ["gc", "itertools", "sys", "time"] {
        if let Ok(dep) = interp.load_module(name) {
            let _ = interp.assign_attr(module.clone(), name, dep);
        }
    }
    if let Ok(timer) = default_timer_value(interp) {
        let _ = interp.assign_attr(module.clone(), "default_timer", timer);
    }
    if let Ok(globals) = builtin(interp, "globals") {
        let _ = interp.assign_attr(module.clone(), "_globals", globals);
    }
    // The verbose-mode callback is an implementation detail of `main()`.
    if let ValueKind::PyModule(rc) = module.kind() {
        rc.borrow_mut().attrs.shift_remove("_verbose_callback");
    }
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
        "dummy_src_name" => Value::string("<timeit-src>"),
        "default_number" => Value::int(DEFAULT_NUMBER),
        "default_repeat" => Value::int(DEFAULT_REPEAT),
        "template" => Value::string(docs::TEMPLATE),
    }

    class Timer {
        constants {
            "__doc__" => Value::string(docs::CLASS_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_TIMER_INIT, args)?;
            let this = b.take_or_none(0);
            let stmt = b.take_or(1, || Value::string("pass"));
            let setup = b.take_or(2, || Value::string("pass"));
            let timer = match b.take(3) {
                Some(timer) => timer,
                None => default_timer_value(_interp)?,
            };
            let globals = b.take_or_none(4);
            timer_init(_interp, &this, stmt, setup, timer, globals)?;
            Ok(Value::none())
        }

        fn print_exc(args) -> Result<Value> {
            let mut b = bind(&SIG_PRINT_EXC, args)?;
            let this = b.take_or_none(0);
            let file = b.take_or_none(1);
            timer_print_exc(_interp, &this, file)?;
            Ok(Value::none())
        }

        fn timeit(args) -> Result<Value> {
            let mut b = bind(&SIG_TIMER_TIMEIT, args)?;
            let this = b.take_or_none(0);
            let number = b.take_or(1, || Value::int(DEFAULT_NUMBER));
            timer_timeit(_interp, &this, number)
        }

        fn repeat(args) -> Result<Value> {
            let mut b = bind(&SIG_TIMER_REPEAT, args)?;
            let this = b.take_or_none(0);
            let repeat = b.take_or(1, || Value::int(DEFAULT_REPEAT));
            let number = b.take_or(2, || Value::int(DEFAULT_NUMBER));
            timer_repeat(_interp, &this, repeat, number)
        }

        fn autorange(args) -> Result<Value> {
            let mut b = bind(&SIG_AUTORANGE, args)?;
            let this = b.take_or_none(0);
            let callback = b.take_or_none(1);
            timer_autorange(_interp, &this, callback)
        }
    }

    fn reindent(args) -> Result<Value> {
        let mut b = bind(&SIG_REINDENT, args)?;
        let src = b.take_or_none(0);
        let indent = b.take_or_none(1);
        // `src.replace("\n", "\n" + " " * indent)`
        let pad = binary(_interp, &Value::string(" "), BinaryOp::Mul, &indent)?;
        let sep = binary(_interp, &Value::string("\n"), BinaryOp::Add, &pad)?;
        call_method(_interp, &src, "replace", &[Value::string("\n"), sep])
    }

    fn timeit(args) -> Result<Value> {
        let mut b = bind(&SIG_TIMEIT, args)?;
        let stmt = b.take_or(0, || Value::string("pass"));
        let setup = b.take_or(1, || Value::string("pass"));
        let timer = match b.take(2) {
            Some(timer) => timer,
            None => default_timer_value(_interp)?,
        };
        let number = b.take_or(3, || Value::int(DEFAULT_NUMBER));
        let globals = b.take_or_none(4);
        let class = global(_interp, "Timer")?;
        let t = call_pos(_interp, class, &[stmt, setup, timer, globals])?;
        call_method(_interp, &t, "timeit", &[number])
    }

    fn repeat(args) -> Result<Value> {
        let mut b = bind(&SIG_REPEAT, args)?;
        let stmt = b.take_or(0, || Value::string("pass"));
        let setup = b.take_or(1, || Value::string("pass"));
        let timer = match b.take(2) {
            Some(timer) => timer,
            None => default_timer_value(_interp)?,
        };
        let repeat = b.take_or(3, || Value::int(DEFAULT_REPEAT));
        let number = b.take_or(4, || Value::int(DEFAULT_NUMBER));
        let globals = b.take_or_none(5);
        let class = global(_interp, "Timer")?;
        let t = call_pos(_interp, class, &[stmt, setup, timer, globals])?;
        call_method(_interp, &t, "repeat", &[repeat, number])
    }

    fn main(args) -> Result<Value> {
        let mut b = bind(&SIG_MAIN, args)?;
        let argv = b.take_or_none(0);
        let wrap_timer = b.take_or_none(1);
        main_impl(_interp, argv, wrap_timer)
    }

    fn _verbose_callback(args) -> Result<Value> {
        let mut b = bind(&SIG_VERBOSE_CALLBACK, args)?;
        let precision = b.take_or_none(0);
        let number = b.take_or_none(1);
        let time_taken = b.take_or_none(2);
        verbose_callback(_interp, precision, number, time_taken)?;
        Ok(Value::none())
    }
}
