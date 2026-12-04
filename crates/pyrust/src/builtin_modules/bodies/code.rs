// `code` module — 100% native Rust port of CPython 3.12.3's `Lib/code.py`
// (issues #3228, #3516); no Python source is injected.
//
// `Lib/code.py` emulates the interactive interpreter: `InteractiveInterpreter`
// compiles (through a `codeop.CommandCompiler`) and runs source in a
// namespace, `InteractiveConsole` adds line buffering and the prompt loop, and
// `interact()` is the backwards-compatible entry point.
//
// The port mirrors the source method by method and keeps its late-bound
// structure: every step goes back through `self` (`self.compile`,
// `self.runcode`, `self.runsource`, `self.showsyntaxerror`,
// `self.showtraceback`, `self.write`, `self.resetbuffer`, `self.push`,
// `self.raw_input`) and through the module globals (`sys`, `traceback`,
// `CommandCompiler`, `InteractiveInterpreter`, `InteractiveConsole`), so
// subclasses overriding any hook, monkey-patching and user-replaced globals
// behave as in CPython.  `except` clauses run with the caught exception as
// `sys.exc_info()`, which `showsyntaxerror` / `showtraceback` read.
//
// Known deviation: `runcode` has no Python frame of its own, so the first
// traceback entry that `showtraceback` strips (`last_tb.tb_next`) is the frame
// that called `runcode`/`runsource`, not `runcode` itself; the formatted
// traceback is the same.  The `if __name__ == "__main__"` block (`python -m
// code`) is `run_main()`, reached through the private `_pyrust_cli` module.
//
// Reference: <https://docs.python.org/3.12/library/code.html>

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, Value, ValueKind};

#[path = "code/docs.rs"]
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

const SIG_II_INIT: Sig = sig("InteractiveInterpreter.__init__", &["self", "locals"], 1);
const SIG_RUNSOURCE: Sig = sig(
    "InteractiveInterpreter.runsource",
    &["self", "source", "filename", "symbol"],
    2,
);
const SIG_RUNCODE: Sig = sig("InteractiveInterpreter.runcode", &["self", "code"], 0);
const SIG_SHOWSYNTAXERROR: Sig = sig(
    "InteractiveInterpreter.showsyntaxerror",
    &["self", "filename"],
    1,
);
const SIG_SHOWTRACEBACK: Sig = sig("InteractiveInterpreter.showtraceback", &["self"], 0);
const SIG_WRITE: Sig = sig("InteractiveInterpreter.write", &["self", "data"], 0);
const SIG_IC_INIT: Sig = sig(
    "InteractiveConsole.__init__",
    &["self", "locals", "filename"],
    2,
);
const SIG_RESETBUFFER: Sig = sig("InteractiveConsole.resetbuffer", &["self"], 0);
const SIG_IC_INTERACT: Sig = sig(
    "InteractiveConsole.interact",
    &["self", "banner", "exitmsg"],
    2,
);
const SIG_PUSH: Sig = sig("InteractiveConsole.push", &["self", "line"], 0);
const SIG_RAW_INPUT: Sig = sig("InteractiveConsole.raw_input", &["self", "prompt"], 1);
const SIG_INTERACT: Sig = sig("interact", &["banner", "readfunc", "local", "exitmsg"], 4);

/// `__all__`.
const ALL: &[&str] = &[
    "InteractiveInterpreter",
    "InteractiveConsole",
    "interact",
    "compile_command",
];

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

/// `"..." % value`.
fn percent(interp: &mut Interpreter, format: &str, value: Value) -> Result<Value> {
    binary(interp, &Value::string(format), BinaryOp::Mod, &value)
}

// --- the module namespace (CPython's function globals) ----------------------

fn this_module(interp: &mut Interpreter) -> Result<Value> {
    interp.load_module("code")
}

/// A module global of `code`.
fn global(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = this_module(interp)?;
    interp.get_attr(&module, name)
}

/// A name the module's code looks up as a global and, failing that, as a
/// builtin (`exec`, `input`, `SyntaxError`, ...): a module attribute shadows
/// the builtin.
fn global_or_builtin(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = this_module(interp)?;
    if let ValueKind::PyModule(rc) = module.kind() {
        let shadow = rc.borrow().attrs.get(name).cloned();
        if let Some(shadow) = shadow {
            return Ok(shadow);
        }
    }
    let builtins = interp.load_module("builtins")?;
    interp.get_attr(&builtins, name)
}

