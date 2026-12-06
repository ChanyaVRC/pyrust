// `asyncio.__main__` submodule — 100% native Rust port of CPython 3.12.3's
// `Lib/asyncio/__main__.py` (issue #3902).
//
// Provides `python -m asyncio`, the interactive async REPL supporting
// top-level `await`, `async for`, and `async with` via
// `ast.PyCF_ALLOW_TOP_LEVEL_AWAIT`, `AsyncIOInteractiveConsole`, and
// `REPLThread`.
//
// Reference: <https://docs.python.org/3.12/library/asyncio.html#asyncio-cli>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::bz2::support::{call, call_kw, method};
use crate::builtin_modules::cli_support::{is_instance, str_of, text};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::link_class_bases;
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyDict, PyInstance, PyKey, PyModule, Value, ValueKind};

const SIG_CONSOLE_INIT: Sig = Sig {
    qualname: "AsyncIOInteractiveConsole.__init__",
    params: &["self", "locals", "loop"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_RUNCODE: Sig = Sig {
    qualname: "AsyncIOInteractiveConsole.runcode",
    params: &["self", "code"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_THREAD_RUN: Sig = Sig {
    qualname: "REPLThread.run",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

/// Native state held by `_pyrust_cli._AsyncioReplCallback` — the closure
/// scheduled on the event loop thread via `loop.call_soon_threadsafe()`.
pub(crate) struct ReplCallbackState {
    pub(crate) console: Value,
    pub(crate) code: Value,
    pub(crate) future: Value,
}

/// Set `asyncio.__main__.<name> = value`.
fn set_main_attr(interp: &mut Interpreter, name: &str, value: Value) -> Result<()> {
    let mod_val = interp.load_module("asyncio.__main__")?;
    interp.assign_attr(mod_val, name, value)
}

/// Read `asyncio.__main__.<name>` if present.
fn get_main_attr(interp: &mut Interpreter, name: &str) -> Option<Value> {
    let mod_val = interp.load_module("asyncio.__main__").ok()?;
    interp.get_attr(&mod_val, name).ok()
}

/// Materialize `err`, attach any captured VM frames onto `exc.__traceback__`,
/// and clear the thread-local captured-frame buffer.
fn materialize_with_traceback(interp: &mut Interpreter, err: PyError) -> Result<Value> {
    let exc = interp.materialize_pyerror(err)?;
    let catch_lineno = pyrust_core::get_current_vm_line();
    interp.record_caught_exception_traceback(&exc, catch_lineno as u32, false);
    pyrust_core::reset_captured_error_frames();
    Ok(exc)
}

/// Check `isinstance(exc, builtins.<exc_name>)`.
fn is_builtin_exc(interp: &mut Interpreter, exc: &Value, exc_name: &str) -> Result<bool> {
    let builtins = interp.load_module("builtins")?;
    let cls = interp.get_attr(&builtins, exc_name)?;
    is_instance(interp, exc, &cls)
}

/// Body of the `callback()` closure scheduled on the event loop thread in
/// `AsyncIOInteractiveConsole.runcode(self, code)`.
pub(crate) fn run_callback_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let (console, code, future) =
        with_native_state::<ReplCallbackState, _>(this, "_AsyncioReplCallback", |st| {
            Ok((st.console.clone(), st.code.clone(), st.future.clone()))
        })?;

    set_main_attr(interp, "repl_future", Value::none())?;
    set_main_attr(interp, "repl_future_interrupted", Value::bool_(false))?;

    let types_mod = interp.load_module("types")?;
    let fn_type = interp.get_attr(&types_mod, "FunctionType")?;
    let locals = interp.get_attr(&console, "locals")?;
    let func = call(interp, fn_type, &[code, locals])?;

    let coro = match call(interp, func, &[]) {
        Ok(val) => val,
        Err(err) => {
            let exc = materialize_with_traceback(interp, err)?;
            if is_builtin_exc(interp, &exc, "SystemExit")? {
                return Err(PyError::raised(exc));
            }
            if is_builtin_exc(interp, &exc, "KeyboardInterrupt")? {
                set_main_attr(interp, "repl_future_interrupted", Value::bool_(true))?;
                method(interp, &future, "set_exception", &[exc])?;
                return Ok(Value::none());
            }
            method(interp, &future, "set_exception", &[exc])?;
            return Ok(Value::none());
        }
    };

    let inspect_mod = interp.load_module("inspect")?;
    let is_coro = method(
        interp,
        &inspect_mod,
        "iscoroutine",
        std::slice::from_ref(&coro),
    )?;
    if !interp.truthy_value(&is_coro)? {
        method(interp, &future, "set_result", &[coro])?;
        return Ok(Value::none());
    }

    let chain_outcome: Result<()> = (|| {
        let loop_val = interp.get_attr(&console, "loop")?;
        let task = method(interp, &loop_val, "create_task", &[coro])?;
        set_main_attr(interp, "repl_future", task.clone())?;
        let futures_mod = interp.load_module("asyncio.futures")?;
        method(
            interp,
            &futures_mod,
            "_chain_future",
            &[task, future.clone()],
        )?;
        Ok(())
    })();

    if let Err(err) = chain_outcome {
        let exc = materialize_with_traceback(interp, err)?;
        method(interp, &future, "set_exception", &[exc])?;
    }

    Ok(Value::none())
}

/// Allocate a `_pyrust_cli._AsyncioReplCallback` callable instance.
fn make_repl_callback(
    interp: &mut Interpreter,
    console: Value,
    code: Value,
    future: Value,
) -> Result<Value> {
    let cli_mod = interp.load_module("_pyrust_cli")?;
    let cls_val = interp.get_attr(&cli_mod, "_AsyncioReplCallback")?;
    let ValueKind::PyClass(cls_rc) = cls_val.kind() else {
        return Err(PyError::runtime(
            "_pyrust_cli._AsyncioReplCallback is not a class".to_string(),
        ));
    };
    let inst = Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls_rc),
        attrs: InstanceAttrs::new(),
    }));
    if pyrust_core::gc_track_returns_pending(&inst) {
        interp.arm_gc_hook();
    }
    let val = Value::py_instance(inst);
    set_native_state(
        &val,
        ReplCallbackState {
            console,
            code,
            future,
        },
    )?;
    Ok(val)
}

