// `codeop` module — 100% native Rust port of CPython 3.12.3's `Lib/codeop.py`
// (issues #3228, #3515); no Python source is injected.
//
// `Lib/codeop.py` decides whether a command typed at an interactive prompt is
// complete (a code object), incomplete (`None`) or wrong (the `SyntaxError`),
// by compiling it with `PyCF_DONT_IMPLY_DEDENT | PyCF_ALLOW_INCOMPLETE_INPUT`
// — the flags make `compile()` raise `SyntaxError("incomplete input")` when
// the text ends where more input could still complete it — and, failing that,
// once more with a newline appended.  `Compile` / `CommandCompiler` remember
// the `__future__` statements they have compiled.
//
// The port mirrors it line by line and keeps its late-bound structure: every
// step goes back through `self` / the module namespace — the module globals
// `_maybe_compile`, `_compile`, `Compile`, `_features`, `warnings`, the flag
// constants, ... — so subclasses, monkey-patching and user-replaced globals
// behave as in CPython.  `compile()` itself is the builtin.
//
// Reference: <https://docs.python.org/3.12/library/codeop.html>

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, extract_str_value, is_str_or_str_subclass};
use crate::value::{Value, ValueKind};

#[path = "codeop/docs.rs"]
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

const SIG_MAYBE_COMPILE: Sig = sig(
    "_maybe_compile",
    &["compiler", "source", "filename", "symbol"],
    0,
);
const SIG_IS_SYNTAX_ERROR: Sig = sig("_is_syntax_error", &["err1", "err2"], 0);
const SIG_COMPILE: Sig = sig(
    "_compile",
    &["source", "filename", "symbol", "incomplete_input"],
    1,
);
const SIG_COMPILE_COMMAND: Sig = sig("compile_command", &["source", "filename", "symbol"], 2);
const SIG_COMPILE_INIT: Sig = sig("Compile.__init__", &["self"], 0);
const SIG_COMPILE_CALL: Sig = Sig {
    qualname: "Compile.__call__",
    params: &["self", "source", "filename", "symbol"],
    defaults: 0,
    kwonly: &[],
    var_kw: true,
};
const SIG_COMMAND_COMPILER_INIT: Sig = sig("CommandCompiler.__init__", &["self"], 0);
const SIG_COMMAND_COMPILER_CALL: Sig = sig(
    "CommandCompiler.__call__",
    &["self", "source", "filename", "symbol"],
    2,
);

/// `__all__`.
const ALL: &[&str] = &["compile_command", "Compile", "CommandCompiler"];

/// `PyCF_DONT_IMPLY_DEDENT` / `PyCF_ALLOW_INCOMPLETE_INPUT`, as in
/// `Include/cpython/compile.h`.
const PYCF_DONT_IMPLY_DEDENT: i64 = 0x200;
const PYCF_ALLOW_INCOMPLETE_INPUT: i64 = 0x4000;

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

/// A builtin function or class (`compile`, `str`, `SyntaxError`, ...).
fn builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

fn call_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let func = builtin(interp, name)?;
    call_pos(interp, func, args)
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
    interp.load_module("codeop")
}

/// A module global of `codeop`.
fn global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = this_module(interp)?;
    interp.get_attr(&module, name)
}

/// The global `compile` the module's code names: a module attribute when one
/// shadows it, the builtin otherwise.
fn compile_function(interp: &mut Interpreter) -> Result<Value> {
    let module = this_module(interp)?;
    if let ValueKind::PyModule(rc) = module.kind() {
        let shadow = rc.borrow().attrs.get("compile").cloned();
        if let Some(shadow) = shadow {
            return Ok(shadow);
        }
    }
    builtin(interp, "compile")
}

// --- `try: ... except SyntaxError:` -----------------------------------------

/// Whether `exc` is a `SyntaxError`.
fn is_syntax_error_instance(interp: &mut Interpreter, exc: &Value) -> Result<bool> {
    let class = builtin(interp, "SyntaxError")?;
    let matches = call_builtin(interp, "isinstance", &[exc.clone(), class])?;
    truthy(interp, &matches)
}