fn call_builtin(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let func = global_or_builtin(interp, name)?;
    call_pos(interp, func, args)
}

// --- `try: ... except ...:` --------------------------------------------------

/// An exception caught by a native `except` clause, with the traceback frames
/// that were being handled when the `try:` started.
struct Caught {
    exc: Value,
    saved_frames: Option<Vec<pyrust_core::FrameInfo>>,
}

/// Whether `exc` is an instance of any of the named (global or builtin)
/// exception classes.
fn is_instance_of(interp: &mut Interpreter, exc: &Value, names: &[&str]) -> Result<bool> {
    let mut classes = Vec::new();
    for name in names {
        classes.push(global_or_builtin(interp, name)?);
    }
    let classinfo = if classes.len() == 1 {
        classes.remove(0)
    } else {
        Value::tuple(classes)
    };
    let matched = call_builtin(interp, "isinstance", &[exc.clone(), classinfo])?;
    truthy(interp, &matched)
}

/// Run `body` as the `try:` of an `except <names>:` clause.  An exception it
/// raises that is an instance of one of `names` is returned as
/// `Ok(Err(Caught))`, to be handled with [`Caught::handle`]; any other error
/// propagates.
fn try_except<T>(
    interp: &mut Interpreter,
    names: &[&str],
    body: impl FnOnce(&mut Interpreter) -> Result<T>,
) -> Result<std::result::Result<T, Caught>> {
    let saved_frames = (pyrust_core::captured_error_frames_len() > 0)
        .then(pyrust_core::clone_captured_error_frames);
    let error = match body(interp) {
        Ok(value) => return Ok(Ok(value)),
        Err(error) => error,
    };
    let Ok(exc) = interp.materialize_pyerror(error.clone()) else {
        return Err(error);
    };
    if !is_instance_of(interp, &exc, names)? {
        return Err(error);
    }
    Ok(Err(Caught { exc, saved_frames }))
}

impl Caught {
    /// Run `handler` as the body of the `except` clause: the caught exception
    /// is `sys.exc_info()` / `sys.exception()` and its `__traceback__` holds
    /// the frames it unwound through.  Leaving the clause drops the frames
    /// captured while it unwound.
    fn handle<T>(
        self,
        interp: &mut Interpreter,
        handler: impl FnOnce(&mut Interpreter) -> Result<T>,
    ) -> Result<T> {
        let catch_lineno = pyrust_core::get_current_vm_line();
        interp.record_caught_exception_traceback(&self.exc, catch_lineno as u32, false);
        let previous = interp.active_exception.replace(self.exc.clone());
        let outcome = handler(interp);
        interp.active_exception = previous;
        pyrust_core::reset_captured_error_frames();
        for frame in self.saved_frames.into_iter().flatten().rev() {
            pyrust_core::record_traceback_frame(frame);
        }
        outcome
    }
}

// ---------------------------------------------------------------------------
// InteractiveInterpreter
// ---------------------------------------------------------------------------

/// `InteractiveInterpreter.__init__(self, locals=None)`.
fn interpreter_init(interp: &mut Interpreter, this: &Value, locals: Value) -> Result<()> {
    let locals = if locals.is_none() {
        let dict = Value::dict(PyDict::default());
        dict.dict_insert(PyKey::str_from("__name__"), Value::string("__console__"))?;
        dict.dict_insert(PyKey::str_from("__doc__"), Value::none())?;
        dict
    } else {
        locals
    };
    interp.assign_attr(this.clone(), "locals", locals)?;
    let command_compiler = global(interp, "CommandCompiler")?;
    let compiler = call_pos(interp, command_compiler, &[])?;
    interp.assign_attr(this.clone(), "compile", compiler)
}

/// `InteractiveInterpreter.runsource(self, source, filename="<input>",
/// symbol="single")`.
fn run_source(
    interp: &mut Interpreter,
    this: &Value,
    source: Value,
    filename: Value,
    symbol: Value,
) -> Result<Value> {
    let compiled = try_except(
        interp,
        &["OverflowError", "SyntaxError", "ValueError"],
        |interp| {
            let compile = interp.get_attr(this, "compile")?;
            call_pos(interp, compile, &[source, filename.clone(), symbol])
        },
    )?;
    let code = match compiled {
        Ok(code) => code,
        Err(caught) => {
            // Case 1
            caught.handle(interp, |interp| {
                call_method(interp, this, "showsyntaxerror", &[filename]).map(|_| ())
            })?;
            return Ok(Value::bool_(false));
        }
    };
    if code.is_none() {
        // Case 2
        return Ok(Value::bool_(true));
    }
    // Case 3
    call_method(interp, this, "runcode", &[code])?;
    Ok(Value::bool_(false))
}