/// `AsyncIOInteractiveConsole.__init__(self, locals, loop)`.
fn console_init_impl(
    interp: &mut Interpreter,
    this: &Value,
    locals: Value,
    loop_val: Value,
) -> Result<()> {
    let code_mod = interp.load_module("code")?;
    let ic_cls = interp.get_attr(&code_mod, "InteractiveConsole")?;
    method(interp, &ic_cls, "__init__", &[this.clone(), locals])?;

    let ast_mod = interp.load_module("ast")?;
    let allow_tla = interp.get_attr(&ast_mod, "PyCF_ALLOW_TOP_LEVEL_AWAIT")?;
    let compile_obj = interp.get_attr(this, "compile")?;
    let compiler = interp.get_attr(&compile_obj, "compiler")?;
    let flags = interp.get_attr(&compiler, "flags")?;
    let new_flags = interp.eval_binary(flags, BinaryOp::BitOr, allow_tla)?;
    interp.assign_attr(compiler, "flags", new_flags)?;

    interp.assign_attr(this.clone(), "loop", loop_val)?;
    Ok(())
}

/// `AsyncIOInteractiveConsole.runcode(self, code)`.
fn console_runcode_impl(interp: &mut Interpreter, this: &Value, code: Value) -> Result<Value> {
    let cf_mod = interp.load_module("concurrent.futures")?;
    let future_cls = interp.get_attr(&cf_mod, "Future")?;
    let future = call(interp, future_cls, &[])?;

    let callback = make_repl_callback(interp, this.clone(), code, future.clone())?;
    let loop_val = interp.get_attr(this, "loop")?;
    method(interp, &loop_val, "call_soon_threadsafe", &[callback])?;

    let saved_frames = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    match method(interp, &future, "result", &[]) {
        Ok(result) => Ok(result),
        Err(err) => {
            let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
                return Err(err);
            };
            if is_builtin_exc(interp, &exc, "SystemExit")? {
                return Err(PyError::raised(exc));
            }
            let catch_lineno = pyrust_core::get_current_vm_line();
            interp.record_caught_exception_traceback(&exc, catch_lineno as u32, false);
            let previous = interp.active_exception.replace(exc);
            let interrupted = get_main_attr(interp, "repl_future_interrupted")
                .map(|v| interp.truthy_value(&v))
                .transpose()?
                .unwrap_or(false);
            let outcome = if interrupted {
                method(interp, this, "write", &[text("\nKeyboardInterrupt\n")])
                    .map(|_| Value::none())
            } else {
                method(interp, this, "showtraceback", &[]).map(|_| Value::none())
            };
            interp.active_exception = previous;
            pyrust_core::reset_captured_error_frames();
            for frame in saved_frames.into_iter().flatten().rev() {
                pyrust_core::record_traceback_frame(frame);
            }
            outcome
        }
    }
}