/// Run `body` as the `try:` of an `except SyntaxError:` clause: a
/// `SyntaxError` it raises is returned as `Ok(Err(exception))`, any other
/// error propagates.
fn try_syntax_error(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<Value>,
) -> Result<std::result::Result<Value, Value>> {
    let saved_frames = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match body(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    let Ok(exc) = interp.materialize_pyerror(error.clone()) else {
        return Err(error);
    };
    if !is_syntax_error_instance(interp, &exc)? {
        return Err(error);
    }
    // The exception is handled here: drop the frames captured while it
    // unwound, keeping those of any exception already being handled.
    pyrust_core::reset_captured_error_frames();
    for frame in saved_frames.into_iter().flatten().rev() {
        pyrust_core::record_traceback_frame(frame);
    }
    Ok(Err(exc))
}

// --- `with warnings.catch_warnings():` --------------------------------------

/// Run `body` inside `with warnings.catch_warnings():` followed by
/// `warnings.simplefilter("ignore", (SyntaxWarning, DeprecationWarning))`.
fn with_ignored_warnings<T>(
    interp: &mut Interpreter,
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<T> {
    let warnings = global(interp, "warnings")?;
    let catch_warnings = interp.get_attr(&warnings, "catch_warnings")?;
    let manager = call_pos(interp, catch_warnings, &[])?;
    let exit = interp.get_attr(&manager, "__exit__")?;
    call_method(interp, &manager, "__enter__", &[])?;
    let outcome = (|| {
        let warnings = global(interp, "warnings")?;
        let simplefilter = interp.get_attr(&warnings, "simplefilter")?;
        let categories = Value::tuple(vec![
            builtin(interp, "SyntaxWarning")?,
            builtin(interp, "DeprecationWarning")?,
        ]);
        call_pos(interp, simplefilter, &[Value::string("ignore"), categories])?;
        body(interp)
    })();
    match outcome {
        Ok(value) => {
            call_pos(interp, exit, &[Value::none(), Value::none(), Value::none()])?;
            Ok(value)
        }
        Err(error) => {
            if let Ok(exc) = interp.materialize_pyerror(error.clone())
                && let Ok(class) = call_builtin(interp, "type", std::slice::from_ref(&exc))
            {
                // `catch_warnings.__exit__` never swallows an exception.
                let _ = call_pos(interp, exit, &[class, exc, Value::none()]);
            }
            Err(error)
        }
    }
}

// ---------------------------------------------------------------------------
// The functions of `Lib/codeop.py`
// ---------------------------------------------------------------------------

/// `compiler(source, filename, symbol)`, or with `incomplete_input=False`.
fn call_compiler(
    interp: &mut Interpreter,
    compiler: &Value,
    source: &Value,
    filename: &Value,
    symbol: &Value,
    incomplete_input_false: bool,
) -> Result<Value> {
    let mut args = vec![
        ExpandedCallArg {
            name: None,
            value: source.clone(),
        },
        ExpandedCallArg {
            name: None,
            value: filename.clone(),
        },
        ExpandedCallArg {
            name: None,
            value: symbol.clone(),
        },
    ];
    if incomplete_input_false {
        args.push(ExpandedCallArg {
            name: Some("incomplete_input".to_string()),
            value: Value::bool_(false),
        });
    }
    interp.call_function_expanded(compiler.clone(), &args)
}

/// `_maybe_compile(compiler, source, filename, symbol)`.
fn maybe_compile(
    interp: &mut Interpreter,
    compiler: Value,
    source: Value,
    filename: Value,
    symbol: Value,
) -> Result<Value> {
    // Check for source consisting of only blank lines and comments.
    let mut source = source;
    let lines = call_method(interp, &source, "split", &[Value::string("\n")])?;
    let mut only_blank_lines_and_comments = true;
    for line in interp.collect_iterable(&lines)? {
        let line = call_method(interp, &line, "strip", &[])?;
        if truthy(interp, &line)? {
            let first = call_method(interp, &line, "__getitem__", &[Value::int(0)])?;
            if test(interp, &first, BinaryOp::Ne, &Value::string("#"))? {
                only_blank_lines_and_comments = false;
                break; // Leave it alone.
            }
        }
    }
    if only_blank_lines_and_comments && test(interp, &symbol, BinaryOp::Ne, &Value::string("eval"))?
    {
        source = Value::string("pass"); // Replace it with a 'pass' statement
    }

    // Disable compiler warnings when checking for incomplete input.
    let incomplete = with_ignored_warnings(interp, |interp| {
        let first = try_syntax_error(interp, |interp| {
            call_compiler(interp, &compiler, &source, &filename, &symbol, false)
        })?;
        if first.is_ok() {
            return Ok(false);
        }
        // Let other compile() errors propagate.
        let with_newline = binary(interp, &source, BinaryOp::Add, &Value::string("\n"))?;
        let second = try_syntax_error(interp, |interp| {
            call_compiler(interp, &compiler, &with_newline, &filename, &symbol, false)
        })?;
        match second {
            Ok(_) => Ok(true),
            Err(exc) => {
                let message = call_builtin(interp, "str", &[exc])?;
                test(
                    interp,
                    &Value::string("incomplete input"),
                    BinaryOp::In,
                    &message,
                )
            }
        }
    })?;
    if incomplete {
        return Ok(Value::none());
    }
    call_compiler(interp, &compiler, &source, &filename, &symbol, true)
}

/// `_is_syntax_error(err1, err2)`.
fn is_syntax_error(interp: &mut Interpreter, err1: &Value, err2: &Value) -> Result<bool> {
    let rep1 = call_builtin(interp, "repr", std::slice::from_ref(err1))?;
    let rep2 = call_builtin(interp, "repr", std::slice::from_ref(err2))?;
    let never_closed = Value::string("was never closed");
    if test(interp, &never_closed, BinaryOp::In, &rep1)?
        && test(interp, &never_closed, BinaryOp::In, &rep2)?
    {
        return Ok(false);
    }
    test(interp, &rep1, BinaryOp::Eq, &rep2)
}

/// `_compile(source, filename, symbol, incomplete_input=True)`.
fn compile_source(
    interp: &mut Interpreter,
    source: Value,
    filename: Value,
    symbol: Value,
    incomplete_input: Value,
) -> Result<Value> {
    let mut flags = 0;
    if truthy(interp, &incomplete_input)? {
        flags |= global_flag(
            interp,
            "PyCF_ALLOW_INCOMPLETE_INPUT",
            PYCF_ALLOW_INCOMPLETE_INPUT,
        )?;
        flags |= global_flag(interp, "PyCF_DONT_IMPLY_DEDENT", PYCF_DONT_IMPLY_DEDENT)?;
    }
    let compile = compile_function(interp)?;
    call_pos(
        interp,
        compile,
        &[source, filename, symbol, Value::int(flags)],
    )
}

/// The integer value of the module global `name` (`default` if it is not an
/// `int` — the constants are never rebound to anything else in practice).
fn global_flag(interp: &mut Interpreter, name: &str, default: i64) -> Result<i64> {
    let value = global(interp, name)?;
    Ok(value.as_int().unwrap_or(default))
}

// ---------------------------------------------------------------------------
// Compile / CommandCompiler
// ---------------------------------------------------------------------------

/// `Compile.__init__(self)`.
fn compile_init(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let dont_imply_dedent = global(interp, "PyCF_DONT_IMPLY_DEDENT")?;
    let allow_incomplete_input = global(interp, "PyCF_ALLOW_INCOMPLETE_INPUT")?;
    let flags = binary(
        interp,
        &dont_imply_dedent,
        BinaryOp::BitOr,
        &allow_incomplete_input,
    )?;
    interp.assign_attr(this.clone(), "flags", flags)
}

/// `flags & ~<global name>`.
fn clear_flag(interp: &mut Interpreter, flags: &Value, name: &str) -> Result<Value> {
    let mask = global(interp, name)?;
    // `~mask` is `-1 - mask`.
    let inverted = binary(interp, &Value::int(-1), BinaryOp::Sub, &mask)?;
    binary(interp, flags, BinaryOp::BitAnd, &inverted)
}

/// `Compile.__call__(self, source, filename, symbol, **kwargs)`.
fn compile_call(
    interp: &mut Interpreter,
    this: &Value,
    source: Value,
    filename: Value,
    symbol: Value,
    kwargs: &[(String, Value)],
) -> Result<Value> {
    let mut flags = interp.get_attr(this, "flags")?;
    // `kwargs.get('incomplete_input', True) is False`
    let incomplete_input_is_false = kwargs
        .iter()
        .find(|(name, _)| name == "incomplete_input")
        .is_some_and(|(_, value)| matches!(value.kind(), ValueKind::Bool(false)));
    if incomplete_input_is_false {
        flags = clear_flag(interp, &flags, "PyCF_DONT_IMPLY_DEDENT")?;
        flags = clear_flag(interp, &flags, "PyCF_ALLOW_INCOMPLETE_INPUT")?;
    }
    let compile = compile_function(interp)?;
    let codeob = call_pos(
        interp,
        compile,
        &[source, filename, symbol, flags, Value::bool_(true)],
    )?;
    let features = global(interp, "_features")?;
    for feature in interp.collect_iterable(&features)? {
        let co_flags = interp.get_attr(&codeob, "co_flags")?;
        let compiler_flag = interp.get_attr(&feature, "compiler_flag")?;
        let seen = binary(interp, &co_flags, BinaryOp::BitAnd, &compiler_flag)?;
        if truthy(interp, &seen)? {
            let current = interp.get_attr(this, "flags")?;
            let compiler_flag = interp.get_attr(&feature, "compiler_flag")?;
            let merged = binary(interp, &current, BinaryOp::BitOr, &compiler_flag)?;
            interp.assign_attr(this.clone(), "flags", merged)?;
        }
    }
    Ok(codeob)
}

// ---------------------------------------------------------------------------
// Module setup
// ---------------------------------------------------------------------------

fn all_list() -> Value {
    Value::list(ALL.iter().map(|name| Value::string(*name)).collect())
}

/// The docstring of a native `codeop` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Bind the names `Lib/codeop.py` creates at import time that are not
/// callables: the `import`ed `__future__` and `warnings` modules and
/// `_features`, the `_Feature` of every name in `__future__.all_feature_names`.
pub(crate) fn prepare_module(interp: &mut Interpreter, module: &Value) {
    let ValueKind::PyModule(module_rc) = module.kind() else {
        return;
    };
    let mut features = Vec::new();
    let future = interp.load_module("__future__");
    if let Ok(future) = &future
        && let Ok(names) = interp.get_attr(future, "all_feature_names")
        && let Ok(names) = interp.collect_iterable(&names)
    {
        for name in names {
            if let Some(name) = str_of(&name)
                && let Ok(feature) = interp.get_attr(future, &name)
            {
                features.push(feature);
            }
        }
    }
    if let Ok(future) = future {
        module_rc
            .borrow_mut()
            .insert_attr("__future__".to_string(), future);
    }
    if let Ok(warnings) = interp.load_module("warnings") {
        module_rc
            .borrow_mut()
            .insert_attr("warnings".to_string(), warnings);
    }
    module_rc
        .borrow_mut()
        .insert_attr("_features".to_string(), Value::list(features));
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
        "PyCF_DONT_IMPLY_DEDENT" => Value::int(PYCF_DONT_IMPLY_DEDENT),
        "PyCF_ALLOW_INCOMPLETE_INPUT" => Value::int(PYCF_ALLOW_INCOMPLETE_INPUT),
    }

    fn _maybe_compile(args) -> Result<Value> {
        let mut b = bind(&SIG_MAYBE_COMPILE, args)?;
        let compiler = b.take_or_none(0);
        let source = b.take_or_none(1);
        let filename = b.take_or_none(2);
        let symbol = b.take_or_none(3);
        maybe_compile(_interp, compiler, source, filename, symbol)
    }

    fn _is_syntax_error(args) -> Result<Value> {
        let mut b = bind(&SIG_IS_SYNTAX_ERROR, args)?;
        let err1 = b.take_or_none(0);
        let err2 = b.take_or_none(1);
        Ok(Value::bool_(is_syntax_error(_interp, &err1, &err2)?))
    }

    fn _compile(args) -> Result<Value> {
        let mut b = bind(&SIG_COMPILE, args)?;
        let source = b.take_or_none(0);
        let filename = b.take_or_none(1);
        let symbol = b.take_or_none(2);
        let incomplete_input = b.take_or(3, || Value::bool_(true));
        compile_source(_interp, source, filename, symbol, incomplete_input)
    }

    fn compile_command(args) -> Result<Value> {
        let mut b = bind(&SIG_COMPILE_COMMAND, args)?;
        let source = b.take_or_none(0);
        let filename = b.take_or(1, || Value::string("<input>"));
        let symbol = b.take_or(2, || Value::string("single"));
        let maybe_compile = global(_interp, "_maybe_compile")?;
        let compile = global(_interp, "_compile")?;
        call_pos(_interp, maybe_compile, &[compile, source, filename, symbol])
    }

    class Compile {
        constants {
            "__doc__" => Value::string(docs::COMPILE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_COMPILE_INIT, args)?;
            let this = b.take_or_none(0);
            compile_init(_interp, &this)?;
            Ok(Value::none())
        }

        fn __call__(args) -> Result<Value> {
            let mut b = bind(&SIG_COMPILE_CALL, args)?;
            let this = b.take_or_none(0);
            let source = b.take_or_none(1);
            let filename = b.take_or_none(2);
            let symbol = b.take_or_none(3);
            compile_call(_interp, &this, source, filename, symbol, &b.var_kw)
        }
    }

    class CommandCompiler {
        constants {
            "__doc__" => Value::string(docs::COMMAND_COMPILER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_COMMAND_COMPILER_INIT, args)?;
            let this = b.take_or_none(0);
            let class = global(_interp, "Compile")?;
            let compiler = call_pos(_interp, class, &[])?;
            _interp.assign_attr(this, "compiler", compiler)?;
            Ok(Value::none())
        }

        fn __call__(args) -> Result<Value> {
            let mut b = bind(&SIG_COMMAND_COMPILER_CALL, args)?;
            let this = b.take_or_none(0);
            let source = b.take_or_none(1);
            let filename = b.take_or(2, || Value::string("<input>"));
            let symbol = b.take_or(3, || Value::string("single"));
            let compiler = _interp.get_attr(&this, "compiler")?;
            let maybe_compile = global(_interp, "_maybe_compile")?;
            call_pos(_interp, maybe_compile, &[compiler, source, filename, symbol])
        }
    }
}