/// `InteractiveInterpreter.runcode(self, code)`.
fn run_code(interp: &mut Interpreter, this: &Value, code: Value) -> Result<()> {
    let ran = try_except(interp, &["BaseException"], |interp| {
        let locals = interp.get_attr(this, "locals")?;
        call_builtin(interp, "exec", &[code, locals])
    })?;
    let Err(caught) = ran else {
        return Ok(());
    };
    // `except SystemExit: raise`
    if is_instance_of(interp, &caught.exc, &["SystemExit"])? {
        return Err(PyError::raised(caught.exc));
    }
    // `except: self.showtraceback()`
    caught.handle(interp, |interp| {
        call_method(interp, this, "showtraceback", &[]).map(|_| ())
    })
}

/// `type, value, tb = sys.exc_info()`.
fn exc_info(interp: &mut Interpreter, sys: &Value) -> Result<[Value; 3]> {
    let info = call_method(interp, sys, "exc_info", &[])?;
    let items = interp.collect_iterable(&info)?;
    let mut items = items.into_iter();
    Ok([
        items.next().unwrap_or_else(Value::none),
        items.next().unwrap_or_else(Value::none),
        items.next().unwrap_or_else(Value::none),
    ])
}

/// `msg, (dummy_filename, lineno, offset, line) = value.args`; `Ok(None)` when
/// the unpacking raises `ValueError` (the clause the source ignores).
fn unpack_syntax_error_args(
    interp: &mut Interpreter,
    value: &Value,
) -> Result<Option<[Value; 4 + 1]>> {
    let args = interp.get_attr(value, "args")?;
    let outer = interp.collect_iterable(&args)?;
    if outer.len() != 2 {
        return Ok(None);
    }
    let inner = interp.collect_iterable(&outer[1])?;
    if inner.len() != 4 {
        return Ok(None);
    }
    Ok(Some([
        outer[0].clone(),
        inner[0].clone(),
        inner[1].clone(),
        inner[2].clone(),
        inner[3].clone(),
    ]))
}

/// `InteractiveInterpreter.showsyntaxerror(self, filename=None)`.
fn show_syntax_error(interp: &mut Interpreter, this: &Value, filename: Value) -> Result<()> {
    let sys = global(interp, "sys")?;
    let [typ, mut value, tb] = exc_info(interp, &sys)?;
    interp.assign_attr(sys.clone(), "last_exc", value.clone())?;
    interp.assign_attr(sys.clone(), "last_type", typ.clone())?;
    interp.assign_attr(sys.clone(), "last_value", value.clone())?;
    interp.assign_attr(sys.clone(), "last_traceback", tb.clone())?;
    if truthy(interp, &filename)? {
        let syntax_error = global_or_builtin(interp, "SyntaxError")?;
        if test(interp, &typ, BinaryOp::Is, &syntax_error)? {
            // Work hard to stuff the correct filename in the exception
            if let Some([msg, _dummy_filename, lineno, offset, line]) =
                unpack_syntax_error_args(interp, &value)?
            {
                // Stuff in the right filename
                let info = Value::tuple(vec![filename, lineno, offset, line]);
                value = call_pos(interp, syntax_error, &[msg, info])?;
                interp.assign_attr(sys.clone(), "last_exc", value.clone())?;
                interp.assign_attr(sys.clone(), "last_value", value.clone())?;
            }
        }
    }
    let excepthook = interp.get_attr(&sys, "excepthook")?;
    let default_hook = interp.get_attr(&sys, "__excepthook__")?;
    if test(interp, &excepthook, BinaryOp::Is, &default_hook)? {
        let traceback = global(interp, "traceback")?;
        let lines = call_method(interp, &traceback, "format_exception_only", &[typ, value])?;
        let text = call_method(interp, &Value::string(""), "join", &[lines])?;
        call_method(interp, this, "write", &[text])?;
    } else {
        // If someone has set sys.excepthook, we let that take precedence
        // over self.write
        let excepthook = interp.get_attr(&sys, "excepthook")?;
        call_pos(interp, excepthook, &[typ, value, tb])?;
    }
    Ok(())
}