/// `REPLThread.run(self)`.
fn repl_thread_run_impl(interp: &mut Interpreter) -> Result<()> {
    let sys = interp.load_module("sys")?;
    let version_val = interp.get_attr(&sys, "version")?;
    let version = str_of(interp, &version_val)?;
    let platform_val = interp.get_attr(&sys, "platform")?;
    let platform = str_of(interp, &platform_val)?;
    let ps1 = match interp.get_attr(&sys, "ps1") {
        Ok(val) => str_of(interp, &val)?,
        Err(_) => ">>> ".to_string(),
    };
    let banner = format!(
        "asyncio REPL {version} on {platform}\n\
         Use \"await\" directly instead of \"asyncio.run()\".\n\
         Type \"help\", \"copyright\", \"credits\" or \"license\" \
         for more information.\n\
         {ps1}import asyncio"
    );

    let console = get_main_attr(interp, "console")
        .ok_or_else(|| PyError::named("NameError", "name 'console' is not defined"))?;
    let loop_val = get_main_attr(interp, "loop")
        .ok_or_else(|| PyError::named("NameError", "name 'loop' is not defined"))?;

    let interact_fn = interp.get_attr(&console, "interact")?;
    let interact_res = call_kw(
        interp,
        interact_fn,
        &[],
        &[
            ("banner", Value::string(banner)),
            ("exitmsg", text("exiting asyncio REPL...")),
        ],
    );

    // `finally:` block from `Lib/asyncio/__main__.py`.
    let cleanup_res: Result<()> = (|| {
        let warnings_mod = interp.load_module("warnings")?;
        let builtins = interp.load_module("builtins")?;
        let runtime_warning = interp.get_attr(&builtins, "RuntimeWarning")?;
        let filterwarnings_fn = interp.get_attr(&warnings_mod, "filterwarnings")?;
        call_kw(
            interp,
            filterwarnings_fn,
            &[text("ignore")],
            &[
                ("message", text(r"^coroutine .* was never awaited$")),
                ("category", runtime_warning),
            ],
        )?;
        let stop_fn = interp.get_attr(&loop_val, "stop")?;
        method(interp, &loop_val, "call_soon_threadsafe", &[stop_fn])?;
        Ok(())
    })();

    interact_res?;
    cleanup_res?;
    Ok(())
}

/// Entry point for `python -m asyncio` and `runpy.run_module("asyncio", run_name="__main__")`.
pub(crate) fn run_main(interp: &mut Interpreter, main_ns: Option<&Value>) -> Result<Value> {
    let asyncio_mod = interp.load_module("asyncio")?;
    let this_mod = interp.load_module("asyncio.__main__")?;
    let builtins = interp.load_module("builtins")?;

    let loop_val = method(interp, &asyncio_mod, "new_event_loop", &[])?;
    method(
        interp,
        &asyncio_mod,
        "set_event_loop",
        std::slice::from_ref(&loop_val),
    )?;

    // Build `repl_locals = {'asyncio': asyncio}` plus the standard module dunders.
    let repl_locals = Value::dict(PyDict::default());
    repl_locals.dict_insert(PyKey::str_from("asyncio"), asyncio_mod)?;

    let source_ns: Option<Value> = match main_ns {
        Some(ns) => Some(ns.clone()),
        None => interp
            .load_module("__main__")
            .ok()
            .and_then(|m| interp.get_attr(&m, "__dict__").ok()),
    };

    for key in [
        "__name__",
        "__package__",
        "__loader__",
        "__spec__",
        "__builtins__",
        "__file__",
    ] {
        let from_src = source_ns.as_ref().and_then(|ns| {
            ns.dict_with(|d| d.get(&PyKey::str_from(key)).cloned())
                .flatten()
        });
        let val = match key {
            "__name__" => from_src.unwrap_or_else(|| text("__main__")),
            "__package__" => match from_src {
                Some(v) if !v.is_none() && v.as_str() != Some("") => v,
                _ => text("asyncio"),
            },
            "__builtins__" => from_src.unwrap_or_else(|| builtins.clone()),
            "__file__" => match from_src {
                Some(v) if !v.is_none() => v,
                _ => text("__main__.py"),
            },
            _ => from_src
                .or_else(|| interp.get_attr(&this_mod, key).ok())
                .unwrap_or_else(Value::none),
        };
        repl_locals.dict_insert(PyKey::str_from(key), val)?;
    }

    let console_cls = interp.get_attr(&this_mod, "AsyncIOInteractiveConsole")?;
    let console = call(interp, console_cls, &[repl_locals, loop_val.clone()])?;

    interp.assign_attr(this_mod.clone(), "loop", loop_val.clone())?;
    interp.assign_attr(this_mod.clone(), "console", console)?;
    interp.assign_attr(this_mod.clone(), "repl_future", Value::none())?;
    interp.assign_attr(
        this_mod.clone(),
        "repl_future_interrupted",
        Value::bool_(false),
    )?;

    // `try: import readline  except ImportError: pass`
    if let Err(err) = interp.load_module("readline") {
        let is_import_err = interp
            .materialize_pyerror(err.clone())
            .ok()
            .and_then(|exc| is_builtin_exc(interp, &exc, "ImportError").ok())
            .unwrap_or(false);
        if is_import_err {
            pyrust_core::reset_captured_error_frames();
        } else {
            return Err(err);
        }
    }

    let repl_thread_cls = interp.get_attr(&this_mod, "REPLThread")?;
    let repl_thread = call(interp, repl_thread_cls, &[])?;
    interp.assign_attr(repl_thread.clone(), "daemon", Value::bool_(true))?;
    interp.assign_attr(this_mod.clone(), "repl_thread", repl_thread.clone())?;
    method(interp, &repl_thread, "start", &[])?;

    loop {
        match method(interp, &loop_val, "run_forever", &[]) {
            Ok(_) => break,
            Err(err) => {
                let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
                    return Err(err);
                };
                if is_builtin_exc(interp, &exc, "KeyboardInterrupt")? {
                    pyrust_core::reset_captured_error_frames();
                    if let Some(rf) = get_main_attr(interp, "repl_future")
                        && interp.truthy_value(&rf)?
                    {
                        let done = method(interp, &rf, "done", &[])?;
                        if !interp.truthy_value(&done)? {
                            method(interp, &rf, "cancel", &[])?;
                            set_main_attr(interp, "repl_future_interrupted", Value::bool_(true))?;
                        }
                    }
                    continue;
                }
                return Err(err);
            }
        }
    }

    Ok(Value::none())
}