/// `InteractiveInterpreter.showtraceback(self)`.
fn show_traceback(interp: &mut Interpreter, this: &Value) -> Result<()> {
    let sys = global(interp, "sys")?;
    let [typ, value, last_tb] = exc_info(interp, &sys)?;
    interp.assign_attr(sys.clone(), "last_type", typ.clone())?;
    interp.assign_attr(sys.clone(), "last_value", value.clone())?;
    interp.assign_attr(sys.clone(), "last_traceback", last_tb.clone())?;
    interp.assign_attr(sys.clone(), "last_exc", value.clone())?;
    // We remove the first stack item because it is our own code.
    let traceback = global(interp, "traceback")?;
    let tb_next = interp.get_attr(&last_tb, "tb_next")?;
    let lines = call_method(
        interp,
        &traceback,
        "format_exception",
        &[typ.clone(), value.clone(), tb_next],
    )?;
    let excepthook = interp.get_attr(&sys, "excepthook")?;
    let default_hook = interp.get_attr(&sys, "__excepthook__")?;
    if test(interp, &excepthook, BinaryOp::Is, &default_hook)? {
        let text = call_method(interp, &Value::string(""), "join", &[lines])?;
        call_method(interp, this, "write", &[text])?;
    } else {
        // If someone has set sys.excepthook, we let that take precedence
        // over self.write
        let excepthook = interp.get_attr(&sys, "excepthook")?;
        call_pos(interp, excepthook, &[typ, value, last_tb])?;
    }
    Ok(())
}

/// `InteractiveInterpreter.write(self, data)`.
fn write_stderr(interp: &mut Interpreter, data: Value) -> Result<()> {
    let sys = global(interp, "sys")?;
    let stderr = interp.get_attr(&sys, "stderr")?;
    call_method(interp, &stderr, "write", &[data])?;
    Ok(())
}

// ---------------------------------------------------------------------------
// InteractiveConsole
// ---------------------------------------------------------------------------

/// `InteractiveConsole.__init__(self, locals=None, filename="<console>")`.
fn console_init(
    interp: &mut Interpreter,
    this: &Value,
    locals: Value,
    filename: Value,
) -> Result<()> {
    let base = global(interp, "InteractiveInterpreter")?;
    call_method(interp, &base, "__init__", &[this.clone(), locals])?;
    interp.assign_attr(this.clone(), "filename", filename)?;
    call_method(interp, this, "resetbuffer", &[])?;
    Ok(())
}

/// `try: sys.<name> except AttributeError: sys.<name> = default`.
fn ensure_prompt(interp: &mut Interpreter, sys: &Value, name: &str, default: &str) -> Result<()> {
    match try_except(interp, &["AttributeError"], |interp| {
        interp.get_attr(sys, name)
    })? {
        Ok(_) => Ok(()),
        Err(caught) => caught.handle(interp, |interp| {
            interp.assign_attr(sys.clone(), name, Value::string(default))
        }),
    }
}

/// `self.__class__.__name__`.
fn class_name(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let class = interp.get_attr(this, "__class__")?;
    interp.get_attr(&class, "__name__")
}

/// One pass of `interact`'s loop body: `Ok(true)` to leave the loop (`break`).
fn interact_step(
    interp: &mut Interpreter,
    this: &Value,
    sys: &Value,
    more: &mut Value,
) -> Result<bool> {
    let prompt = if truthy(interp, more)? {
        interp.get_attr(sys, "ps2")?
    } else {
        interp.get_attr(sys, "ps1")?
    };
    let line = try_except(interp, &["EOFError"], |interp| {
        call_method(interp, this, "raw_input", &[prompt])
    })?;
    match line {
        Err(caught) => {
            caught.handle(interp, |interp| {
                call_method(interp, this, "write", &[Value::string("\n")]).map(|_| ())
            })?;
            Ok(true)
        }
        Ok(line) => {
            *more = call_method(interp, this, "push", &[line])?;
            Ok(false)
        }
    }
}

/// `InteractiveConsole.interact(self, banner=None, exitmsg=None)`.
fn console_interact(
    interp: &mut Interpreter,
    this: &Value,
    banner: Value,
    exitmsg: Value,
) -> Result<()> {
    let sys = global(interp, "sys")?;
    ensure_prompt(interp, &sys, "ps1", ">>> ")?;
    ensure_prompt(interp, &sys, "ps2", "... ")?;
    let cprt = "Type \"help\", \"copyright\", \"credits\" or \"license\" for more information.";
    if banner.is_none() {
        let version = interp.get_attr(&sys, "version")?;
        let platform = interp.get_attr(&sys, "platform")?;
        let name = class_name(interp, this)?;
        let args = Value::tuple(vec![version, platform, Value::string(cprt), name]);
        let text = percent(interp, "Python %s on %s\n%s\n(%s)\n", args)?;
        call_method(interp, this, "write", &[text])?;
    } else if truthy(interp, &banner)? {
        let shown = call_builtin(interp, "str", &[banner])?;
        let text = percent(interp, "%s\n", shown)?;
        call_method(interp, this, "write", &[text])?;
    }
    let mut more = Value::int(0);
    loop {
        let step = try_except(interp, &["KeyboardInterrupt"], |interp| {
            interact_step(interp, this, &sys, &mut more)
        })?;
        match step {
            Ok(true) => break,
            Ok(false) => {}
            Err(caught) => caught.handle(interp, |interp| {
                call_method(
                    interp,
                    this,
                    "write",
                    &[Value::string("\nKeyboardInterrupt\n")],
                )?;
                call_method(interp, this, "resetbuffer", &[])?;
                more = Value::int(0);
                Ok(())
            })?,
        }
    }
    if exitmsg.is_none() {
        let name = class_name(interp, this)?;
        let text = percent(interp, "now exiting %s...\n", name)?;
        call_method(interp, this, "write", &[text])?;
    } else if test(interp, &exitmsg, BinaryOp::Ne, &Value::string(""))? {
        let text = percent(interp, "%s\n", exitmsg)?;
        call_method(interp, this, "write", &[text])?;
    }
    Ok(())
}

/// `InteractiveConsole.push(self, line)`.
fn push_line(interp: &mut Interpreter, this: &Value, line: Value) -> Result<Value> {
    let buffer = interp.get_attr(this, "buffer")?;
    call_method(interp, &buffer, "append", &[line])?;
    let buffer = interp.get_attr(this, "buffer")?;
    let source = call_method(interp, &Value::string("\n"), "join", &[buffer])?;
    let filename = interp.get_attr(this, "filename")?;
    let more = call_method(interp, this, "runsource", &[source, filename])?;
    if !truthy(interp, &more)? {
        call_method(interp, this, "resetbuffer", &[])?;
    }
    Ok(more)
}

/// `interact(banner=None, readfunc=None, local=None, exitmsg=None)`.
fn run_interact(
    interp: &mut Interpreter,
    banner: Value,
    readfunc: Value,
    local: Value,
    exitmsg: Value,
) -> Result<()> {
    let console_class = global(interp, "InteractiveConsole")?;
    let console = call_pos(interp, console_class, &[local])?;
    if !readfunc.is_none() {
        interp.assign_attr(console.clone(), "raw_input", readfunc)?;
    } else {
        // `try: import readline  except ImportError: pass`
        let _ = try_except(interp, &["ImportError"], |interp| {
            interp.load_module("readline")
        })?;
    }
    call_method(interp, &console, "interact", &[banner, exitmsg])?;
    Ok(())
}