/// Post-load initialization: link `AsyncIOInteractiveConsole(code.InteractiveConsole)`
/// and `REPLThread(threading.Thread)`, and bind CPython's `Lib/asyncio/__main__.py`
/// module-level imports.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let ast_mod = interp.load_module("ast")?;
    let asyncio_mod = interp.load_module("asyncio")?;
    let code_mod = interp.load_module("code")?;
    let concurrent_mod = interp.load_module("concurrent")?;
    let _ = interp.load_module("concurrent.futures")?;
    let futures_mod = interp.load_module("asyncio.futures")?;
    let inspect_mod = interp.load_module("inspect")?;
    let sys_mod = interp.load_module("sys")?;
    let threading_mod = interp.load_module("threading")?;
    let types_mod = interp.load_module("types")?;
    let warnings_mod = interp.load_module("warnings")?;

    let ic_cls = interp.get_attr(&code_mod, "InteractiveConsole")?;
    if let Some(cls_val) = module.borrow().get_attr_value("AsyncIOInteractiveConsole")
        && let ValueKind::PyClass(cls_rc) = cls_val.kind()
        && let ValueKind::PyClass(base_rc) = ic_cls.kind()
    {
        link_class_bases(cls_rc, vec![Rc::clone(base_rc)]);
    }

    let thread_cls = interp.get_attr(&threading_mod, "Thread")?;
    if let Some(cls_val) = module.borrow().get_attr_value("REPLThread")
        && let ValueKind::PyClass(cls_rc) = cls_val.kind()
        && let ValueKind::PyClass(base_rc) = thread_cls.kind()
    {
        link_class_bases(cls_rc, vec![Rc::clone(base_rc)]);
    }

    let mut m = module.borrow_mut();
    m.insert_attr("ast".to_string(), ast_mod);
    m.insert_attr("asyncio".to_string(), asyncio_mod);
    m.insert_attr("code".to_string(), code_mod);
    m.insert_attr("concurrent".to_string(), concurrent_mod);
    m.insert_attr("futures".to_string(), futures_mod);
    m.insert_attr("inspect".to_string(), inspect_mod);
    m.insert_attr("sys".to_string(), sys_mod);
    m.insert_attr("threading".to_string(), threading_mod);
    m.insert_attr("types".to_string(), types_mod);
    m.insert_attr("warnings".to_string(), warnings_mod);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("asyncio"),
    }

    class AsyncIOInteractiveConsole {
        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_CONSOLE_INIT, args)?;
            let this = b.take_or_none(0);
            let locals = b.take_or_none(1);
            let loop_val = b.take_or_none(2);
            console_init_impl(_interp, &this, locals, loop_val)?;
            Ok(Value::none())
        }

        fn runcode(args) -> Result<Value> {
            let mut b = bind(&SIG_RUNCODE, args)?;
            let this = b.take_or_none(0);
            let code = b.take_or_none(1);
            console_runcode_impl(_interp, &this, code)
        }
    }

    class REPLThread {
        fn run(args) -> Result<Value> {
            let mut b = bind(&SIG_THREAD_RUN, args)?;
            let _this = b.take_or_none(0);
            repl_thread_run_impl(_interp)?;
            Ok(Value::none())
        }
    }
}