/// The `if __name__ == "__main__":` block of `Lib/code.py`
/// (`python -m code [-q]`), run by the private `_pyrust_cli` module.
pub(crate) fn run_main(interp: &mut Interpreter) -> Result<Value> {
    use crate::builtin_modules::cli_support::{Parser, flag, sys_attr, text};

    let parser = Parser::new(interp, &[])?;
    parser.add(
        interp,
        &["-q"],
        &[
            ("action", text("store_true")),
            ("help", text("don't print version and copyright messages")),
        ],
    )?;
    let args = parser.parse(interp, None)?;
    let flags = sys_attr(interp, "flags")?;
    let sys_quiet = interp.get_attr(&flags, "quiet")?;
    let banner = if flag(interp, &args, "q")? || interp.truthy_value(&sys_quiet)? {
        Value::string("")
    } else {
        Value::none()
    };
    run_interact(interp, banner, Value::none(), Value::none(), Value::none())?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Module setup
// ---------------------------------------------------------------------------

fn all_list() -> Value {
    Value::list(ALL.iter().map(|name| Value::string(*name)).collect())
}

/// The docstring of a native `code` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Bind the names `Lib/code.py` creates at import time that are not
/// callables defined by the module: the `import`ed `sys` and `traceback`
/// modules and the names `from codeop import CommandCompiler,
/// compile_command` re-exports (the very same objects `codeop` holds).
pub(crate) fn prepare_module(interp: &mut Interpreter, module: &Value) {
    let ValueKind::PyModule(module_rc) = module.kind() else {
        return;
    };
    for name in ["sys", "traceback"] {
        if let Ok(dep) = interp.load_module(name) {
            module_rc.borrow_mut().insert_attr(name.to_string(), dep);
        }
    }
    if let Ok(codeop) = interp.load_module("codeop") {
        for name in ["CommandCompiler", "compile_command"] {
            if let Ok(value) = interp.get_attr(&codeop, name) {
                module_rc.borrow_mut().insert_attr(name.to_string(), value);
            }
        }
    }
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
    }

    fn interact(args) -> Result<Value> {
        let mut b = bind(&SIG_INTERACT, args)?;
        let banner = b.take_or_none(0);
        let readfunc = b.take_or_none(1);
        let local = b.take_or_none(2);
        let exitmsg = b.take_or_none(3);
        run_interact(_interp, banner, readfunc, local, exitmsg)?;
        Ok(Value::none())
    }

    class InteractiveInterpreter {
        constants {
            "__doc__" => Value::string(docs::INTERPRETER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_II_INIT, args)?;
            let this = b.take_or_none(0);
            let locals = b.take_or_none(1);
            interpreter_init(_interp, &this, locals)?;
            Ok(Value::none())
        }

        fn runsource(args) -> Result<Value> {
            let mut b = bind(&SIG_RUNSOURCE, args)?;
            let this = b.take_or_none(0);
            let source = b.take_or_none(1);
            let filename = b.take_or(2, || Value::string("<input>"));
            let symbol = b.take_or(3, || Value::string("single"));
            run_source(_interp, &this, source, filename, symbol)
        }

        fn runcode(args) -> Result<Value> {
            let mut b = bind(&SIG_RUNCODE, args)?;
            let this = b.take_or_none(0);
            let code = b.take_or_none(1);
            run_code(_interp, &this, code)?;
            Ok(Value::none())
        }

        fn showsyntaxerror(args) -> Result<Value> {
            let mut b = bind(&SIG_SHOWSYNTAXERROR, args)?;
            let this = b.take_or_none(0);
            let filename = b.take_or_none(1);
            show_syntax_error(_interp, &this, filename)?;
            Ok(Value::none())
        }

        fn showtraceback(args) -> Result<Value> {
            let mut b = bind(&SIG_SHOWTRACEBACK, args)?;
            let this = b.take_or_none(0);
            show_traceback(_interp, &this)?;
            Ok(Value::none())
        }

        fn write(args) -> Result<Value> {
            let mut b = bind(&SIG_WRITE, args)?;
            let _this = b.take_or_none(0);
            let data = b.take_or_none(1);
            write_stderr(_interp, data)?;
            Ok(Value::none())
        }
    }

    class InteractiveConsole("InteractiveInterpreter") {
        constants {
            "__doc__" => Value::string(docs::CONSOLE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_IC_INIT, args)?;
            let this = b.take_or_none(0);
            let locals = b.take_or_none(1);
            let filename = b.take_or(2, || Value::string("<console>"));
            console_init(_interp, &this, locals, filename)?;
            Ok(Value::none())
        }

        fn resetbuffer(args) -> Result<Value> {
            let mut b = bind(&SIG_RESETBUFFER, args)?;
            let this = b.take_or_none(0);
            _interp.assign_attr(this, "buffer", Value::list(Vec::new()))?;
            Ok(Value::none())
        }

        fn interact(args) -> Result<Value> {
            let mut b = bind(&SIG_IC_INTERACT, args)?;
            let this = b.take_or_none(0);
            let banner = b.take_or_none(1);
            let exitmsg = b.take_or_none(2);
            console_interact(_interp, &this, banner, exitmsg)?;
            Ok(Value::none())
        }

        fn push(args) -> Result<Value> {
            let mut b = bind(&SIG_PUSH, args)?;
            let this = b.take_or_none(0);
            let line = b.take_or_none(1);
            push_line(_interp, &this, line)
        }

        fn raw_input(args) -> Result<Value> {
            let mut b = bind(&SIG_RAW_INPUT, args)?;
            let _this = b.take_or_none(0);
            let prompt = b.take_or(1, || Value::string(""));
            call_builtin(_interp, "input", &[prompt])
        }
    }
}
