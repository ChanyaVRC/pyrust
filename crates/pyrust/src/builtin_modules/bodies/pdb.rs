// `pdb` module — 100% native Rust implementation of Python 3.12's `pdb`
// (The Python Debugger) module (issue #3247).
//
// `Pdb` inherits from `(bdb.Bdb, cmd.Cmd)` (wired via `prepare_module` using
// `link_class_bases`), supporting full scripted non-interactive `stdin`/`stdout`
// `io.StringIO` execution as well as interactive debugging.
//
// Reference: <https://docs.python.org/3/library/pdb.html>

use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyStr, PyValue, PyValueRef};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, render_value_repr, type_class_singleton, value_class,
    values_are_identical,
};
use crate::value::{PyDict, Value, ValueKind};

const CO_VARARGS: i64 = 0x04;
const CO_VARKEYWORDS: i64 = 0x08;
const DEFAULT_LINE_PREFIX: &str = "\n-> ";
const PDB_USAGE: &str = "\
usage: pdb.py [-c command] ... [-m module | pyfile] [arg] ...

Debug the Python program given by pyfile. Alternatively,
an executable module or package to debug can be specified using
the -m switch.

Initial commands are read from .pdbrc files in your home directory
and in the current directory, if they exist.  Commands supplied with
-c are executed after commands from .pdbrc files.

To let the script run until an exception occurs, use \"-c continue\".
To let the script run up to a given line X in the debugged file, use
\"-c 'until X'\".";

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

fn pdb_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("pdb")?;
    interp.get_attr(&m, name)
}

fn bdb_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("bdb")?;
    interp.get_attr(&m, name)
}

fn format_exc_only(interp: &mut Interpreter, exc: &Value) -> String {
    if let Ok(tb_mod) = interp.load_module("traceback")
        && let Ok(fmt_fn) = interp.get_attr(&tb_mod, "format_exception_only")
        && let Ok(lines_val) = call_pos(interp, fmt_fn, std::slice::from_ref(exc))
        && let Ok(lines) = interp.collect_iterable(&lines_val)
        && let Some(last) = lines.last()
        && let Ok(s) = interp.render_value_as_str(last)
    {
        return s.trim().to_string();
    }
    let cls = value_class(exc);
    let name = interp
        .get_attr(&cls, "__name__")
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "Exception".to_string());
    let msg = interp.render_value_as_str(exc).unwrap_or_default();
    if msg.is_empty() {
        name
    } else {
        format!("{name}: {msg}")
    }
}

fn format_pyerror(interp: &mut Interpreter, err: &PyError) -> String {
    match interp.materialize_pyerror(err.clone()) {
        Ok(exc) => format_exc_only(interp, &exc),
        Err(_) => format!("{err}"),
    }
}

fn is_exc_type(interp: &mut Interpreter, err: &PyError, exc_name: &str) -> bool {
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    let Some(cls) = crate::interpreter::lookup_exc_class(exc_name) else {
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

fn is_instance_of_class_name(interp: &mut Interpreter, exc: &Value, name: &str) -> bool {
    let Some(cls) = crate::interpreter::lookup_exc_class(name) else {
        return false;
    };
    call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[exc.clone(), Value::py_class(cls)],
    )
    .and_then(|v| interp.truthy_value(&v))
    .unwrap_or(false)
}

fn is_instance_of_pdb_restart(interp: &mut Interpreter, exc: &Value) -> bool {
    let Ok(cls) = pdb_attr(interp, "Restart") else {
        return false;
    };
    call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[exc.clone(), cls],
    )
    .and_then(|v| interp.truthy_value(&v))
    .unwrap_or(false)
}

fn materialize_with_traceback(interp: &mut Interpreter, err: PyError) -> Result<Value> {
    let frames = pyrust_core::take_captured_error_frames().unwrap_or_default();
    let exc = interp.materialize_pyerror(err)?;
    let has_tb = interp
        .get_attr(&exc, "__traceback__")
        .is_ok_and(|tb| !tb.is_none());
    if !has_tb && !frames.is_empty() {
        let tb = interp.build_traceback_nodes_from_frames(&frames, Value::none());
        let _ = interp.assign_attr(exc.clone(), "__traceback__", tb);
    }
    Ok(exc)
}

fn print_exception_value(interp: &mut Interpreter, exc: &Value) {
    if let Ok(tb_mod) = interp.load_module("traceback")
        && let Ok(print_exc) = interp.get_attr(&tb_mod, "print_exception")
    {
        let _ = call_pos(interp, print_exc, std::slice::from_ref(exc));
    }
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

fn pdb_message(interp: &mut Interpreter, self_val: &Value, msg: &str) -> Result<()> {
    call_method(interp, self_val, "message", &[Value::string(msg)])?;
    Ok(())
}

fn pdb_error(interp: &mut Interpreter, self_val: &Value, msg: &str) -> Result<()> {
    call_method(interp, self_val, "error", &[Value::string(msg)])?;
    Ok(())
}

fn safe_repr(interp: &mut Interpreter, obj: &Value, expr: &str) -> String {
    match render_value_repr(interp, obj) {
        Ok(s) => s,
        Err(e) => format!(
            "*** repr({expr}) failed: {} ***",
            format_pyerror(interp, &e)
        ),
    }
}

fn compile_error_message(interp: &mut Interpreter, expr: &str) -> Option<String> {
    match call_pos(
        interp,
        Value::builtin_function("compile"),
        &[
            Value::string(expr),
            Value::string("<stdin>"),
            Value::string("eval"),
        ],
    ) {
        Ok(_) => None,
        Err(e) => Some(format_pyerror(interp, &e)),
    }
}

fn eval_in_curframe(interp: &mut Interpreter, self_val: &Value, expr: &str) -> Result<Value> {
    let curframe = interp.get_attr(self_val, "curframe")?;
    let f_globals = interp.get_attr(&curframe, "f_globals")?;
    let f_locals = interp.get_attr(self_val, "curframe_locals")?;
    match call_pos(
        interp,
        Value::builtin_function("eval"),
        &[Value::string(expr), f_globals, f_locals],
    ) {
        Ok(val) => Ok(val),
        Err(e) => {
            let msg = format_pyerror(interp, &e);
            let _ = pdb_error(interp, self_val, &msg);
            Err(e)
        }
    }
}

fn eval_in_frame_except(
    interp: &mut Interpreter,
    self_val: &Value,
    expr: &str,
    frame_opt: Option<&Value>,
) -> Value {
    let eval_res = (|| -> Result<Value> {
        let (f_globals, f_locals) = match frame_opt {
            Some(f) => (
                interp.get_attr(f, "f_globals")?,
                interp.get_attr(f, "f_locals")?,
            ),
            None => {
                let cf = interp.get_attr(self_val, "curframe")?;
                (
                    interp.get_attr(&cf, "f_globals")?,
                    interp.get_attr(self_val, "curframe_locals")?,
                )
            }
        };
        call_pos(
            interp,
            Value::builtin_function("eval"),
            &[Value::string(expr), f_globals, f_locals],
        )
    })();
    match eval_res {
        Ok(v) => v,
        Err(e) => Value::string(format!("** raised {} **", format_pyerror(interp, &e))),
    }
}

fn find_function_impl(
    interp: &mut Interpreter,
    funcname: &str,
    filename: &str,
) -> Result<Option<(String, String, i64)>> {
    let lc = interp.load_module("linecache")?;
    let getlines = interp.get_attr(&lc, "getlines")?;
    let lines_val = call_pos(interp, getlines, &[Value::string(filename)])?;
    let lines = interp.collect_iterable(&lines_val)?;
    if lines.is_empty() {
        return Ok(None);
    }
    let def_prefix = format!("def {funcname}");
    let async_prefix = format!("async def {funcname}");
    for (idx, line_val) in lines.iter().enumerate() {
        let line = line_val.as_str().unwrap_or("");
        let trimmed = line.trim_start();
        let matched = if let Some(rest) = trimmed.strip_prefix(&def_prefix) {
            rest.is_empty()
                || rest.starts_with('(')
                || rest.starts_with(' ')
                || rest.starts_with('\t')
                || rest.starts_with('[')
        } else if let Some(rest) = trimmed.strip_prefix(&async_prefix) {
            rest.is_empty()
                || rest.starts_with('(')
                || rest.starts_with(' ')
                || rest.starts_with('\t')
                || rest.starts_with('[')
        } else {
            false
        };
        if matched {
            return Ok(Some((
                funcname.to_string(),
                filename.to_string(),
                (idx + 1) as i64,
            )));
        }
    }
    Ok(None)
}

fn lasti2lineno_impl(interp: &mut Interpreter, code: &Value, lasti: i64) -> Result<i64> {
    let co_firstlineno = interp
        .get_attr(code, "co_firstlineno")
        .ok()
        .and_then(|v| v.as_int())
        .unwrap_or(0);
    if let Ok(co_lines_fn) = interp.get_attr(code, "co_lines")
        && let Ok(iter_val) = call_pos(interp, co_lines_fn, &[])
        && let Ok(entries) = interp.collect_iterable(&iter_val)
    {
        let mut last_line = co_firstlineno;
        for entry in entries {
            if let Some(t) = entry.as_tuple()
                && t.len() == 3
            {
                let start = t[0].as_int().unwrap_or(0);
                let end = t[1].as_int().unwrap_or(0);
                if let Some(ln) = t[2].as_int() {
                    last_line = ln;
                    if lasti >= start && lasti < end {
                        return Ok(ln);
                    }
                }
            }
        }
        return Ok(last_line);
    }
    Ok(co_firstlineno)
}

fn command_doc(cmd: &str) -> Option<&'static str> {
    match cmd {
        "h" | "help" => Some(
            "h(elp)\n\nWithout argument, print the list of available commands.\nWith a command name as argument, print help about that command.\n\"help pdb\" shows the full pdb documentation.\n\"help exec\" gives help on the ! command.",
        ),
        "w" | "where" | "bt" => Some(
            "w(here)\n\nPrint a stack trace, with the most recent frame at the bottom.\nAn arrow indicates the \"current frame\", which determines the\ncontext of most commands.  'bt' is an alias for this command.",
        ),
        "d" | "down" => Some(
            "d(own) [count]\n\nMove the current frame count (default one) levels down in the\nstack trace (to a newer frame).",
        ),
        "u" | "up" => Some(
            "u(p) [count]\n\nMove the current frame count (default one) levels up in the\nstack trace (to an older frame).",
        ),
        "b" | "break" => Some(
            "b(reak) [ ([filename:]lineno | function) [, condition] ]\n\nWithout argument, list all breaks.\nWith a line number argument, set a break at this line in the\ncurrent file.  With a function name, set a break at the first\nexecutable line of that function.",
        ),
        "tbreak" => Some(
            "tbreak [ ([filename:]lineno | function) [, condition] ]\n\nSame arguments as break, but sets a temporary breakpoint: it\nis automatically deleted when first hit.",
        ),
        "cl" | "clear" => Some(
            "cl(ear) [filename:lineno | bpnumber ...]\n\nWith a space separated list of breakpoint numbers, clear\nthose breakpoints.  Without argument, clear all breaks.",
        ),
        "disable" => Some(
            "disable bpnumber [bpnumber ...]\n\nDisables the breakpoints given as a space separated list of\nbreakpoint numbers.",
        ),
        "enable" => Some(
            "enable bpnumber [bpnumber ...]\n\nEnables the breakpoints given as a space separated list of\nbreakpoint numbers.",
        ),
        "ignore" => {
            Some("ignore bpnumber [count]\n\nSet the ignore count for the given breakpoint number.")
        }
        "condition" => {
            Some("condition bpnumber [condition]\n\nSet a new condition for the breakpoint.")
        }
        "commands" => Some(
            "(Pdb) commands [bpnumber]\n(com) ...\n(com) end\n(Pdb)\n\nSpecify a list of commands for breakpoint number bpnumber.\nThe commands themselves are entered on the following lines.\nType a line containing just 'end' to terminate the commands.\nThe commands are executed when the breakpoint is hit.",
        ),
        "s" | "step" => Some(
            "s(tep)\n\nExecute the current line, stop at the first possible occasion\n(either in a function that is called or in the current\nfunction).",
        ),
        "n" | "next" => Some(
            "n(ext)\n\nContinue execution until the next line in the current function\nis reached or it returns.",
        ),
        "unt" | "until" => Some(
            "unt(il) [lineno]\n\nWithout argument, continue execution until the line with a\nnumber greater than the current one is reached.",
        ),
        "r" | "return" => {
            Some("r(eturn)\n\nContinue execution until the current function returns.")
        }
        "c" | "cont" | "continue" => {
            Some("c(ont(inue))\n\nContinue execution, only stop when a breakpoint is encountered.")
        }
        "j" | "jump" => Some("j(ump) lineno\n\nSet the next line that will be executed."),
        "debug" => Some(
            "debug code\n\nEnter a recursive debugger that steps through the code\nargument (which is an arbitrary expression or statement to be\nexecuted in the current environment).",
        ),
        "interact" => Some(
            "interact\n\nStart an interactive interpreter whose global namespace\ncontains all the (global and local) names found in the current scope.",
        ),
        "l" | "list" => {
            Some("l(ist) [first[, last] | .]\n\nList source code for the current file.")
        }
        "ll" | "longlist" => {
            Some("ll | longlist\n\nList the whole source code for the current function or frame.")
        }
        "a" | "args" => Some("a(rgs)\n\nPrint the argument list of the current function."),
        "rv" | "retval" => {
            Some("retval\n\nPrint the return value for the last return of a function.")
        }
        "p" => Some("p expression\n\nPrint the value of the expression."),
        "pp" => Some("pp expression\n\nPretty-print the value of the expression."),
        "whatis" => Some("whatis expression\n\nPrint the type of the argument."),
        "source" => {
            Some("source expression\n\nTry to get source code for the given object and display it.")
        }
        "display" => {
            Some("display [expression]\n\nDisplay the value of the expression if it changed.")
        }
        "undisplay" => Some(
            "undisplay [expression]\n\nDo not display the expression any more in the current frame.",
        ),
        "alias" => {
            Some("alias [name [command]]\n\nCreate an alias called 'name' that executes 'command'.")
        }
        "unalias" => Some("unalias name\n\nDelete the specified alias."),
        "q" | "quit" | "exit" => {
            Some("q(uit) | exit\n\nQuit from the debugger. The program being executed is aborted.")
        }
        "EOF" => Some("EOF\n\nHandles the receipt of EOF as a command."),
        "run" | "restart" => Some("run [args...]\n\nRestart the debugged python program."),
        _ => None,
    }
}

fn format_help_from_doc(prompt: &str, doc: &str) -> String {
    let lines: Vec<&str> = doc.trim_end().lines().map(str::trim).collect();
    if lines.is_empty() {
        return "No help message found.".to_string();
    }
    let usage_end = lines.iter().position(|l| l.is_empty()).unwrap_or(1);
    let indent = " ".repeat(prompt.len());
    let mut formatted = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let prefix = if i == 0 {
            "Usage: "
        } else if i < usage_end {
            "       "
        } else {
            ""
        };
        formatted.push(format!("{indent}{prefix}{line}"));
    }
    formatted.join("\n")
}

fn do_break_impl(
    interp: &mut Interpreter,
    self_val: &Value,
    arg_str: &str,
    temporary: bool,
) -> Result<Value> {
    if arg_str.is_empty() {
        let breaks = interp.get_attr(self_val, "breaks")?;
        if interp.truthy_value(&breaks)? {
            pdb_message(interp, self_val, "Num Type         Disp Enb   Where")?;
            let bp_cls = bdb_attr(interp, "Breakpoint")?;
            let bpbynumber = interp.get_attr(&bp_cls, "bpbynumber")?;
            let bps = interp.collect_iterable(&bpbynumber)?;
            for bp in bps {
                if interp.truthy_value(&bp)? {
                    let fmt = call_method(interp, &bp, "bpformat", &[])?;
                    let s = interp.render_value_as_str(&fmt)?;
                    pdb_message(interp, self_val, &s)?;
                }
            }
        }
        return Ok(Value::none());
    }

    let mut arg = arg_str.to_string();
    let mut cond: Option<String> = None;
    if let Some(comma) = arg.find(',')
        && comma > 0
    {
        let c = arg[comma + 1..].trim_start().to_string();
        if let Some(err) = compile_error_message(interp, &c) {
            pdb_error(interp, self_val, &format!("Invalid condition {c}: {err}"))?;
            return Ok(Value::none());
        }
        cond = Some(c);
        arg = arg[..comma].trim_end().to_string();
    }

    let mut filename: Option<String> = None;
    let lineno: Option<i64>;
    let mut funcname: Option<String> = None;

    if let Some(colon) = arg.rfind(':') {
        let raw_file = arg[..colon].trim_end();
        let found = call_method(interp, self_val, "lookupmodule", &[Value::string(raw_file)])?;
        if !interp.truthy_value(&found)? {
            let repr_f = render_value_repr(interp, &Value::string(raw_file))?;
            pdb_error(
                interp,
                self_val,
                &format!("{repr_f} not found from sys.path"),
            )?;
            return Ok(Value::none());
        }
        filename = Some(interp.render_value_as_str(&found)?);
        let line_part = arg[colon + 1..].trim_start();
        match line_part.parse::<i64>() {
            Ok(n) => lineno = Some(n),
            Err(_) => {
                pdb_error(interp, self_val, &format!("Bad lineno: {line_part}"))?;
                return Ok(Value::none());
            }
        }
    } else if let Ok(n) = arg.trim().parse::<i64>() {
        lineno = Some(n);
    } else {
        let curframe = interp.get_attr(self_val, "curframe")?;
        let f_globals = interp.get_attr(&curframe, "f_globals")?;
        let f_locals = interp.get_attr(self_val, "curframe_locals")?;
        let func = call_pos(
            interp,
            Value::builtin_function("eval"),
            &[Value::string(&arg), f_globals, f_locals],
        )
        .unwrap_or_else(|_| Value::string(&arg));
        let func = interp.get_attr(&func, "__func__").unwrap_or(func);
        if let Ok(code) = interp.get_attr(&func, "__code__") {
            let co_name = interp.get_attr(&code, "co_name")?;
            let co_firstlineno = interp.get_attr(&code, "co_firstlineno")?;
            let co_filename = interp.get_attr(&code, "co_filename")?;
            funcname = Some(interp.render_value_as_str(&co_name)?);
            lineno = Some(co_firstlineno.as_int().unwrap_or(1));
            filename = Some(interp.render_value_as_str(&co_filename)?);
        } else {
            let li = call_method(interp, self_val, "lineinfo", &[Value::string(&arg)])?;
            let parts = interp.collect_iterable(&li)?;
            if parts.len() == 3 && interp.truthy_value(&parts[0])? {
                funcname = Some(interp.render_value_as_str(&parts[0])?);
                filename = Some(interp.render_value_as_str(&parts[1])?);
                lineno = Some(
                    parts[2]
                        .as_int()
                        .or_else(|| parts[2].as_str().and_then(|s| s.parse::<i64>().ok()))
                        .unwrap_or(1),
                );
            } else {
                let repr_arg = render_value_repr(interp, &Value::string(&arg))?;
                pdb_error(
                    interp,
                    self_val,
                    &format!(
                        "The specified object {repr_arg} is not a function or was not found along sys.path."
                    ),
                )?;
                return Ok(Value::none());
            }
        }
    }

    let fname = match filename {
        Some(f) if !f.is_empty() => f,
        _ => {
            let df = call_method(interp, self_val, "defaultFile", &[])?;
            interp.render_value_as_str(&df)?
        }
    };
    let line_num = lineno.unwrap_or(1);
    let checked = call_method(
        interp,
        self_val,
        "checkline",
        &[Value::string(&fname), Value::int(line_num)],
    )?;
    let checked_line = checked.as_int().unwrap_or(0);
    if checked_line != 0 {
        let cond_val = cond.map(Value::string).unwrap_or_else(Value::none);
        let func_val = funcname.map(Value::string).unwrap_or_else(Value::none);
        let err = call_method(
            interp,
            self_val,
            "set_break",
            &[
                Value::string(&fname),
                Value::int(checked_line),
                Value::bool_(temporary),
                cond_val,
                func_val,
            ],
        )?;
        if interp.truthy_value(&err)? {
            let err_s = interp.render_value_as_str(&err)?;
            pdb_error(interp, self_val, &err_s)?;
        } else {
            let bps_val = call_method(
                interp,
                self_val,
                "get_breaks",
                &[Value::string(&fname), Value::int(checked_line)],
            )?;
            let bps = interp.collect_iterable(&bps_val)?;
            if let Some(bp) = bps.last() {
                let num = interp.get_attr(bp, "number")?.as_int().unwrap_or(0);
                let bf = interp.get_attr(bp, "file")?;
                let bf_s = interp.render_value_as_str(&bf)?;
                let bl = interp.get_attr(bp, "line")?.as_int().unwrap_or(0);
                pdb_message(
                    interp,
                    self_val,
                    &format!("Breakpoint {num} at {bf_s}:{bl}"),
                )?;
            }
        }
    }
    Ok(Value::none())
}

/// Wire `Pdb` inheritance from `(bdb.Bdb, cmd.Cmd)` and install all short
/// command aliases on `Pdb`.
pub(crate) fn prepare_module(interp: &mut Interpreter, module: &Value) {
    let ValueKind::PyModule(mod_rc) = module.kind() else {
        return;
    };
    let pdb_val = mod_rc.borrow().attrs.get("Pdb").cloned();
    let Some(pdb_val) = pdb_val else {
        return;
    };
    let ValueKind::PyClass(pdb_cls) = pdb_val.kind() else {
        return;
    };

    let mut bases = Vec::new();
    if let Ok(bdb_mod) = interp.load_module("bdb")
        && let Ok(bdb_val) = interp.get_attr(&bdb_mod, "Bdb")
        && let ValueKind::PyClass(bdb_cls) = bdb_val.kind()
    {
        bases.push(Rc::clone(bdb_cls));
    }
    if let Ok(cmd_mod) = interp.load_module("cmd")
        && let Ok(cmd_val) = interp.get_attr(&cmd_mod, "Cmd")
        && let ValueKind::PyClass(cmd_cls) = cmd_val.kind()
    {
        bases.push(Rc::clone(cmd_cls));
    }
    if !bases.is_empty() {
        crate::builtin_modules::macros::link_class_bases(pdb_cls, bases);
    }

    // Bind standard CPython command and completion aliases onto Pdb.
    let aliases = [
        ("do_b", "do_break"),
        ("do_cl", "do_clear"),
        ("do_w", "do_where"),
        ("do_bt", "do_where"),
        ("do_u", "do_up"),
        ("do_d", "do_down"),
        ("do_unt", "do_until"),
        ("do_s", "do_step"),
        ("do_n", "do_next"),
        ("do_r", "do_return"),
        ("do_c", "do_continue"),
        ("do_cont", "do_continue"),
        ("do_j", "do_jump"),
        ("do_q", "do_quit"),
        ("do_exit", "do_quit"),
        ("do_a", "do_args"),
        ("do_rv", "do_retval"),
        ("do_l", "do_list"),
        ("do_ll", "do_longlist"),
        ("do_h", "do_help"),
        ("do_restart", "do_run"),
        // Tab-completion aliases matching CPython 3.12.3 Lib/pdb.py.
        ("complete_commands", "_complete_bpnumber"),
        ("complete_break", "_complete_location"),
        ("complete_b", "_complete_location"),
        ("complete_tbreak", "_complete_location"),
        ("complete_enable", "_complete_bpnumber"),
        ("complete_disable", "_complete_bpnumber"),
        ("complete_condition", "_complete_bpnumber"),
        ("complete_ignore", "_complete_bpnumber"),
        ("complete_clear", "_complete_location"),
        ("complete_cl", "_complete_location"),
        ("complete_debug", "_complete_expression"),
        ("complete_print", "_complete_expression"),
        ("complete_p", "_complete_expression"),
        ("complete_pp", "_complete_expression"),
        ("complete_source", "_complete_expression"),
        ("complete_whatis", "_complete_expression"),
        ("complete_display", "_complete_expression"),
    ];
    let mut cls_mut = pdb_cls.borrow_mut();
    for (alias, target) in aliases {
        if let Some(method) = cls_mut.attrs.get(target).cloned() {
            cls_mut.attrs.insert(alias.to_string(), method);
        }
    }
}

pyrust_module! {
    constants {
        "__all__" => Value::list(vec![
            Value::string("run"),
            Value::string("pm"),
            Value::string("Pdb"),
            Value::string("runeval"),
            Value::string("runctx"),
            Value::string("runcall"),
            Value::string("set_trace"),
            Value::string("post_mortem"),
            Value::string("help"),
        ]),
        "line_prefix" => Value::string(DEFAULT_LINE_PREFIX),
        "TESTCMD" => Value::string("import x; x.main()"),
        "_usage" => Value::string(PDB_USAGE),
    }

    /// Causes a debugger to be restarted for the debugged python program.
    exception Restart;

    class _ScriptTarget {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            val: PyValue,
        ) -> Result<Value> {
            let os_path = _interp.load_module("os.path")?;
            let realpath = _interp.get_attr(&os_path, "realpath")?;
            let resolved = call_pos(_interp, realpath, std::slice::from_ref(&val.0))?;
            _interp.assign_attr(self_val.0.clone(), "_value", resolved)?;
            _interp.assign_attr(self_val.0.clone(), "orig", val.0)?;
            Ok(Value::none())
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_value")
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let v = _interp.get_attr(self_val.0, "_value")?;
            Ok(Value::string(render_value_repr(_interp, &v)?))
        }

        fn __add__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            let v = _interp.get_attr(self_val.0, "_value")?;
            let lhs = _interp.render_value_as_str(&v)?;
            let rhs = other.0.as_str().ok_or_else(|| {
                PyError::named("TypeError", "can only concatenate str to _ScriptTarget")
            })?;
            Ok(Value::string(format!("{lhs}{rhs}")))
        }

        fn __radd__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            let v = _interp.get_attr(self_val.0, "_value")?;
            let rhs = _interp.render_value_as_str(&v)?;
            let lhs = other.0.as_str().ok_or_else(|| {
                PyError::named("TypeError", "can only concatenate str to _ScriptTarget")
            })?;
            Ok(Value::string(format!("{lhs}{rhs}")))
        }

        fn check(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            use crate::builtin_modules::cli_support::{print, sys_attr, sys_exit, text};

            let val = _interp.get_attr(self_val.0, "_value")?;
            let orig = _interp.get_attr(self_val.0, "orig")?;
            let os_path = _interp.load_module("os.path")?;
            let exists_fn = _interp.get_attr(&os_path, "exists")?;
            let exists = call_pos(_interp, exists_fn, std::slice::from_ref(&val))?;
            if !_interp.truthy_value(&exists)? {
                print(_interp, &[text("Error:"), orig, text("does not exist")])?;
                return sys_exit(_interp, Value::int(1));
            }
            let isdir_fn = _interp.get_attr(&os_path, "isdir")?;
            let isdir = call_pos(_interp, isdir_fn, std::slice::from_ref(&val))?;
            if _interp.truthy_value(&isdir)? {
                print(_interp, &[text("Error:"), orig, text("is a directory")])?;
                return sys_exit(_interp, Value::int(1));
            }
            let dirname_fn = _interp.get_attr(&os_path, "dirname")?;
            let dir = call_pos(_interp, dirname_fn, &[val])?;
            let sys_path = sys_attr(_interp, "path")?;
            let path_items = _interp.collect_iterable(&sys_path)?;
            if path_items.is_empty() {
                call_method(_interp, &sys_path, "insert", &[Value::int(0), dir])?;
            } else {
                call_method(_interp, &sys_path, "__setitem__", &[Value::int(0), dir])?;
            }
            Ok(Value::none())
        }

        #[getter]
        fn filename(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_value")
        }

        #[getter]
        fn namespace(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let val = _interp.get_attr(self_val.0, "_value")?;
            let builtins = _interp.load_module("builtins")?;
            let builtins_dict = _interp.get_attr(&builtins, "__dict__")?;
            dict_from_entries(
                _interp,
                &[
                    ("__name__", Value::string("__main__")),
                    ("__file__", val),
                    ("__builtins__", builtins_dict),
                    ("__spec__", Value::none()),
                ],
            )
        }

        #[getter]
        fn code(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let val = _interp.get_attr(self_val.0, "_value")?;
            let io_mod = _interp.load_module("io")?;
            let open_code = _interp.get_attr(&io_mod, "open_code")?;
            let fp = call_pos(_interp, open_code, std::slice::from_ref(&val))?;
            let read_res = call_method(_interp, &fp, "read", &[]);
            let close_res = call_method(_interp, &fp, "close", &[]);
            let data = read_res?;
            close_res?;
            let data_repr = render_value_repr(_interp, &data)?;
            let path_repr = render_value_repr(_interp, &val)?;
            Ok(Value::string(format!(
                "exec(compile({data_repr}, {path_repr}, 'exec'))"
            )))
        }
    }

    class _ModuleTarget {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            val: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_value", val.0)?;
            _interp.assign_attr(self_val.0.clone(), "_cached_details", Value::none())?;
            Ok(Value::none())
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.get_attr(self_val.0, "_value")
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let v = _interp.get_attr(self_val.0, "_value")?;
            Ok(Value::string(render_value_repr(_interp, &v)?))
        }

        fn __add__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            let v = _interp.get_attr(self_val.0, "_value")?;
            let lhs = _interp.render_value_as_str(&v)?;
            let rhs = other.0.as_str().ok_or_else(|| {
                PyError::named("TypeError", "can only concatenate str to _ModuleTarget")
            })?;
            Ok(Value::string(format!("{lhs}{rhs}")))
        }

        fn __radd__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            let v = _interp.get_attr(self_val.0, "_value")?;
            let rhs = _interp.render_value_as_str(&v)?;
            let lhs = other.0.as_str().ok_or_else(|| {
                PyError::named("TypeError", "can only concatenate str to _ModuleTarget")
            })?;
            Ok(Value::string(format!("{lhs}{rhs}")))
        }

        #[getter]
        fn _details(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let cached = _interp.get_attr(self_val.0, "_cached_details")?;
            if !cached.is_none() {
                return Ok(cached);
            }
            let val = _interp.get_attr(self_val.0, "_value")?;
            let runpy_mod = _interp.load_module("runpy")?;
            let get_details = _interp.get_attr(&runpy_mod, "_get_module_details")?;
            let details = call_pos(_interp, get_details, &[val])?;
            _interp.assign_attr(self_val.0.clone(), "_cached_details", details.clone())?;
            Ok(details)
        }

        fn check(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            use crate::builtin_modules::cli_support::{print, str_of, sys_exit};

            match _interp.get_attr(self_val.0, "_details") {
                Ok(_) => Ok(Value::none()),
                Err(err) => {
                    let exc = materialize_with_traceback(_interp, err.clone())?;
                    if is_instance_of_class_name(_interp, &exc, "ImportError") {
                        let msg = str_of(_interp, &exc)?;
                        print(_interp, &[Value::string(format!("ImportError: {msg}"))])?;
                        return sys_exit(_interp, Value::int(1));
                    }
                    if is_instance_of_class_name(_interp, &exc, "Exception") {
                        print_exception_value(_interp, &exc);
                        return sys_exit(_interp, Value::int(1));
                    }
                    Err(PyError::raised(exc))
                }
            }
        }

        #[getter]
        fn code(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let details = _interp.get_attr(self_val.0, "_details")?;
            let parts = _interp.collect_iterable(&details)?;
            Ok(parts.get(2).cloned().unwrap_or_else(Value::none))
        }

        #[getter]
        fn _spec(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let details = _interp.get_attr(self_val.0, "_details")?;
            let parts = _interp.collect_iterable(&details)?;
            Ok(parts.get(1).cloned().unwrap_or_else(Value::none))
        }

        #[getter]
        fn filename(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let code = _interp.get_attr(self_val.0, "code")?;
            _interp.get_attr(&code, "co_filename")
        }

        #[getter]
        fn namespace(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let fname = _interp.get_attr(self_val.0, "filename")?;
            let spec = _interp.get_attr(self_val.0, "_spec")?;
            let os_path = _interp.load_module("os.path")?;
            let abspath = _interp.get_attr(&os_path, "abspath")?;
            let normcase = _interp.get_attr(&os_path, "normcase")?;
            let abs = call_pos(_interp, abspath, &[fname])?;
            let file_val = call_pos(_interp, normcase, &[abs])?;
            let parent = _interp.get_attr(&spec, "parent")?;
            let loader = _interp.get_attr(&spec, "loader")?;
            let builtins = _interp.load_module("builtins")?;
            let builtins_dict = _interp.get_attr(&builtins, "__dict__")?;
            dict_from_entries(
                _interp,
                &[
                    ("__name__", Value::string("__main__")),
                    ("__file__", file_val),
                    ("__package__", parent),
                    ("__loader__", loader),
                    ("__spec__", spec),
                    ("__builtins__", builtins_dict),
                ],
            )
        }
    }

    class Pdb {
        constants {
            "_previous_sigint_handler" => Value::none(),
            "commands_resuming" => Value::list(vec![
                Value::string("do_continue"),
                Value::string("do_step"),
                Value::string("do_next"),
                Value::string("do_return"),
                Value::string("do_quit"),
                Value::string("do_jump"),
            ]),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] completekey: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] stdin: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] stdout: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] skip: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] nosigint: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] readrc: OptValueRef<'_>,
        ) -> Result<Value> {
            let ckey = completekey
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::string("tab"));
            let stdin_val = stdin.as_value().cloned().unwrap_or_else(Value::none);
            let stdout_val = stdout.as_value().cloned().unwrap_or_else(Value::none);
            let skip_val = skip.as_value().cloned().unwrap_or_else(Value::none);
            let nosig_val = nosigint
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::bool_(false));
            let readrc_val = readrc
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::bool_(true));

            // Call bdb.Bdb.__init__(self, skip=skip)
            let bdb_cls = bdb_attr(_interp, "Bdb")?;
            let bdb_init = _interp.get_attr(&bdb_cls, "__init__")?;
            call_kw(
                _interp,
                bdb_init,
                std::slice::from_ref(self_val.0),
                &[("skip", skip_val)],
            )?;

            // Call cmd.Cmd.__init__(self, completekey, stdin, stdout)
            let cmd_mod = _interp.load_module("cmd")?;
            let cmd_cls = _interp.get_attr(&cmd_mod, "Cmd")?;
            let cmd_init = _interp.get_attr(&cmd_cls, "__init__")?;
            call_pos(
                _interp,
                cmd_init,
                &[self_val.0.clone(), ckey, stdin_val, stdout_val.clone()],
            )?;

            // sys.audit("pdb.Pdb")
            if let Ok(sys_mod) = _interp.load_module("sys")
                && let Ok(audit_fn) = _interp.get_attr(&sys_mod, "audit")
            {
                call_pos(_interp, audit_fn, &[Value::string("pdb.Pdb")])?;
            }

            if _interp.truthy_value(&stdout_val)? {
                _interp.assign_attr(self_val.0.clone(), "use_rawinput", Value::int(0))?;
            }
            _interp.assign_attr(self_val.0.clone(), "prompt", Value::string("(Pdb) "))?;
            _interp.assign_attr(self_val.0.clone(), "aliases", Value::dict(PyDict::default()))?;
            _interp.assign_attr(
                self_val.0.clone(),
                "displaying",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(self_val.0.clone(), "mainpyfile", Value::string(""))?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_wait_for_mainpyfile",
                Value::bool_(false),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "tb_lineno",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(self_val.0.clone(), "allow_kbdint", Value::bool_(false))?;
            _interp.assign_attr(self_val.0.clone(), "nosigint", nosig_val)?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_user_requested_quit",
                Value::bool_(false),
            )?;

            let mut rc_lines: Vec<Value> = Vec::new();
            if _interp.truthy_value(&readrc_val)? {
                let mut candidates = Vec::new();
                if let Ok(os_path) = _interp.load_module("os.path")
                    && let Ok(expand) = _interp.get_attr(&os_path, "expanduser")
                    && let Ok(home_rc) =
                        call_pos(_interp, expand, &[Value::string("~/.pdbrc")])
                    && let Some(p) = home_rc.as_str()
                {
                    candidates.push(p.to_string());
                }
                candidates.push(".pdbrc".to_string());
                for path in candidates {
                    if let Ok(contents) = std::fs::read_to_string(&path) {
                        for line in contents.split_inclusive('\n') {
                            rc_lines.push(Value::string(line));
                        }
                    }
                }
            }
            _interp.assign_attr(self_val.0.clone(), "rcLines", Value::list(rc_lines))?;
            _interp.assign_attr(
                self_val.0.clone(),
                "commands",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "commands_doprompt",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "commands_silent",
                Value::dict(PyDict::default()),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "commands_defining",
                Value::bool_(false),
            )?;
            _interp.assign_attr(self_val.0.clone(), "commands_bnum", Value::none())?;
            Ok(Value::none())
        }

        fn sigint_handler(
            #[positional_only] self_val: PyValueRef<'_>,
            _signum: PyValue,
            frame: PyValue,
        ) -> Result<Value> {
            let allow = _interp.get_attr(self_val.0, "allow_kbdint")?;
            if _interp.truthy_value(&allow)? {
                if let Some(cls) = crate::interpreter::lookup_exc_class("KeyboardInterrupt") {
                    let exc = call_pos(_interp, Value::py_class(cls), &[])?;
                    return Err(PyError::raised(exc));
                }
                return Err(PyError::named("KeyboardInterrupt", ""));
            }
            pdb_message(
                _interp,
                self_val.0,
                "\nProgram interrupted. (Use 'cont' to resume).",
            )?;
            call_method(_interp, self_val.0, "set_step", &[])?;
            call_method(_interp, self_val.0, "set_trace", &[frame.0])?;
            Ok(Value::none())
        }

        fn reset(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let bdb_cls = bdb_attr(_interp, "Bdb")?;
            let bdb_reset = _interp.get_attr(&bdb_cls, "reset")?;
            call_pos(_interp, bdb_reset, std::slice::from_ref(self_val.0))?;
            call_method(_interp, self_val.0, "forget", &[])?;
            Ok(Value::none())
        }

        fn forget(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "lineno", Value::none())?;
            _interp.assign_attr(self_val.0.clone(), "stack", Value::list(Vec::new()))?;
            _interp.assign_attr(self_val.0.clone(), "curindex", Value::int(0))?;
            if let Ok(cf) = _interp.get_attr(self_val.0, "curframe")
                && !cf.is_none()
                && let Ok(fg) = _interp.get_attr(&cf, "f_globals")
            {
                let _ = call_method(
                    _interp,
                    &fg,
                    "pop",
                    &[Value::string("__pdb_convenience_variables"), Value::none()],
                );
            }
            _interp.assign_attr(self_val.0.clone(), "curframe", Value::none())?;
            _interp.assign_attr(
                self_val.0.clone(),
                "curframe_locals",
                Value::dict(PyDict::default()),
            )?;
            if let Ok(tbl) = _interp.get_attr(self_val.0, "tb_lineno") {
                let _ = call_method(_interp, &tbl, "clear", &[]);
            }
            Ok(Value::none())
        }

        fn setup(
            #[positional_only] self_val: PyValueRef<'_>,
            f: PyValue,
            tb: PyValue,
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "forget", &[])?;
            let pair = call_method(_interp, self_val.0, "get_stack", &[f.0, tb.0.clone()])?;
            let items = _interp.collect_iterable(&pair)?;
            let stack_val = items.first().cloned().unwrap_or_else(|| Value::list(Vec::new()));
            let curindex_val = items.get(1).cloned().unwrap_or_else(|| Value::int(0));
            _interp.assign_attr(self_val.0.clone(), "stack", stack_val.clone())?;
            _interp.assign_attr(self_val.0.clone(), "curindex", curindex_val.clone())?;

            let tb_lineno_dict = _interp.get_attr(self_val.0, "tb_lineno")?;
            let mut cur_tb = tb.0;
            while !cur_tb.is_none() {
                let tb_frame = _interp.get_attr(&cur_tb, "tb_frame")?;
                let tb_code = _interp.get_attr(&tb_frame, "f_code")?;
                let tb_lasti = _interp
                    .get_attr(&cur_tb, "tb_lasti")
                    .ok()
                    .and_then(|v| v.as_int())
                    .unwrap_or(-1);
                let ln = if tb_lasti >= 0 {
                    lasti2lineno_impl(_interp, &tb_code, tb_lasti)?
                } else {
                    _interp
                        .get_attr(&cur_tb, "tb_lineno")?
                        .as_int()
                        .unwrap_or(0)
                };
                call_method(
                    _interp,
                    &tb_lineno_dict,
                    "__setitem__",
                    &[tb_frame, Value::int(ln)],
                )?;
                cur_tb = _interp.get_attr(&cur_tb, "tb_next")?;
            }

            let cur_entry = _interp.eval_index(&stack_val, curindex_val)?;
            let cur_frame = _interp.eval_index(&cur_entry, Value::int(0))?;
            _interp.assign_attr(self_val.0.clone(), "curframe", cur_frame.clone())?;
            let f_locals = _interp.get_attr(&cur_frame, "f_locals")?;
            _interp.assign_attr(self_val.0.clone(), "curframe_locals", f_locals)?;
            call_method(
                _interp,
                self_val.0,
                "set_convenience_variable",
                &[cur_frame.clone(), Value::string("_frame"), cur_frame],
            )?;

            let rc_lines = _interp.get_attr(self_val.0, "rcLines")?;
            if _interp.truthy_value(&rc_lines)? {
                let raw = _interp.collect_iterable(&rc_lines)?;
                let filtered: Vec<Value> = raw
                    .into_iter()
                    .filter(|v| {
                        let s = v.as_str().unwrap_or("").trim();
                        !s.is_empty() && !s.starts_with('#')
                    })
                    .collect();
                _interp.assign_attr(self_val.0.clone(), "cmdqueue", Value::list(filtered))?;
                _interp.assign_attr(self_val.0.clone(), "rcLines", Value::list(Vec::new()))?;
            }
            Ok(Value::none())
        }

        fn user_call(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            _argument_list: PyValue,
        ) -> Result<Value> {
            let wait = _interp.get_attr(self_val.0, "_wait_for_mainpyfile")?;
            if _interp.truthy_value(&wait)? {
                return Ok(Value::none());
            }
            let stop = call_method(
                _interp,
                self_val.0,
                "stop_here",
                std::slice::from_ref(&frame.0),
            )?;
            if _interp.truthy_value(&stop)? {
                pdb_message(_interp, self_val.0, "--Call--")?;
                call_method(_interp, self_val.0, "interaction", &[frame.0, Value::none()])?;
            }
            Ok(Value::none())
        }

        fn user_line(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
        ) -> Result<Value> {
            let wait = _interp.get_attr(self_val.0, "_wait_for_mainpyfile")?;
            if _interp.truthy_value(&wait)? {
                let mainpy = _interp.get_attr(self_val.0, "mainpyfile")?;
                let code = _interp.get_attr(&frame.0, "f_code")?;
                let fname = _interp.get_attr(&code, "co_filename")?;
                let canon = call_method(_interp, self_val.0, "canonic", &[fname])?;
                let lineno = _interp
                    .get_attr(&frame.0, "f_lineno")
                    .ok()
                    .and_then(|v| v.as_int())
                    .unwrap_or(1);
                if mainpy.as_str() != canon.as_str() || lineno <= 0 {
                    return Ok(Value::none());
                }
                _interp.assign_attr(
                    self_val.0.clone(),
                    "_wait_for_mainpyfile",
                    Value::bool_(false),
                )?;
            }
            let should_interact = call_method(
                _interp,
                self_val.0,
                "bp_commands",
                std::slice::from_ref(&frame.0),
            )?;
            if _interp.truthy_value(&should_interact)? {
                call_method(_interp, self_val.0, "interaction", &[frame.0, Value::none()])?;
            }
            Ok(Value::none())
        }

        fn bp_commands(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
        ) -> Result<Value> {
            let curbp = _interp
                .get_attr(self_val.0, "currentbp")
                .unwrap_or_else(|_| Value::bool_(false));
            let commands = _interp.get_attr(self_val.0, "commands")?;
            if _interp.truthy_value(&curbp)? {
                let has = call_method(
                    _interp,
                    &commands,
                    "__contains__",
                    std::slice::from_ref(&curbp),
                )?;
                if _interp.truthy_value(&has)? {
                    _interp.assign_attr(self_val.0.clone(), "currentbp", Value::int(0))?;
                    let lastcmd_back = _interp.get_attr(self_val.0, "lastcmd")?;
                    call_method(_interp, self_val.0, "setup", &[frame.0, Value::none()])?;
                    let cmd_list_val = _interp.eval_index(&commands, curbp.clone())?;
                    let cmd_list = _interp.collect_iterable(&cmd_list_val)?;
                    for line in cmd_list {
                        call_method(_interp, self_val.0, "onecmd", &[line])?;
                    }
                    _interp.assign_attr(self_val.0.clone(), "lastcmd", lastcmd_back)?;
                    let silent_map = _interp.get_attr(self_val.0, "commands_silent")?;
                    let is_silent = _interp.eval_index(&silent_map, curbp.clone())?;
                    if !_interp.truthy_value(&is_silent)? {
                        let stack = _interp.get_attr(self_val.0, "stack")?;
                        let curidx = _interp.get_attr(self_val.0, "curindex")?;
                        let entry = _interp.eval_index(&stack, curidx)?;
                        call_method(_interp, self_val.0, "print_stack_entry", &[entry])?;
                    }
                    let doprompt_map = _interp.get_attr(self_val.0, "commands_doprompt")?;
                    let doprompt = _interp.eval_index(&doprompt_map, curbp)?;
                    if _interp.truthy_value(&doprompt)? {
                        call_method(_interp, self_val.0, "_cmdloop", &[])?;
                    }
                    call_method(_interp, self_val.0, "forget", &[])?;
                    return Ok(Value::none());
                }
            }
            Ok(Value::int(1))
        }

        fn user_return(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            return_value: PyValue,
        ) -> Result<Value> {
            let wait = _interp.get_attr(self_val.0, "_wait_for_mainpyfile")?;
            if _interp.truthy_value(&wait)? {
                return Ok(Value::none());
            }
            let f_locals = _interp.get_attr(&frame.0, "f_locals")?;
            call_method(
                _interp,
                &f_locals,
                "__setitem__",
                &[Value::string("__return__"), return_value.0.clone()],
            )?;
            call_method(
                _interp,
                self_val.0,
                "set_convenience_variable",
                &[frame.0.clone(), Value::string("_retval"), return_value.0],
            )?;
            pdb_message(_interp, self_val.0, "--Return--")?;
            call_method(_interp, self_val.0, "interaction", &[frame.0, Value::none()])?;
            Ok(Value::none())
        }

        fn user_exception(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            exc_info: PyValue,
        ) -> Result<Value> {
            let wait = _interp.get_attr(self_val.0, "_wait_for_mainpyfile")?;
            if _interp.truthy_value(&wait)? {
                return Ok(Value::none());
            }
            let items = _interp.collect_iterable(&exc_info.0)?;
            let exc_type = items.first().cloned().unwrap_or_else(Value::none);
            let exc_value = items.get(1).cloned().unwrap_or_else(Value::none);
            let exc_tb = items.get(2).cloned().unwrap_or_else(Value::none);

            let f_locals = _interp.get_attr(&frame.0, "f_locals")?;
            call_method(
                _interp,
                &f_locals,
                "__setitem__",
                &[
                    Value::string("__exception__"),
                    Value::tuple(vec![exc_type.clone(), exc_value.clone()]),
                ],
            )?;
            call_method(
                _interp,
                self_val.0,
                "set_convenience_variable",
                &[
                    frame.0.clone(),
                    Value::string("_exception"),
                    exc_value.clone(),
                ],
            )?;
            let stop_iter_cls = crate::interpreter::lookup_exc_class("StopIteration");
            let is_internal_stop = exc_tb.is_none()
                && stop_iter_cls
                    .as_ref()
                    .is_some_and(|c| values_are_identical(&exc_type, &Value::py_class(c.clone())));
            let prefix = if is_internal_stop { "Internal " } else { "" };
            let formatted = format_exc_only(_interp, &exc_value);
            pdb_message(_interp, self_val.0, &format!("{prefix}{formatted}"))?;
            call_method(_interp, self_val.0, "interaction", &[frame.0, exc_tb])?;
            Ok(Value::none())
        }

        fn _cmdloop(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            loop {
                _interp.assign_attr(self_val.0.clone(), "allow_kbdint", Value::bool_(true))?;
                match call_method(_interp, self_val.0, "cmdloop", &[]) {
                    Ok(_) => {
                        _interp.assign_attr(
                            self_val.0.clone(),
                            "allow_kbdint",
                            Value::bool_(false),
                        )?;
                        break;
                    }
                    Err(e) if is_exc_type(_interp, &e, "KeyboardInterrupt") => {
                        pdb_message(_interp, self_val.0, "--KeyboardInterrupt--")?;
                    }
                    Err(e) => {
                        let _ = _interp.assign_attr(
                            self_val.0.clone(),
                            "allow_kbdint",
                            Value::bool_(false),
                        );
                        return Err(e);
                    }
                }
            }
            Ok(Value::none())
        }

        fn preloop(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let displaying = _interp.get_attr(self_val.0, "displaying")?;
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let entry = call_method(_interp, &displaying, "get", &[curframe])?;
            if !_interp.truthy_value(&entry)? {
                return Ok(Value::none());
            }
            let items_val = call_method(_interp, &entry, "items", &[])?;
            let pairs = _interp.collect_iterable(&items_val)?;
            for pair in pairs {
                let kv = _interp.collect_iterable(&pair)?;
                if kv.len() != 2 {
                    continue;
                }
                let expr_str = kv[0].as_str().unwrap_or("").to_string();
                let old_val = &kv[1];
                let new_val =
                    call_method(_interp, self_val.0, "_getval_except", &[kv[0].clone()])?;
                let changed = !values_are_identical(&new_val, old_val)
                    && _interp
                        .eval_binary(new_val.clone(), crate::ast::BinaryOp::Ne, old_val.clone())
                        .and_then(|v| _interp.truthy_value(&v))
                        .unwrap_or(true);
                if changed {
                    call_method(
                        _interp,
                        &entry,
                        "__setitem__",
                        &[kv[0].clone(), new_val.clone()],
                    )?;
                    let new_r = call_method(
                        _interp,
                        self_val.0,
                        "_safe_repr",
                        &[new_val, kv[0].clone()],
                    )?;
                    let old_r = call_method(
                        _interp,
                        self_val.0,
                        "_safe_repr",
                        &[old_val.clone(), kv[0].clone()],
                    )?;
                    let new_rs = _interp.render_value_as_str(&new_r)?;
                    let old_rs = _interp.render_value_as_str(&old_r)?;
                    pdb_message(
                        _interp,
                        self_val.0,
                        &format!("display {expr_str}: {new_rs}  [old: {old_rs}]"),
                    )?;
                }
            }
            Ok(Value::none())
        }

        fn interaction(
            #[positional_only] self_val: PyValueRef<'_>,
            frame: PyValue,
            traceback: PyValue,
        ) -> Result<Value> {
            let pdb_cls = pdb_attr(_interp, "Pdb")?;
            let prev_handler = _interp.get_attr(&pdb_cls, "_previous_sigint_handler")?;
            if _interp.truthy_value(&prev_handler)? {
                let signal_mod = _interp.load_module("signal")?;
                let sigint = _interp.get_attr(&signal_mod, "SIGINT")?;
                let set_sig = _interp.get_attr(&signal_mod, "signal")?;
                match call_pos(_interp, set_sig, &[sigint, prev_handler]) {
                    Ok(_) => {
                        _interp.assign_attr(pdb_cls, "_previous_sigint_handler", Value::none())?;
                    }
                    Err(e) if is_exc_type(_interp, &e, "ValueError") => {}
                    Err(e) => return Err(e),
                }
            }
            call_method(_interp, self_val.0, "setup", &[frame.0, traceback.0])?;
            let cmdqueue = _interp.get_attr(self_val.0, "cmdqueue")?;
            if !_interp.truthy_value(&cmdqueue)? {
                let stack = _interp.get_attr(self_val.0, "stack")?;
                let curindex = _interp.get_attr(self_val.0, "curindex")?;
                let entry = _interp.eval_index(&stack, curindex)?;
                call_method(_interp, self_val.0, "print_stack_entry", &[entry])?;
            }
            let loop_res = call_method(_interp, self_val.0, "_cmdloop", &[]);
            let _ = call_method(_interp, self_val.0, "forget", &[]);
            loop_res?;
            Ok(Value::none())
        }

        fn displayhook(
            #[positional_only] self_val: PyValueRef<'_>,
            obj: PyValue,
        ) -> Result<Value> {
            if !obj.0.is_none() {
                let r = render_value_repr(_interp, &obj.0)?;
                pdb_message(_interp, self_val.0, &r)?;
            }
            Ok(Value::none())
        }

        fn default(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyStr<'_>,
        ) -> Result<Value> {
            let mut src: &str = line.0.as_ref();
            if let Some(rest) = src.strip_prefix('!') {
                src = rest.trim();
            }
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let globals = _interp.get_attr(&curframe, "f_globals")?;
            let locals = _interp.get_attr(self_val.0, "curframe_locals")?;

            let code = match call_pos(
                _interp,
                Value::builtin_function("compile"),
                &[
                    Value::string(format!("{src}\n")),
                    Value::string("<stdin>"),
                    Value::string("single"),
                ],
            ) {
                Ok(c) => c,
                Err(e) => {
                    let msg = format_pyerror(_interp, &e);
                    pdb_error(_interp, self_val.0, &msg)?;
                    return Ok(Value::none());
                }
            };

            let sys_mod = _interp.load_module("sys")?;
            let save_stdout = _interp.get_attr(&sys_mod, "stdout")?;
            let save_stdin = _interp.get_attr(&sys_mod, "stdin")?;
            let save_dh = _interp.get_attr(&sys_mod, "displayhook")?;
            let my_stdin = _interp.get_attr(self_val.0, "stdin")?;
            let my_stdout = _interp.get_attr(self_val.0, "stdout")?;
            let my_dh = _interp.get_attr(self_val.0, "displayhook")?;

            _interp.assign_attr(sys_mod.clone(), "stdin", my_stdin)?;
            _interp.assign_attr(sys_mod.clone(), "stdout", my_stdout)?;
            _interp.assign_attr(sys_mod.clone(), "displayhook", my_dh)?;
            let exec_res = call_pos(
                _interp,
                Value::builtin_function("exec"),
                &[code, globals, locals],
            );
            let _ = _interp.assign_attr(sys_mod.clone(), "stdout", save_stdout);
            let _ = _interp.assign_attr(sys_mod.clone(), "stdin", save_stdin);
            let _ = _interp.assign_attr(sys_mod, "displayhook", save_dh);

            if let Err(e) = exec_res {
                let msg = format_pyerror(_interp, &e);
                pdb_error(_interp, self_val.0, &msg)?;
            }
            Ok(Value::none())
        }

        fn _replace_convenience_variables(
            #[positional_only] _self_val: PyValueRef<'_>,
            line: PyStr<'_>,
        ) -> Result<Value> {
            let line_str: &str = line.0.as_ref();
            if !line_str.contains('$') {
                return Ok(Value::string(line_str));
            }
            let io_mod = _interp.load_module("io")?;
            let string_io_cls = _interp.get_attr(&io_mod, "StringIO")?;
            let buf = call_pos(_interp, string_io_cls, &[Value::string(line_str)])?;
            let readline = _interp.get_attr(&buf, "readline")?;
            let tok_mod = _interp.load_module("tokenize")?;
            let gen_tokens = _interp.get_attr(&tok_mod, "generate_tokens")?;
            let token_mod = _interp.load_module("token")?;
            let tok_op = _interp.get_attr(&token_mod, "OP")?.as_int().unwrap_or(-1);
            let tok_name = _interp.get_attr(&token_mod, "NAME")?.as_int().unwrap_or(-1);
            let iter_val = call_pos(_interp, gen_tokens, &[readline])?;
            let tokens = match _interp.collect_iterable(&iter_val) {
                Ok(ts) => ts,
                Err(_) => return Ok(Value::string(line_str)),
            };

            let mut dollar_start: Option<(i64, i64)> = None;
            let mut dollar_end: Option<(i64, i64)> = None;
            let mut replacements: Vec<(usize, usize, String)> = Vec::new();
            for t in tokens {
                let parts = _interp.collect_iterable(&t)?;
                if parts.len() < 4 {
                    continue;
                }
                let ttype = parts[0].as_int().unwrap_or(-1);
                let tstr = parts[1].as_str().unwrap_or("");
                let start_items = _interp.collect_iterable(&parts[2])?;
                let end_items = _interp.collect_iterable(&parts[3])?;
                if start_items.len() < 2 || end_items.len() < 2 {
                    continue;
                }
                let start = (
                    start_items[0].as_int().unwrap_or(0),
                    start_items[1].as_int().unwrap_or(0),
                );
                let end = (
                    end_items[0].as_int().unwrap_or(0),
                    end_items[1].as_int().unwrap_or(0),
                );
                if ttype == tok_op && tstr == "$" {
                    dollar_start = Some(start);
                    dollar_end = Some(end);
                } else if dollar_end == Some(start)
                    && ttype == tok_name
                    && let Some(ds) = dollar_start
                {
                    replacements.push((
                        ds.1.max(0) as usize,
                        end.1.max(0) as usize,
                        tstr.to_string(),
                    ));
                }
            }
            if replacements.is_empty() {
                return Ok(Value::string(line_str));
            }
            let chars: Vec<char> = line_str.chars().collect();
            let mut last_end = 0usize;
            let mut out = String::new();
            for (start_col, end_col, name) in replacements {
                let s = start_col.min(chars.len());
                let e = end_col.min(chars.len());
                if s >= last_end {
                    out.extend(&chars[last_end..s]);
                    out.push_str(&format!("__pdb_convenience_variables[\"{name}\"]"));
                    last_end = e;
                }
            }
            if last_end <= chars.len() {
                out.extend(&chars[last_end..]);
            }
            Ok(Value::string(out))
        }

        fn precmd(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyStr<'_>,
        ) -> Result<Value> {
            let mut s = line.0.to_string();
            if s.trim().is_empty() {
                return Ok(Value::string(s));
            }
            let aliases = _interp.get_attr(self_val.0, "aliases")?;
            let mut guard = 0usize;
            while guard < 64 {
                guard += 1;
                let parts: Vec<&str> = s.split_whitespace().collect();
                if parts.is_empty() {
                    break;
                }
                let first = parts[0];
                let has = call_method(
                    _interp,
                    &aliases,
                    "__contains__",
                    &[Value::string(first)],
                )?;
                if !_interp.truthy_value(&has)? {
                    break;
                }
                let tmpl_val = _interp.eval_index(&aliases, Value::string(first))?;
                let mut expanded = _interp.render_value_as_str(&tmpl_val)?;
                for (i, arg) in parts[1..].iter().enumerate() {
                    expanded = expanded.replace(&format!("%{}", i + 1), arg);
                }
                expanded = expanded.replace("%*", &parts[1..].join(" "));
                s = expanded;
            }
            let first_word = s.split_whitespace().next().unwrap_or("");
            if first_word != "alias"
                && let Some(marker) = s.find(";;")
            {
                let next_cmd = s[marker + 2..].trim_start().to_string();
                let cmdqueue = _interp.get_attr(self_val.0, "cmdqueue")?;
                call_method(
                    _interp,
                    &cmdqueue,
                    "insert",
                    &[Value::int(0), Value::string(next_cmd)],
                )?;
                s = s[..marker].trim_end().to_string();
            }
            call_method(
                _interp,
                self_val.0,
                "_replace_convenience_variables",
                &[Value::string(s)],
            )
        }

        fn onecmd(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyStr<'_>,
        ) -> Result<Value> {
            let line_str: &str = line.0.as_ref();
            let defining = _interp.get_attr(self_val.0, "commands_defining")?;
            if !_interp.truthy_value(&defining)? {
                let cmd_mod = _interp.load_module("cmd")?;
                let cmd_cls = _interp.get_attr(&cmd_mod, "Cmd")?;
                let cmd_onecmd = _interp.get_attr(&cmd_cls, "onecmd")?;
                return call_pos(
                    _interp,
                    cmd_onecmd,
                    &[self_val.0.clone(), Value::string(line_str)],
                );
            }
            call_method(
                _interp,
                self_val.0,
                "handle_command_def",
                &[Value::string(line_str)],
            )
        }

        fn handle_command_def(
            #[positional_only] self_val: PyValueRef<'_>,
            line: PyStr<'_>,
        ) -> Result<Value> {
            let parsed = call_method(
                _interp,
                self_val.0,
                "parseline",
                &[Value::string(line.0.as_ref())],
            )?;
            let parts = _interp.collect_iterable(&parsed)?;
            let cmd_val = parts.first().cloned().unwrap_or_else(Value::none);
            let arg_val = parts.get(1).cloned().unwrap_or_else(Value::none);
            if !_interp.truthy_value(&cmd_val)? {
                return Ok(Value::bool_(false));
            }
            let cmd_str = _interp.render_value_as_str(&cmd_val)?;
            let bnum = _interp.get_attr(self_val.0, "commands_bnum")?;
            if cmd_str == "silent" {
                let silent_map = _interp.get_attr(self_val.0, "commands_silent")?;
                call_method(
                    _interp,
                    &silent_map,
                    "__setitem__",
                    &[bnum, Value::bool_(true)],
                )?;
                return Ok(Value::bool_(false));
            }
            if cmd_str == "end" {
                return Ok(Value::bool_(true));
            }
            let commands = _interp.get_attr(self_val.0, "commands")?;
            let cmdlist = _interp.eval_index(&commands, bnum.clone())?;
            let entry = if _interp.truthy_value(&arg_val)? {
                let arg_str = _interp.render_value_as_str(&arg_val)?;
                format!("{cmd_str} {arg_str}")
            } else {
                cmd_str.clone()
            };
            call_method(_interp, &cmdlist, "append", &[Value::string(entry)])?;
            let func = match _interp.get_attr(self_val.0, &format!("do_{cmd_str}")) {
                Ok(f) => f,
                Err(e) if is_exc_type(_interp, &e, "AttributeError") => {
                    _interp.get_attr(self_val.0, "default")?
                }
                Err(e) => return Err(e),
            };
            let func_name = _interp.get_attr(&func, "__name__")?;
            let resuming = _interp.get_attr(self_val.0, "commands_resuming")?;
            let is_resuming = call_method(_interp, &resuming, "__contains__", &[func_name])?;
            if _interp.truthy_value(&is_resuming)? {
                let doprompt_map = _interp.get_attr(self_val.0, "commands_doprompt")?;
                call_method(
                    _interp,
                    &doprompt_map,
                    "__setitem__",
                    &[bnum, Value::bool_(false)],
                )?;
                return Ok(Value::bool_(true));
            }
            Ok(Value::bool_(false))
        }

        fn message(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
        ) -> Result<Value> {
            let stdout = _interp.get_attr(self_val.0, "stdout")?;
            let text = _interp.render_value_as_str(&msg.0)?;
            call_method(_interp, &stdout, "write", &[Value::string(format!("{text}\n"))])?;
            Ok(Value::none())
        }

        fn error(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
        ) -> Result<Value> {
            let stdout = _interp.get_attr(self_val.0, "stdout")?;
            let text = _interp.render_value_as_str(&msg.0)?;
            call_method(
                _interp,
                &stdout,
                "write",
                &[Value::string(format!("*** {text}\n"))],
            )?;
            Ok(Value::none())
        }

        fn set_convenience_variable(
            #[positional_only] _self_val: PyValueRef<'_>,
            frame: PyValue,
            name: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            let f_globals = _interp.get_attr(&frame.0, "f_globals")?;
            let key = Value::string("__pdb_convenience_variables");
            let has = call_method(_interp, &f_globals, "__contains__", std::slice::from_ref(&key))?;
            let cv = if _interp.truthy_value(&has)? {
                _interp.eval_index(&f_globals, key)?
            } else {
                let d = Value::dict(PyDict::default());
                call_method(_interp, &f_globals, "__setitem__", &[key, d.clone()])?;
                d
            };
            call_method(_interp, &cv, "__setitem__", &[name.0, value.0])?;
            Ok(Value::none())
        }

        fn defaultFile(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let code = _interp.get_attr(&curframe, "f_code")?;
            let fname = _interp.get_attr(&code, "co_filename")?;
            if fname.as_str() == Some("<string>") {
                let mainpy = _interp.get_attr(self_val.0, "mainpyfile")?;
                if _interp.truthy_value(&mainpy)? {
                    return Ok(mainpy);
                }
            }
            Ok(fname)
        }

        fn lineinfo(
            #[positional_only] self_val: PyValueRef<'_>,
            identifier: PyStr<'_>,
        ) -> Result<Value> {
            let failed = || Value::tuple(vec![Value::none(), Value::none(), Value::none()]);
            let idstring: Vec<&str> = identifier.0.split('\'').collect();
            let id = if idstring.len() == 1 {
                idstring[0].trim()
            } else if idstring.len() == 3 {
                idstring[1].trim()
            } else {
                return Ok(failed());
            };
            if id.is_empty() {
                return Ok(failed());
            }
            let mut parts: Vec<&str> = id.split('.').collect();
            if parts.first() == Some(&"self") {
                parts.remove(0);
                if parts.is_empty() {
                    return Ok(failed());
                }
            }
            let df = call_method(_interp, self_val.0, "defaultFile", &[])?;
            let mut fname = _interp.render_value_as_str(&df)?;
            let item = if parts.len() == 1 {
                parts[0]
            } else {
                let f = call_method(_interp, self_val.0, "lookupmodule", &[Value::string(parts[0])])?;
                if _interp.truthy_value(&f)? {
                    fname = _interp.render_value_as_str(&f)?;
                }
                parts[1]
            };
            match find_function_impl(_interp, item, &fname)? {
                Some((n, f, l)) => Ok(Value::tuple(vec![
                    Value::string(n),
                    Value::string(f),
                    Value::int(l),
                ])),
                None => Ok(failed()),
            }
        }

        fn checkline(
            #[positional_only] self_val: PyValueRef<'_>,
            filename: PyStr<'_>,
            lineno: PyValue,
        ) -> Result<Value> {
            let line_num = lineno.0.as_int().unwrap_or(0);
            let globs = match _interp.get_attr(self_val.0, "curframe") {
                Ok(f) if !f.is_none() => _interp.get_attr(&f, "f_globals")?,
                _ => Value::none(),
            };
            let lc = _interp.load_module("linecache")?;
            let getline = _interp.get_attr(&lc, "getline")?;
            let line_val = call_pos(
                _interp,
                getline,
                &[Value::string(filename.0), Value::int(line_num), globs],
            )?;
            let line_str = line_val.as_str().unwrap_or("");
            if line_str.is_empty() {
                pdb_message(_interp, self_val.0, "End of file")?;
                return Ok(Value::int(0));
            }
            let trimmed = line_str.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('#')
                || trimmed.starts_with("\"\"\"")
                || trimmed.starts_with("'''")
            {
                pdb_error(_interp, self_val.0, "Blank or comment")?;
                return Ok(Value::int(0));
            }
            Ok(Value::int(line_num))
        }

        fn lookupmodule(
            #[positional_only] self_val: PyValueRef<'_>,
            filename: PyStr<'_>,
        ) -> Result<Value> {
            let fname_ref: &str = filename.0.as_ref();
            let os_path = _interp.load_module("os.path")?;
            let isabs = _interp.get_attr(&os_path, "isabs")?;
            let exists = _interp.get_attr(&os_path, "exists")?;
            let join_fn = _interp.get_attr(&os_path, "join")?;
            let splitext = _interp.get_attr(&os_path, "splitext")?;

            let fval = Value::string(fname_ref);
            let is_abs_v = call_pos(_interp, isabs.clone(), std::slice::from_ref(&fval))?;
            let is_abs = _interp.truthy_value(&is_abs_v)?;
            if is_abs {
                let ex_v = call_pos(_interp, exists.clone(), std::slice::from_ref(&fval))?;
                if _interp.truthy_value(&ex_v)? {
                    return Ok(fval);
                }
            }

            let sys_mod = _interp.load_module("sys")?;
            let sys_path = _interp.get_attr(&sys_mod, "path")?;
            let path_items = _interp.collect_iterable(&sys_path)?;
            if let Some(p0) = path_items.first() {
                let candidate = call_pos(_interp, join_fn.clone(), &[p0.clone(), fval.clone()])?;
                let ex_c = call_pos(_interp, exists.clone(), std::slice::from_ref(&candidate))?;
                if _interp.truthy_value(&ex_c)? {
                    let mainpy = _interp.get_attr(self_val.0, "mainpyfile")?;
                    let canon = call_method(
                        _interp,
                        self_val.0,
                        "canonic",
                        std::slice::from_ref(&candidate),
                    )?;
                    if mainpy.as_str() == canon.as_str() {
                        return Ok(candidate);
                    }
                }
            }

            let se = call_pos(_interp, splitext, std::slice::from_ref(&fval))?;
            let se_parts = _interp.collect_iterable(&se)?;
            let ext = se_parts.get(1).and_then(|v| v.as_str()).unwrap_or("");
            let fname_py = if ext.is_empty() {
                format!("{fname_ref}.py")
            } else {
                fname_ref.to_string()
            };
            let fname_py_val = Value::string(&fname_py);
            let is_abs2 = call_pos(_interp, isabs, std::slice::from_ref(&fname_py_val))?;
            if _interp.truthy_value(&is_abs2)? {
                return Ok(fname_py_val);
            }
            for dirname in path_items {
                let fullname = call_pos(_interp, join_fn.clone(), &[dirname, fname_py_val.clone()])?;
                let ex_full = call_pos(_interp, exists.clone(), std::slice::from_ref(&fullname))?;
                if _interp.truthy_value(&ex_full)? {
                    return Ok(fullname);
                }
            }
            Ok(Value::none())
        }

        // ── Tab Completion Helpers ───────────────────────────────────────────

        fn _complete_location(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyStr<'_>,
            line: PyStr<'_>,
            begidx: PyValue,
            endidx: PyValue,
        ) -> Result<Value> {
            let trimmed = line.0.trim();
            if trimmed.ends_with(':') || trimmed.ends_with(',') {
                return Ok(Value::list(Vec::new()));
            }
            let mut ret: Vec<Value> = match call_method(
                _interp,
                self_val.0,
                "_complete_expression",
                &[
                    Value::string(text.0.as_ref()),
                    Value::string(line.0.as_ref()),
                    begidx.0,
                    endidx.0,
                ],
            ) {
                Ok(val) => _interp.collect_iterable(&val)?,
                Err(e) if is_exc_type(_interp, &e, "Exception") => Vec::new(),
                Err(e) => return Err(e),
            };

            let glob_mod = _interp.load_module("glob")?;
            let escape_fn = _interp.get_attr(&glob_mod, "escape")?;
            let glob_fn = _interp.get_attr(&glob_mod, "glob")?;
            let escaped = call_pos(_interp, escape_fn, &[Value::string(text.0.as_ref())])?;
            let escaped_str = _interp.render_value_as_str(&escaped)?;
            let globs_val = call_pos(_interp, glob_fn, &[Value::string(format!("{escaped_str}*"))])?;
            let globs = _interp.collect_iterable(&globs_val)?;

            let os_path = _interp.load_module("os.path")?;
            let isdir = _interp.get_attr(&os_path, "isdir")?;
            let isfile = _interp.get_attr(&os_path, "isfile")?;
            for fn_val in globs {
                let d = call_pos(_interp, isdir.clone(), std::slice::from_ref(&fn_val))?;
                if _interp.truthy_value(&d)? {
                    let s = _interp.render_value_as_str(&fn_val)?;
                    ret.push(Value::string(format!("{s}/")));
                } else {
                    let f = call_pos(_interp, isfile.clone(), std::slice::from_ref(&fn_val))?;
                    if _interp.truthy_value(&f)? {
                        let s = _interp.render_value_as_str(&fn_val)?;
                        let lower = s.to_lowercase();
                        if lower.ends_with(".py") || lower.ends_with(".pyw") {
                            ret.push(Value::string(format!("{s}:")));
                        }
                    }
                }
            }
            Ok(Value::list(ret))
        }

        fn _complete_bpnumber(
            #[positional_only] _self_val: PyValueRef<'_>,
            text: PyStr<'_>,
            _line: PyValue,
            _begidx: PyValue,
            _endidx: PyValue,
        ) -> Result<Value> {
            let bp_cls = bdb_attr(_interp, "Breakpoint")?;
            let bpbynumber = _interp.get_attr(&bp_cls, "bpbynumber")?;
            let bps = _interp.collect_iterable(&bpbynumber)?;
            let prefix = text.0.as_ref();
            let mut out = Vec::new();
            for (i, bp) in bps.into_iter().enumerate() {
                if !bp.is_none() {
                    let s = i.to_string();
                    if s.starts_with(prefix) {
                        out.push(Value::string(s));
                    }
                }
            }
            Ok(Value::list(out))
        }

        fn _complete_expression(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyStr<'_>,
            _line: PyValue,
            _begidx: PyValue,
            _endidx: PyValue,
        ) -> Result<Value> {
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            if !_interp.truthy_value(&curframe)? {
                return Ok(Value::list(Vec::new()));
            }
            let f_globals = _interp.get_attr(&curframe, "f_globals")?;
            let f_locals = _interp.get_attr(self_val.0, "curframe_locals")?;
            let ns = Value::dict(PyDict::default());
            call_method(_interp, &ns, "update", &[f_globals])?;
            call_method(_interp, &ns, "update", &[f_locals])?;

            let text_str: &str = text.0.as_ref();
            if text_str.contains('.') {
                let dotted: Vec<&str> = text_str.split('.').collect();
                let mut obj = match _interp.eval_index(&ns, Value::string(dotted[0])) {
                    Ok(v) => v,
                    Err(e) if is_exc_type(_interp, &e, "KeyError") => {
                        return Ok(Value::list(Vec::new()));
                    }
                    Err(e) => return Err(e),
                };
                for &part in &dotted[1..dotted.len() - 1] {
                    match _interp.get_attr(&obj, part) {
                        Ok(next) => obj = next,
                        Err(e) if is_exc_type(_interp, &e, "AttributeError") => {
                            return Ok(Value::list(Vec::new()));
                        }
                        Err(e) => return Err(e),
                    }
                }
                let prefix = format!("{}.", dotted[..dotted.len() - 1].join("."));
                let tail = dotted[dotted.len() - 1];
                let dir_val = call_pos(_interp, Value::builtin_function("dir"), &[obj])?;
                let names = _interp.collect_iterable(&dir_val)?;
                let mut out = Vec::new();
                for n in names {
                    if let Some(s) = n.as_str()
                        && s.starts_with(tail)
                    {
                        out.push(Value::string(format!("{prefix}{s}")));
                    }
                }
                Ok(Value::list(out))
            } else {
                let keys_val = call_method(_interp, &ns, "keys", &[])?;
                let keys = _interp.collect_iterable(&keys_val)?;
                let mut out = Vec::new();
                for k in keys {
                    if let Some(s) = k.as_str() {
                        if s.starts_with(text_str) {
                            out.push(k);
                        }
                    } else {
                        let ok =
                            call_method(_interp, &k, "startswith", &[Value::string(text_str)])?;
                        if _interp.truthy_value(&ok)? {
                            out.push(k);
                        }
                    }
                }
                Ok(Value::list(out))
            }
        }

        // ── Debugger Commands ────────────────────────────────────────────────

        fn do_commands(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let arg_str: &str = arg.0.as_ref();
            let bnum_val = if arg_str.is_empty() {
                let bp_cls = bdb_attr(_interp, "Breakpoint")?;
                let bpbynumber = _interp.get_attr(&bp_cls, "bpbynumber")?;
                let len = _interp.collect_iterable(&bpbynumber)?.len() as i64;
                Value::int(len - 1)
            } else {
                let int_cls = crate::interpreter::primitive_class_by_name("int")
                    .map(Value::py_class)
                    .unwrap_or_else(|| Value::builtin_function("int"));
                match call_pos(_interp, int_cls, &[Value::string(arg_str)]) {
                    Ok(v) => v,
                    Err(_) => {
                        pdb_error(
                            _interp,
                            self_val.0,
                            "Usage: commands [bnum]\n        ...\n        end",
                        )?;
                        return Ok(Value::none());
                    }
                }
            };
            match call_method(
                _interp,
                self_val.0,
                "get_bpbynumber",
                std::slice::from_ref(&bnum_val),
            ) {
                Ok(_) => {}
                Err(e) if is_exc_type(_interp, &e, "ValueError") => {
                    let exc = _interp.materialize_pyerror(e)?;
                    let err_str = _interp.render_value_as_str(&exc)?;
                    pdb_error(
                        _interp,
                        self_val.0,
                        &format!("cannot set commands: {err_str}"),
                    )?;
                    return Ok(Value::none());
                }
                Err(e) => return Err(e),
            }

            _interp.assign_attr(self_val.0.clone(), "commands_bnum", bnum_val.clone())?;
            let commands = _interp.get_attr(self_val.0, "commands")?;
            let commands_doprompt = _interp.get_attr(self_val.0, "commands_doprompt")?;
            let commands_silent = _interp.get_attr(self_val.0, "commands_silent")?;
            let has_old = call_method(
                _interp,
                &commands,
                "__contains__",
                std::slice::from_ref(&bnum_val),
            )?;
            let old_command_defs = if _interp.truthy_value(&has_old)? {
                Some((
                    _interp.eval_index(&commands, bnum_val.clone())?,
                    _interp.eval_index(&commands_doprompt, bnum_val.clone())?,
                    _interp.eval_index(&commands_silent, bnum_val.clone())?,
                ))
            } else {
                None
            };

            call_method(
                _interp,
                &commands,
                "__setitem__",
                &[bnum_val.clone(), Value::list(Vec::new())],
            )?;
            call_method(
                _interp,
                &commands_doprompt,
                "__setitem__",
                &[bnum_val.clone(), Value::bool_(true)],
            )?;
            call_method(
                _interp,
                &commands_silent,
                "__setitem__",
                &[bnum_val.clone(), Value::bool_(false)],
            )?;

            let prompt_back = _interp.get_attr(self_val.0, "prompt")?;
            _interp.assign_attr(self_val.0.clone(), "prompt", Value::string("(com) "))?;
            _interp.assign_attr(self_val.0.clone(), "commands_defining", Value::bool_(true))?;

            let loop_res = call_method(_interp, self_val.0, "cmdloop", &[]);
            let outcome = match loop_res {
                Ok(_) => Ok(Value::none()),
                Err(e) if is_exc_type(_interp, &e, "KeyboardInterrupt") => {
                    let commands = _interp.get_attr(self_val.0, "commands")?;
                    let commands_doprompt = _interp.get_attr(self_val.0, "commands_doprompt")?;
                    let commands_silent = _interp.get_attr(self_val.0, "commands_silent")?;
                    if let Some((old_cmds, old_doprompt, old_silent)) = old_command_defs {
                        call_method(
                            _interp,
                            &commands,
                            "__setitem__",
                            &[bnum_val.clone(), old_cmds],
                        )?;
                        call_method(
                            _interp,
                            &commands_doprompt,
                            "__setitem__",
                            &[bnum_val.clone(), old_doprompt],
                        )?;
                        call_method(
                            _interp,
                            &commands_silent,
                            "__setitem__",
                            &[bnum_val, old_silent],
                        )?;
                    } else {
                        let _ = call_method(
                            _interp,
                            &commands,
                            "__delitem__",
                            std::slice::from_ref(&bnum_val),
                        );
                        let _ = call_method(
                            _interp,
                            &commands_doprompt,
                            "__delitem__",
                            std::slice::from_ref(&bnum_val),
                        );
                        let _ = call_method(_interp, &commands_silent, "__delitem__", &[bnum_val]);
                    }
                    pdb_error(
                        _interp,
                        self_val.0,
                        "command definition aborted, old commands restored",
                    )?;
                    Ok(Value::none())
                }
                Err(e) => Err(e),
            };
            let _ = _interp.assign_attr(
                self_val.0.clone(),
                "commands_defining",
                Value::bool_(false),
            );
            let _ = _interp.assign_attr(self_val.0.clone(), "prompt", prompt_back);
            outcome
        }

        fn do_break(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
            #[default(OptionalArg::Omitted)] temporary: OptValueRef<'_>,
        ) -> Result<Value> {
            let is_temp = match temporary.as_value() {
                Some(v) => _interp.truthy_value(v)?,
                None => false,
            };
            do_break_impl(_interp, self_val.0, arg.0.as_ref(), is_temp)
        }

        fn do_tbreak(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            do_break_impl(_interp, self_val.0, arg.0.as_ref(), true)
        }

        fn do_enable(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            for tok in arg.0.split_whitespace() {
                match call_method(_interp, self_val.0, "get_bpbynumber", &[Value::string(tok)]) {
                    Ok(bp) => {
                        call_method(_interp, &bp, "enable", &[])?;
                        let s = _interp.render_value_as_str(&bp)?;
                        pdb_message(_interp, self_val.0, &format!("Enabled {s}"))?;
                    }
                    Err(e) => {
                        let msg = format_pyerror(_interp, &e);
                        let stripped = msg.strip_prefix("ValueError: ").unwrap_or(&msg);
                        pdb_error(_interp, self_val.0, stripped)?;
                    }
                }
            }
            Ok(Value::none())
        }

        fn do_disable(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            for tok in arg.0.split_whitespace() {
                match call_method(_interp, self_val.0, "get_bpbynumber", &[Value::string(tok)]) {
                    Ok(bp) => {
                        call_method(_interp, &bp, "disable", &[])?;
                        let s = _interp.render_value_as_str(&bp)?;
                        pdb_message(_interp, self_val.0, &format!("Disabled {s}"))?;
                    }
                    Err(e) => {
                        let msg = format_pyerror(_interp, &e);
                        let stripped = msg.strip_prefix("ValueError: ").unwrap_or(&msg);
                        pdb_error(_interp, self_val.0, stripped)?;
                    }
                }
            }
            Ok(Value::none())
        }

        fn do_condition(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let (bp_tok, cond) = match arg.0.split_once(' ') {
                Some((a, b)) => {
                    if let Some(err) = compile_error_message(_interp, b) {
                        pdb_error(_interp, self_val.0, &format!("Invalid condition {b}: {err}"))?;
                        return Ok(Value::none());
                    }
                    (a.trim(), Some(b))
                }
                None => (arg.0.trim(), None),
            };
            match call_method(_interp, self_val.0, "get_bpbynumber", &[Value::string(bp_tok)]) {
                Ok(bp) => {
                    let cond_val = cond.map(Value::string).unwrap_or_else(Value::none);
                    _interp.assign_attr(bp.clone(), "cond", cond_val)?;
                    let num = _interp.get_attr(&bp, "number")?.as_int().unwrap_or(0);
                    if cond.is_none() || cond == Some("") {
                        pdb_message(
                            _interp,
                            self_val.0,
                            &format!("Breakpoint {num} is now unconditional."),
                        )?;
                    } else {
                        pdb_message(
                            _interp,
                            self_val.0,
                            &format!("New condition set for breakpoint {num}."),
                        )?;
                    }
                }
                Err(e) => {
                    let msg = format_pyerror(_interp, &e);
                    let stripped = msg.strip_prefix("ValueError: ").unwrap_or(&msg);
                    pdb_error(_interp, self_val.0, stripped)?;
                }
            }
            Ok(Value::none())
        }

        fn do_ignore(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let parts: Vec<&str> = arg.0.split_whitespace().collect();
            if parts.is_empty() {
                pdb_error(_interp, self_val.0, "Breakpoint number expected")?;
                return Ok(Value::none());
            }
            let count = parts
                .get(1)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            match call_method(
                _interp,
                self_val.0,
                "get_bpbynumber",
                &[Value::string(parts[0])],
            ) {
                Ok(bp) => {
                    _interp.assign_attr(bp.clone(), "ignore", Value::int(count))?;
                    let num = _interp.get_attr(&bp, "number")?.as_int().unwrap_or(0);
                    if count > 0 {
                        let countstr = if count > 1 {
                            format!("{count} crossings")
                        } else {
                            "1 crossing".to_string()
                        };
                        pdb_message(
                            _interp,
                            self_val.0,
                            &format!("Will ignore next {countstr} of breakpoint {num}."),
                        )?;
                    } else {
                        pdb_message(
                            _interp,
                            self_val.0,
                            &format!("Will stop next time breakpoint {num} is reached."),
                        )?;
                    }
                }
                Err(e) => {
                    let msg = format_pyerror(_interp, &e);
                    let stripped = msg.strip_prefix("ValueError: ").unwrap_or(&msg);
                    pdb_error(_interp, self_val.0, stripped)?;
                }
            }
            Ok(Value::none())
        }

        fn do_clear(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            if arg.0.is_empty() {
                let use_raw = _interp
                    .get_attr(self_val.0, "use_rawinput")
                    .and_then(|v| _interp.truthy_value(&v))
                    .unwrap_or(false);
                let reply = if use_raw {
                    call_pos(
                        _interp,
                        Value::builtin_function("input"),
                        &[Value::string("Clear all breaks? ")],
                    )
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "no".to_string())
                } else {
                    let stdout = _interp.get_attr(self_val.0, "stdout")?;
                    let _ = call_method(
                        _interp,
                        &stdout,
                        "write",
                        &[Value::string("Clear all breaks? ")],
                    );
                    let stdin = _interp.get_attr(self_val.0, "stdin")?;
                    call_method(_interp, &stdin, "readline", &[])
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_else(|| "no".to_string())
                };
                let r = reply.trim().to_ascii_lowercase();
                if r == "y" || r == "yes" {
                    let bp_cls = bdb_attr(_interp, "Breakpoint")?;
                    let bpbynumber = _interp.get_attr(&bp_cls, "bpbynumber")?;
                    let bplist: Vec<Value> = _interp
                        .collect_iterable(&bpbynumber)?
                        .into_iter()
                        .filter(|v| !v.is_none())
                        .collect();
                    call_method(_interp, self_val.0, "clear_all_breaks", &[])?;
                    for bp in bplist {
                        let s = _interp.render_value_as_str(&bp)?;
                        pdb_message(_interp, self_val.0, &format!("Deleted {s}"))?;
                    }
                }
                return Ok(Value::none());
            }
            if let Some(colon) = arg.0.rfind(':') {
                let filename = &arg.0[..colon];
                let line_part = &arg.0[colon + 1..];
                match line_part.trim().parse::<i64>() {
                    Err(_) => {
                        pdb_error(_interp, self_val.0, &format!("Invalid line number ({line_part})"))?;
                    }
                    Ok(lineno) => {
                        let bps_val = call_method(
                            _interp,
                            self_val.0,
                            "get_breaks",
                            &[Value::string(filename), Value::int(lineno)],
                        )?;
                        let bps = _interp.collect_iterable(&bps_val)?;
                        let err = call_method(
                            _interp,
                            self_val.0,
                            "clear_break",
                            &[Value::string(filename), Value::int(lineno)],
                        )?;
                        if _interp.truthy_value(&err)? {
                            let es = _interp.render_value_as_str(&err)?;
                            pdb_error(_interp, self_val.0, &es)?;
                        } else {
                            for bp in bps {
                                let s = _interp.render_value_as_str(&bp)?;
                                pdb_message(_interp, self_val.0, &format!("Deleted {s}"))?;
                            }
                        }
                    }
                }
                return Ok(Value::none());
            }
            for tok in arg.0.split_whitespace() {
                match call_method(_interp, self_val.0, "get_bpbynumber", &[Value::string(tok)]) {
                    Ok(bp) => {
                        call_method(_interp, self_val.0, "clear_bpbynumber", &[Value::string(tok)])?;
                        let s = _interp.render_value_as_str(&bp)?;
                        pdb_message(_interp, self_val.0, &format!("Deleted {s}"))?;
                    }
                    Err(e) => {
                        let msg = format_pyerror(_interp, &e);
                        let stripped = msg.strip_prefix("ValueError: ").unwrap_or(&msg);
                        pdb_error(_interp, self_val.0, stripped)?;
                    }
                }
            }
            Ok(Value::none())
        }

        fn do_where(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "print_stack_trace", &[])?;
            Ok(Value::none())
        }

        fn _select_frame(
            #[positional_only] self_val: PyValueRef<'_>,
            number: PyValue,
        ) -> Result<Value> {
            let stack = _interp.get_attr(self_val.0, "stack")?;
            _interp.assign_attr(self_val.0.clone(), "curindex", number.0.clone())?;
            let entry = _interp.eval_index(&stack, number.0)?;
            let frame = _interp.eval_index(&entry, Value::int(0))?;
            _interp.assign_attr(self_val.0.clone(), "curframe", frame.clone())?;
            let f_locals = _interp.get_attr(&frame, "f_locals")?;
            _interp.assign_attr(self_val.0.clone(), "curframe_locals", f_locals)?;
            call_method(
                _interp,
                self_val.0,
                "set_convenience_variable",
                &[frame.clone(), Value::string("_frame"), frame],
            )?;
            call_method(_interp, self_val.0, "print_stack_entry", &[entry])?;
            _interp.assign_attr(self_val.0.clone(), "lineno", Value::none())?;
            Ok(Value::none())
        }

        fn do_up(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let curindex = _interp
                .get_attr(self_val.0, "curindex")?
                .as_int()
                .unwrap_or(0);
            if curindex == 0 {
                pdb_error(_interp, self_val.0, "Oldest frame")?;
                return Ok(Value::none());
            }
            let count = if arg.0.trim().is_empty() {
                1i64
            } else {
                match arg.0.trim().parse::<i64>() {
                    Ok(n) => n,
                    Err(_) => {
                        pdb_error(_interp, self_val.0, &format!("Invalid frame count ({})", arg.0))?;
                        return Ok(Value::none());
                    }
                }
            };
            let newframe = if count < 0 { 0 } else { (curindex - count).max(0) };
            call_method(_interp, self_val.0, "_select_frame", &[Value::int(newframe)])?;
            Ok(Value::none())
        }

        fn do_down(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let curindex = _interp
                .get_attr(self_val.0, "curindex")?
                .as_int()
                .unwrap_or(0);
            let stack = _interp.get_attr(self_val.0, "stack")?;
            let stack_len = _interp.collect_iterable(&stack)?.len() as i64;
            if curindex + 1 >= stack_len {
                pdb_error(_interp, self_val.0, "Newest frame")?;
                return Ok(Value::none());
            }
            let count = if arg.0.trim().is_empty() {
                1i64
            } else {
                match arg.0.trim().parse::<i64>() {
                    Ok(n) => n,
                    Err(_) => {
                        pdb_error(_interp, self_val.0, &format!("Invalid frame count ({})", arg.0))?;
                        return Ok(Value::none());
                    }
                }
            };
            let newframe = if count < 0 {
                stack_len - 1
            } else {
                (curindex + count).min(stack_len - 1)
            };
            call_method(_interp, self_val.0, "_select_frame", &[Value::int(newframe)])?;
            Ok(Value::none())
        }

        fn do_until(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let lineno = if !arg.0.trim().is_empty() {
                let n = match arg.0.trim().parse::<i64>() {
                    Ok(n) => n,
                    Err(_) => {
                        let r = render_value_repr(_interp, &Value::string(arg.0))?;
                        pdb_error(_interp, self_val.0, &format!("Error in argument: {r}"))?;
                        return Ok(Value::none());
                    }
                };
                let cur_line = _interp
                    .get_attr(&curframe, "f_lineno")?
                    .as_int()
                    .unwrap_or(0);
                if n <= cur_line {
                    pdb_error(
                        _interp,
                        self_val.0,
                        "\"until\" line number is smaller than current line number",
                    )?;
                    return Ok(Value::none());
                }
                Value::int(n)
            } else {
                Value::none()
            };
            call_method(_interp, self_val.0, "set_until", &[curframe, lineno])?;
            Ok(Value::int(1))
        }

        fn do_step(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            call_method(_interp, self_val.0, "set_step", &[])?;
            Ok(Value::int(1))
        }

        fn do_next(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            call_method(_interp, self_val.0, "set_next", &[curframe])?;
            Ok(Value::int(1))
        }

        fn do_return(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            call_method(_interp, self_val.0, "set_return", &[curframe])?;
            Ok(Value::int(1))
        }

        fn do_continue(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            let nosigint = _interp.get_attr(self_val.0, "nosigint")?;
            if !_interp.truthy_value(&nosigint)? {
                let signal_mod = _interp.load_module("signal")?;
                let sigint = _interp.get_attr(&signal_mod, "SIGINT")?;
                let handler = _interp.get_attr(self_val.0, "sigint_handler")?;
                let set_sig = _interp.get_attr(&signal_mod, "signal")?;
                match call_pos(_interp, set_sig, &[sigint, handler]) {
                    Ok(prev) => {
                        let pdb_cls = pdb_attr(_interp, "Pdb")?;
                        _interp.assign_attr(pdb_cls, "_previous_sigint_handler", prev)?;
                    }
                    Err(e) if is_exc_type(_interp, &e, "ValueError") => {}
                    Err(e) => return Err(e),
                }
            }
            call_method(_interp, self_val.0, "set_continue", &[])?;
            Ok(Value::int(1))
        }

        fn do_jump(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let curindex = _interp
                .get_attr(self_val.0, "curindex")?
                .as_int()
                .unwrap_or(0);
            let stack = _interp.get_attr(self_val.0, "stack")?;
            let stack_len = _interp.collect_iterable(&stack)?.len() as i64;
            if curindex + 1 != stack_len {
                pdb_error(_interp, self_val.0, "You can only jump within the bottom frame")?;
                return Ok(Value::none());
            }
            let Ok(target_line) = arg.0.trim().parse::<i64>() else {
                pdb_error(_interp, self_val.0, "The 'jump' command requires a line number")?;
                return Ok(Value::none());
            };
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            match _interp.assign_attr(curframe.clone(), "f_lineno", Value::int(target_line)) {
                Ok(()) => {
                    let new_entry = Value::tuple(vec![curframe, Value::int(target_line)]);
                    call_method(
                        _interp,
                        &stack,
                        "__setitem__",
                        &[Value::int(curindex), new_entry.clone()],
                    )?;
                    call_method(_interp, self_val.0, "print_stack_entry", &[new_entry])?;
                }
                Err(e) => {
                    let msg = format_pyerror(_interp, &e);
                    let stripped = msg.strip_prefix("ValueError: ").unwrap_or(&msg);
                    pdb_error(_interp, self_val.0, &format!("Jump failed: {stripped}"))?;
                }
            }
            Ok(Value::none())
        }

        fn do_debug(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let sys_mod = _interp.load_module("sys")?;
            let settrace = _interp.get_attr(&sys_mod, "settrace")?;
            call_pos(_interp, settrace.clone(), &[Value::none()])?;

            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let globals = _interp.get_attr(&curframe, "f_globals")?;
            let locals = _interp.get_attr(self_val.0, "curframe_locals")?;

            let completekey = _interp.get_attr(self_val.0, "completekey")?;
            let stdin = _interp.get_attr(self_val.0, "stdin")?;
            let stdout = _interp.get_attr(self_val.0, "stdout")?;
            let pdb_cls = pdb_attr(_interp, "Pdb")?;
            let p = call_pos(_interp, pdb_cls, &[completekey, stdin, stdout])?;

            let cur_prompt = _interp.get_attr(self_val.0, "prompt")?;
            let cur_prompt_str = _interp.render_value_as_str(&cur_prompt)?;
            let new_prompt = format!("({}) ", cur_prompt_str.trim());
            _interp.assign_attr(p.clone(), "prompt", Value::string(new_prompt))?;

            pdb_message(_interp, self_val.0, "ENTERING RECURSIVE DEBUGGER")?;
            let call_tracing = _interp.get_attr(&sys_mod, "call_tracing")?;
            let p_run = _interp.get_attr(&p, "run")?;
            let run_args = Value::tuple(vec![Value::string(arg.0.as_ref()), globals, locals]);
            if let Err(e) = call_pos(_interp, call_tracing, &[p_run, run_args]) {
                if is_exc_type(_interp, &e, "Exception") {
                    let exc = _interp.materialize_pyerror(e)?;
                    let prev_exc = _interp.active_exception.replace(exc);
                    let err_res = call_method(_interp, self_val.0, "_error_exc", &[]);
                    _interp.active_exception = prev_exc;
                    err_res?;
                } else {
                    return Err(e);
                }
            }
            pdb_message(_interp, self_val.0, "LEAVING RECURSIVE DEBUGGER")?;
            let trace_dispatch = _interp.get_attr(self_val.0, "trace_dispatch")?;
            call_pos(_interp, settrace, &[trace_dispatch])?;
            let p_lastcmd = _interp.get_attr(&p, "lastcmd")?;
            _interp.assign_attr(self_val.0.clone(), "lastcmd", p_lastcmd)?;
            Ok(Value::none())
        }

        fn do_run(
            #[positional_only] _self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            if !arg.0.trim().is_empty() {
                let shlex_mod = _interp.load_module("shlex")?;
                let split_fn = _interp.get_attr(&shlex_mod, "split")?;
                let new_args = call_pos(_interp, split_fn, &[Value::string(arg.0)])?;
                let sys_mod = _interp.load_module("sys")?;
                let argv = _interp.get_attr(&sys_mod, "argv")?;
                let argv_items = _interp.collect_iterable(&argv)?;
                let mut combined = Vec::new();
                if let Some(a0) = argv_items.first() {
                    combined.push(a0.clone());
                }
                combined.extend(_interp.collect_iterable(&new_args)?);
                _interp.assign_attr(sys_mod, "argv", Value::list(combined))?;
            }
            let restart_cls = pdb_attr(_interp, "Restart")?;
            let exc = call_pos(_interp, restart_cls, &[])?;
            Err(PyError::raised(exc))
        }

        fn do_quit(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(
                self_val.0.clone(),
                "_user_requested_quit",
                Value::bool_(true),
            )?;
            call_method(_interp, self_val.0, "set_quit", &[])?;
            Ok(Value::int(1))
        }

        fn do_EOF(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            pdb_message(_interp, self_val.0, "")?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_user_requested_quit",
                Value::bool_(true),
            )?;
            call_method(_interp, self_val.0, "set_quit", &[])?;
            Ok(Value::int(1))
        }

        fn do_args(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let co = _interp.get_attr(&curframe, "f_code")?;
            let locals = _interp.get_attr(self_val.0, "curframe_locals")?;
            let argcount = _interp.get_attr(&co, "co_argcount")?.as_int().unwrap_or(0);
            let kwonly = _interp
                .get_attr(&co, "co_kwonlyargcount")
                .ok()
                .and_then(|v| v.as_int())
                .unwrap_or(0);
            let flags = _interp.get_attr(&co, "co_flags")?.as_int().unwrap_or(0);
            let mut n = (argcount + kwonly).max(0) as usize;
            if flags & CO_VARARGS != 0 {
                n += 1;
            }
            if flags & CO_VARKEYWORDS != 0 {
                n += 1;
            }
            let varnames_val = _interp.get_attr(&co, "co_varnames")?;
            let varnames = _interp.collect_iterable(&varnames_val)?;
            for name_val in varnames.iter().take(n) {
                let name = name_val.as_str().unwrap_or("");
                let has = call_method(
                    _interp,
                    &locals,
                    "__contains__",
                    std::slice::from_ref(name_val),
                )?;
                if _interp.truthy_value(&has)? {
                    let val = _interp.eval_index(&locals, name_val.clone())?;
                    let r = safe_repr(_interp, &val, name);
                    pdb_message(_interp, self_val.0, &format!("{name} = {r}"))?;
                } else {
                    pdb_message(_interp, self_val.0, &format!("{name} = *** undefined ***"))?;
                }
            }
            Ok(Value::none())
        }

        fn do_retval(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            let locals = _interp.get_attr(self_val.0, "curframe_locals")?;
            let key = Value::string("__return__");
            let has = call_method(_interp, &locals, "__contains__", std::slice::from_ref(&key))?;
            if _interp.truthy_value(&has)? {
                let val = _interp.eval_index(&locals, key)?;
                let r = safe_repr(_interp, &val, "retval");
                pdb_message(_interp, self_val.0, &r)?;
            } else {
                pdb_error(_interp, self_val.0, "Not yet returned!")?;
            }
            Ok(Value::none())
        }

        fn do_p(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            if let Ok(val) = eval_in_curframe(_interp, self_val.0, arg.0.as_ref()) {
                match render_value_repr(_interp, &val) {
                    Ok(s) => pdb_message(_interp, self_val.0, &s)?,
                    Err(e) => {
                        let msg = format_pyerror(_interp, &e);
                        pdb_error(_interp, self_val.0, &msg)?;
                    }
                }
            }
            Ok(Value::none())
        }

        fn do_pp(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            if let Ok(val) = eval_in_curframe(_interp, self_val.0, arg.0.as_ref()) {
                let pprint_mod = _interp.load_module("pprint")?;
                let pformat = _interp.get_attr(&pprint_mod, "pformat")?;
                match call_pos(_interp, pformat, &[val]) {
                    Ok(formatted) => {
                        let s = _interp.render_value_as_str(&formatted)?;
                        pdb_message(_interp, self_val.0, &s)?;
                    }
                    Err(e) => {
                        let msg = format_pyerror(_interp, &e);
                        pdb_error(_interp, self_val.0, &msg)?;
                    }
                }
            }
            Ok(Value::none())
        }

        fn do_list(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "lastcmd", Value::string("list"))?;
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let cur_lineno = _interp
                .get_attr(&curframe, "f_lineno")?
                .as_int()
                .unwrap_or(1);
            let mut last: Option<i64> = None;
            let first: i64;
            if !arg.0.is_empty() && arg.0 != "." {
                if let Some((a, b)) = arg.0.split_once(',') {
                    let Ok(f_num) = a.trim().parse::<i64>() else {
                        let r = render_value_repr(_interp, &Value::string(arg.0))?;
                        pdb_error(_interp, self_val.0, &format!("Error in argument: {r}"))?;
                        return Ok(Value::none());
                    };
                    let Ok(mut l_num) = b.trim().parse::<i64>() else {
                        let r = render_value_repr(_interp, &Value::string(arg.0))?;
                        pdb_error(_interp, self_val.0, &format!("Error in argument: {r}"))?;
                        return Ok(Value::none());
                    };
                    if l_num < f_num {
                        l_num += f_num;
                    }
                    first = f_num;
                    last = Some(l_num);
                } else {
                    let Ok(f_num) = arg.0.trim().parse::<i64>() else {
                        let r = render_value_repr(_interp, &Value::string(arg.0))?;
                        pdb_error(_interp, self_val.0, &format!("Error in argument: {r}"))?;
                        return Ok(Value::none());
                    };
                    first = (f_num - 5).max(1);
                }
            } else {
                let prev_lineno = _interp.get_attr(self_val.0, "lineno")?;
                if prev_lineno.is_none() || arg.0 == "." {
                    first = (cur_lineno - 5).max(1);
                } else {
                    first = prev_lineno.as_int().unwrap_or(0) + 1;
                }
            }
            let last = last.unwrap_or(first + 10);

            let code = _interp.get_attr(&curframe, "f_code")?;
            let mut filename = _interp
                .get_attr(&code, "co_filename")?
                .as_str()
                .unwrap_or("")
                .to_string();
            let f_globals = _interp.get_attr(&curframe, "f_globals")?;
            if filename.starts_with("<frozen")
                && let Ok(tmp) = call_method(_interp, &f_globals, "get", &[Value::string("__file__")])
                && let Some(s) = tmp.as_str()
            {
                filename = s.to_string();
            }
            let breaklist =
                call_method(_interp, self_val.0, "get_file_breaks", &[Value::string(&filename)])?;
            let lc = _interp.load_module("linecache")?;
            let getlines = _interp.get_attr(&lc, "getlines")?;
            let lines_val = call_pos(_interp, getlines, &[Value::string(&filename), f_globals])?;
            let lines = _interp.collect_iterable(&lines_val)?;
            let start_idx = (first.max(1) - 1) as usize;
            let end_idx = (last.max(0) as usize).min(lines.len());
            let slice: Vec<Value> = if start_idx < end_idx {
                lines[start_idx..end_idx].to_vec()
            } else {
                Vec::new()
            };
            call_method(
                _interp,
                self_val.0,
                "_print_lines",
                &[Value::list(slice), Value::int(first), breaklist, curframe],
            )?;
            let new_lineno = last.min(lines.len() as i64);
            _interp.assign_attr(self_val.0.clone(), "lineno", Value::int(new_lineno))?;
            if (lines.len() as i64) < last {
                pdb_message(_interp, self_val.0, "[EOF]")?;
            }
            Ok(Value::none())
        }

        fn do_longlist(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let code = _interp.get_attr(&curframe, "f_code")?;
            let filename = _interp.get_attr(&code, "co_filename")?;
            let breaklist = call_method(_interp, self_val.0, "get_file_breaks", &[filename])?;
            let inspect_mod = _interp.load_module("inspect")?;
            let getsourcelines = _interp.get_attr(&inspect_mod, "getsourcelines")?;
            match call_pos(_interp, getsourcelines, std::slice::from_ref(&curframe)) {
                Ok(pair) => {
                    let items = _interp.collect_iterable(&pair)?;
                    let lines_val = items.first().cloned().unwrap_or_else(|| Value::list(Vec::new()));
                    let lineno = items
                        .get(1)
                        .and_then(|v| v.as_int())
                        .unwrap_or(1)
                        .max(1);
                    call_method(
                        _interp,
                        self_val.0,
                        "_print_lines",
                        &[lines_val, Value::int(lineno), breaklist, curframe],
                    )?;
                }
                Err(e) => {
                    let msg = format_pyerror(_interp, &e);
                    let stripped = msg.strip_prefix("OSError: ").unwrap_or(&msg);
                    pdb_error(_interp, self_val.0, stripped)?;
                }
            }
            Ok(Value::none())
        }

        fn do_source(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let Ok(obj) = eval_in_curframe(_interp, self_val.0, arg.0.as_ref()) else {
                return Ok(Value::none());
            };
            let inspect_mod = _interp.load_module("inspect")?;
            let getsourcelines = _interp.get_attr(&inspect_mod, "getsourcelines")?;
            match call_pos(_interp, getsourcelines, &[obj]) {
                Ok(pair) => {
                    let items = _interp.collect_iterable(&pair)?;
                    let lines_val = items.first().cloned().unwrap_or_else(|| Value::list(Vec::new()));
                    let lineno = items
                        .get(1)
                        .and_then(|v| v.as_int())
                        .unwrap_or(1)
                        .max(1);
                    call_method(
                        _interp,
                        self_val.0,
                        "_print_lines",
                        &[lines_val, Value::int(lineno)],
                    )?;
                }
                Err(e) => {
                    let msg = format_pyerror(_interp, &e);
                    pdb_error(_interp, self_val.0, &msg)?;
                }
            }
            Ok(Value::none())
        }

        fn _print_lines(
            #[positional_only] self_val: PyValueRef<'_>,
            lines: PyValue,
            start: PyValue,
            #[default(OptionalArg::Omitted)] breaks: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] frame: OptValueRef<'_>,
        ) -> Result<Value> {
            let start_num = start.0.as_int().unwrap_or(1);
            let break_items: Vec<i64> = match breaks.as_value() {
                Some(b) => _interp
                    .collect_iterable(b)?
                    .into_iter()
                    .filter_map(|v| v.as_int())
                    .collect(),
                None => Vec::new(),
            };
            let (current_lineno, exc_lineno) = match frame.as_value().filter(|v| !v.is_none()) {
                Some(f) => {
                    let cur = _interp.get_attr(f, "f_lineno")?.as_int().unwrap_or(-1);
                    let tb_map = _interp.get_attr(self_val.0, "tb_lineno")?;
                    let exc = call_method(_interp, &tb_map, "get", &[f.clone(), Value::int(-1)])?
                        .as_int()
                        .unwrap_or(-1);
                    (cur, exc)
                }
                None => (-1, -1),
            };
            let line_list = _interp.collect_iterable(&lines.0)?;
            for (idx, line_val) in line_list.iter().enumerate() {
                let lineno = start_num + idx as i64;
                let mut s = format!("{lineno:>3}");
                if s.len() < 4 {
                    s.push(' ');
                }
                if break_items.contains(&lineno) {
                    s.push('B');
                } else {
                    s.push(' ');
                }
                if lineno == current_lineno {
                    s.push_str("->");
                } else if lineno == exc_lineno {
                    s.push_str(">>");
                }
                let text = line_val.as_str().unwrap_or("").trim_end();
                pdb_message(_interp, self_val.0, &format!("{s}\t{text}"))?;
            }
            Ok(Value::none())
        }

        fn do_whatis(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let Ok(val) = eval_in_curframe(_interp, self_val.0, arg.0.as_ref()) else {
                return Ok(Value::none());
            };
            if let Ok(func) = _interp.get_attr(&val, "__func__")
                && let Ok(code) = _interp.get_attr(&func, "__code__")
                && let Ok(name) = _interp.get_attr(&code, "co_name")
            {
                let ns = _interp.render_value_as_str(&name)?;
                pdb_message(_interp, self_val.0, &format!("Method {ns}"))?;
                return Ok(Value::none());
            }
            if let Ok(code) = _interp.get_attr(&val, "__code__")
                && let Ok(name) = _interp.get_attr(&code, "co_name")
            {
                let ns = _interp.render_value_as_str(&name)?;
                pdb_message(_interp, self_val.0, &format!("Function {ns}"))?;
                return Ok(Value::none());
            }
            let val_cls = value_class(&val);
            let type_cls = Value::py_class(type_class_singleton());
            if values_are_identical(&val_cls, &type_cls) {
                let mod_name = _interp
                    .get_attr(&val, "__module__")
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                let qual_name = _interp
                    .get_attr(&val, "__qualname__")
                    .or_else(|_| _interp.get_attr(&val, "__name__"))
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                pdb_message(_interp, self_val.0, &format!("Class {mod_name}.{qual_name}"))?;
                return Ok(Value::none());
            }
            let type_str = _interp.render_value_as_str(&val_cls)?;
            pdb_message(_interp, self_val.0, &type_str)?;
            Ok(Value::none())
        }

        fn do_display(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let displaying = _interp.get_attr(self_val.0, "displaying")?;
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            if arg.0.is_empty() {
                if _interp.truthy_value(&displaying)? {
                    pdb_message(_interp, self_val.0, "Currently displaying:")?;
                    let cur_map = call_method(
                        _interp,
                        &displaying,
                        "get",
                        &[curframe, Value::dict(PyDict::default())],
                    )?;
                    let items_val = call_method(_interp, &cur_map, "items", &[])?;
                    let items = _interp.collect_iterable(&items_val)?;
                    for pair in items {
                        let kv = _interp.collect_iterable(&pair)?;
                        if kv.len() == 2 {
                            let k = kv[0].as_str().unwrap_or("");
                            let r = safe_repr(_interp, &kv[1], k);
                            pdb_message(_interp, self_val.0, &format!("{k}: {r}"))?;
                        }
                    }
                } else {
                    pdb_message(_interp, self_val.0, "No expression is being displayed")?;
                }
            } else if let Some(err) = compile_error_message(_interp, arg.0.as_ref()) {
                pdb_error(_interp, self_val.0, &format!("Unable to display {}: {err}", arg.0))?;
            } else {
                let val = eval_in_frame_except(_interp, self_val.0, arg.0.as_ref(), None);
                let cur_map = call_method(
                    _interp,
                    &displaying,
                    "setdefault",
                    &[curframe, Value::dict(PyDict::default())],
                )?;
                call_method(
                    _interp,
                    &cur_map,
                    "__setitem__",
                    &[Value::string(arg.0.as_ref()), val.clone()],
                )?;
                let r = safe_repr(_interp, &val, arg.0.as_ref());
                pdb_message(_interp, self_val.0, &format!("display {}: {r}", arg.0))?;
            }
            Ok(Value::none())
        }

        fn do_undisplay(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let arg_ref: &str = arg.0.as_ref();
            let displaying = _interp.get_attr(self_val.0, "displaying")?;
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            if !arg_ref.is_empty() {
                let cur_map = call_method(
                    _interp,
                    &displaying,
                    "get",
                    &[curframe, Value::dict(PyDict::default())],
                )?;
                if call_method(_interp, &cur_map, "__delitem__", &[Value::string(arg_ref)]).is_err() {
                    pdb_error(_interp, self_val.0, &format!("not displaying {arg_ref}"))?;
                }
            } else {
                let _ = call_method(_interp, &displaying, "pop", &[curframe, Value::none()]);
            }
            Ok(Value::none())
        }

        fn complete_undisplay(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyStr<'_>,
            _line: PyValue,
            _begidx: PyValue,
            _endidx: PyValue,
        ) -> Result<Value> {
            let displaying = _interp.get_attr(self_val.0, "displaying")?;
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let cur_map = call_method(
                _interp,
                &displaying,
                "get",
                &[curframe, Value::dict(PyDict::default())],
            )?;
            let keys = _interp.collect_iterable(&cur_map)?;
            let prefix = text.0.as_ref();
            let mut out = Vec::new();
            for k in keys {
                if let Some(s) = k.as_str() {
                    if s.starts_with(prefix) {
                        out.push(k);
                    }
                } else {
                    let ok = call_method(_interp, &k, "startswith", &[Value::string(prefix)])?;
                    if _interp.truthy_value(&ok)? {
                        out.push(k);
                    }
                }
            }
            Ok(Value::list(out))
        }

        fn do_interact(
            #[positional_only] self_val: PyValueRef<'_>,
            _arg: PyStr<'_>,
        ) -> Result<Value> {
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let f_globals = _interp.get_attr(&curframe, "f_globals")?;
            let f_locals = _interp.get_attr(self_val.0, "curframe_locals")?;
            let ns = Value::dict(PyDict::default());
            call_method(_interp, &ns, "update", &[f_globals])?;
            call_method(_interp, &ns, "update", &[f_locals])?;
            let code_mod = _interp.load_module("code")?;
            let interact_fn = _interp.get_attr(&code_mod, "interact")?;
            call_kw(
                _interp,
                interact_fn,
                &[Value::string("*interactive*")],
                &[("local", ns)],
            )?;
            Ok(Value::none())
        }

        fn do_alias(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let aliases = _interp.get_attr(self_val.0, "aliases")?;
            let parts: Vec<&str> = arg.0.split_whitespace().collect();
            if parts.is_empty() {
                let keys_val = call_method(_interp, &aliases, "keys", &[])?;
                let mut keys: Vec<String> = _interp
                    .collect_iterable(&keys_val)?
                    .into_iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                keys.sort();
                for k in keys {
                    let v = _interp.eval_index(&aliases, Value::string(&k))?;
                    let vs = _interp.render_value_as_str(&v)?;
                    pdb_message(_interp, self_val.0, &format!("{k} = {vs}"))?;
                }
            } else if parts.len() == 1 {
                let has = call_method(
                    _interp,
                    &aliases,
                    "__contains__",
                    &[Value::string(parts[0])],
                )?;
                if _interp.truthy_value(&has)? {
                    let v = _interp.eval_index(&aliases, Value::string(parts[0]))?;
                    let vs = _interp.render_value_as_str(&v)?;
                    pdb_message(_interp, self_val.0, &format!("{} = {vs}", parts[0]))?;
                } else {
                    pdb_error(_interp, self_val.0, &format!("Unknown alias '{}'", parts[0]))?;
                }
            } else {
                call_method(
                    _interp,
                    &aliases,
                    "__setitem__",
                    &[Value::string(parts[0]), Value::string(parts[1..].join(" "))],
                )?;
            }
            Ok(Value::none())
        }

        fn do_unalias(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            let parts: Vec<&str> = arg.0.split_whitespace().collect();
            if let Some(first) = parts.first() {
                let aliases = _interp.get_attr(self_val.0, "aliases")?;
                let _ = call_method(_interp, &aliases, "pop", &[Value::string(*first), Value::none()]);
            }
            Ok(Value::none())
        }

        fn complete_unalias(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyStr<'_>,
            _line: PyValue,
            _begidx: PyValue,
            _endidx: PyValue,
        ) -> Result<Value> {
            let aliases = _interp.get_attr(self_val.0, "aliases")?;
            let keys = _interp.collect_iterable(&aliases)?;
            let prefix = text.0.as_ref();
            let mut out = Vec::new();
            for k in keys {
                if let Some(s) = k.as_str() {
                    if s.starts_with(prefix) {
                        out.push(k);
                    }
                } else {
                    let ok = call_method(_interp, &k, "startswith", &[Value::string(prefix)])?;
                    if _interp.truthy_value(&ok)? {
                        out.push(k);
                    }
                }
            }
            Ok(Value::list(out))
        }

        fn print_stack_trace(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let stack = _interp.get_attr(self_val.0, "stack")?;
            let entries = _interp.collect_iterable(&stack)?;
            for entry in entries {
                call_method(_interp, self_val.0, "print_stack_entry", &[entry])?;
            }
            Ok(Value::none())
        }

        fn print_stack_entry(
            #[positional_only] self_val: PyValueRef<'_>,
            frame_lineno: PyValue,
            #[default(OptionalArg::Omitted)] prompt_prefix: OptValueRef<'_>,
        ) -> Result<Value> {
            let prefix_str = match prompt_prefix.as_value() {
                Some(v) => v.clone(),
                None => pdb_attr(_interp, "line_prefix")
                    .unwrap_or_else(|_| Value::string(DEFAULT_LINE_PREFIX)),
            };
            let pair = _interp.collect_iterable(&frame_lineno.0)?;
            let frame = pair.first().cloned().unwrap_or_else(Value::none);
            let curframe = _interp.get_attr(self_val.0, "curframe")?;
            let marker = if values_are_identical(&frame, &curframe) {
                "> "
            } else {
                "  "
            };
            let formatted = call_method(
                _interp,
                self_val.0,
                "format_stack_entry",
                &[frame_lineno.0, prefix_str],
            )?;
            let fs = _interp.render_value_as_str(&formatted)?;
            pdb_message(_interp, self_val.0, &format!("{marker}{fs}"))?;
            Ok(Value::none())
        }

        fn do_help(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            if arg.0.is_empty() {
                let names_val = call_method(_interp, self_val.0, "get_names", &[])?;
                let mut names: Vec<String> = _interp
                    .collect_iterable(&names_val)?
                    .into_iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                names.sort();
                names.dedup();
                let mut cmds_doc: Vec<Value> = Vec::new();
                let mut topics: Vec<String> = Vec::new();
                for n in &names {
                    if let Some(t) = n.strip_prefix("help_") {
                        topics.push(t.to_string());
                    }
                }
                for n in &names {
                    if let Some(c) = n.strip_prefix("do_")
                        && (command_doc(c).is_some() || topics.iter().any(|t| t == c))
                    {
                        cmds_doc.push(Value::string(c));
                        topics.retain(|t| t != c);
                    }
                }
                let doc_leader = _interp
                    .get_attr(self_val.0, "doc_leader")
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
                let doc_header = _interp
                    .get_attr(self_val.0, "doc_header")
                    .unwrap_or_else(|_| Value::string("Documented commands (type help <topic>):"));
                let misc_header = _interp
                    .get_attr(self_val.0, "misc_header")
                    .unwrap_or_else(|_| Value::string("Miscellaneous help topics:"));
                let stdout = _interp.get_attr(self_val.0, "stdout")?;
                call_method(
                    _interp,
                    &stdout,
                    "write",
                    &[Value::string(format!("{doc_leader}\n"))],
                )?;
                call_method(
                    _interp,
                    self_val.0,
                    "print_topics",
                    &[doc_header, Value::list(cmds_doc), Value::int(15), Value::int(80)],
                )?;
                let topic_vals: Vec<Value> = topics.into_iter().map(Value::string).collect();
                call_method(
                    _interp,
                    self_val.0,
                    "print_topics",
                    &[misc_header, Value::list(topic_vals), Value::int(15), Value::int(80)],
                )?;
                return Ok(Value::none());
            }

            if let Ok(topic_fn) = _interp.get_attr(self_val.0, &format!("help_{}", arg.0)) {
                return call_pos(_interp, topic_fn, &[]);
            }
            let prompt = _interp
                .get_attr(self_val.0, "prompt")
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| "(Pdb) ".to_string());
            if let Some(doc) = command_doc(arg.0.as_ref()) {
                let msg = format_help_from_doc(&prompt, doc);
                pdb_message(_interp, self_val.0, &msg)?;
                return Ok(Value::none());
            }
            if let Ok(cmd_fn) = _interp.get_attr(self_val.0, &format!("do_{}", arg.0)) {
                let doc = _interp.get_attr(&cmd_fn, "__doc__").unwrap_or_else(|_| Value::none());
                if let Some(s) = doc.as_str() {
                    let msg = format_help_from_doc(&prompt, s);
                    pdb_message(_interp, self_val.0, &msg)?;
                    return Ok(Value::none());
                }
                let r = render_value_repr(_interp, &Value::string(arg.0))?;
                pdb_error(_interp, self_val.0, &format!("No help for {r}; __doc__ string missing"))?;
                return Ok(Value::none());
            }
            let r = render_value_repr(_interp, &Value::string(arg.0))?;
            pdb_error(_interp, self_val.0, &format!("No help for {r}"))?;
            Ok(Value::none())
        }

        fn help_exec(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            pdb_message(
                _interp,
                self_val.0,
                "(!) statement\n\nExecute the (one-line) statement in the context of the current\nstack frame.",
            )?;
            Ok(Value::none())
        }

        fn help_pdb(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            let help_fn = pdb_attr(_interp, "help")?;
            call_pos(_interp, help_fn, &[])
        }

        fn _run(
            #[positional_only] self_val: PyValueRef<'_>,
            target: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(
                self_val.0.clone(),
                "_wait_for_mainpyfile",
                Value::bool_(true),
            )?;
            _interp.assign_attr(
                self_val.0.clone(),
                "_user_requested_quit",
                Value::bool_(false),
            )?;
            let target_filename = _interp.get_attr(&target.0, "filename")?;
            let canonic_file = call_method(_interp, self_val.0, "canonic", &[target_filename])?;
            _interp.assign_attr(self_val.0.clone(), "mainpyfile", canonic_file)?;

            let main_mod = _interp.load_module("__main__")?;
            let main_dict = _interp.get_attr(&main_mod, "__dict__")?;
            let target_ns = _interp.get_attr(&target.0, "namespace")?;
            call_method(_interp, &main_dict, "clear", &[])?;
            call_method(_interp, &main_dict, "update", &[target_ns])?;

            let target_code = _interp.get_attr(&target.0, "code")?;
            call_method(_interp, self_val.0, "run", &[target_code])
        }

        fn _getval(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
        ) -> Result<Value> {
            eval_in_curframe(_interp, self_val.0, arg.0.as_ref())
        }

        fn _getval_except(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
            #[default(OptionalArg::Omitted)] frame: OptValueRef<'_>,
        ) -> Result<Value> {
            let frame_opt = frame.as_value().filter(|v| !v.is_none());
            Ok(eval_in_frame_except(_interp, self_val.0, arg.0.as_ref(), frame_opt))
        }

        fn _error_exc(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let sys_mod = _interp.load_module("sys")?;
            let exc_fn = _interp.get_attr(&sys_mod, "exception")?;
            let exc = call_pos(_interp, exc_fn, &[])?;
            let formatted = call_method(_interp, self_val.0, "_format_exc", &[exc])?;
            call_method(_interp, self_val.0, "error", &[formatted])?;
            Ok(Value::none())
        }

        fn _msg_val_func(
            #[positional_only] self_val: PyValueRef<'_>,
            arg: PyStr<'_>,
            func: PyValue,
        ) -> Result<Value> {
            let Ok(val) = call_method(_interp, self_val.0, "_getval", &[Value::string(arg.0.as_ref())])
            else {
                return Ok(Value::none());
            };
            match call_pos(_interp, func.0, &[val]) {
                Ok(rendered) => {
                    call_method(_interp, self_val.0, "message", &[rendered])?;
                }
                Err(e) => {
                    let exc = _interp.materialize_pyerror(e)?;
                    let prev_exc = _interp.active_exception.replace(exc);
                    let err_res = call_method(_interp, self_val.0, "_error_exc", &[]);
                    _interp.active_exception = prev_exc;
                    err_res?;
                }
            }
            Ok(Value::none())
        }

        fn _safe_repr(
            #[positional_only] _self_val: PyValueRef<'_>,
            obj: PyValue,
            expr: PyStr<'_>,
        ) -> Result<Value> {
            Ok(Value::string(safe_repr(_interp, &obj.0, expr.0.as_ref())))
        }

        fn _format_exc(
            #[positional_only] _self_val: PyValueRef<'_>,
            exc: PyValue,
        ) -> Result<Value> {
            Ok(Value::string(format_exc_only(_interp, &exc.0)))
        }

        fn _compile_error_message(
            #[positional_only] _self_val: PyValueRef<'_>,
            expr: PyStr<'_>,
        ) -> Result<Value> {
            Ok(Value::string(
                compile_error_message(_interp, expr.0.as_ref()).unwrap_or_default(),
            ))
        }

        fn _getsourcelines(
            #[positional_only] _self_val: PyValueRef<'_>,
            obj: PyValue,
        ) -> Result<Value> {
            let inspect_mod = _interp.load_module("inspect")?;
            let getsourcelines = _interp.get_attr(&inspect_mod, "getsourcelines")?;
            let pair = call_pos(_interp, getsourcelines, &[obj.0])?;
            let items = _interp.collect_iterable(&pair)?;
            let lines_val = items.first().cloned().unwrap_or_else(|| Value::list(Vec::new()));
            let lineno = items
                .get(1)
                .and_then(|v| v.as_int())
                .unwrap_or(1)
                .max(1);
            Ok(Value::tuple(vec![lines_val, Value::int(lineno)]))
        }

        fn _help_message_from_doc(
            #[positional_only] self_val: PyValueRef<'_>,
            doc: PyStr<'_>,
        ) -> Result<Value> {
            let prompt = _interp
                .get_attr(self_val.0, "prompt")
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| "(Pdb) ".to_string());
            Ok(Value::string(format_help_from_doc(&prompt, doc.0.as_ref())))
        }
    }

    // ── Top-level convenience API ────────────────────────────────────────────

    fn run(
        statement: PyValue,
        #[default(OptionalArg::Omitted)] globals: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] locals: OptValueRef<'_>,
    ) -> Result<Value> {
        let pdb_cls = pdb_attr(_interp, "Pdb")?;
        let p = call_pos(_interp, pdb_cls, &[])?;
        let g = globals.as_value().cloned().unwrap_or_else(Value::none);
        let l = locals.as_value().cloned().unwrap_or_else(Value::none);
        call_method(_interp, &p, "run", &[statement.0, g, l])
    }

    fn runeval(
        expression: PyValue,
        #[default(OptionalArg::Omitted)] globals: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] locals: OptValueRef<'_>,
    ) -> Result<Value> {
        let pdb_cls = pdb_attr(_interp, "Pdb")?;
        let p = call_pos(_interp, pdb_cls, &[])?;
        let g = globals.as_value().cloned().unwrap_or_else(Value::none);
        let l = locals.as_value().cloned().unwrap_or_else(Value::none);
        call_method(_interp, &p, "runeval", &[expression.0, g, l])
    }

    fn runctx(statement: PyValue, globals: PyValue, locals: PyValue) -> Result<Value> {
        let run_fn = pdb_attr(_interp, "run")?;
        call_pos(_interp, run_fn, &[statement.0, globals.0, locals.0])
    }

    fn runcall(
        #[varargs] args: &[Value],
        #[varkwargs] kwds: IndexMap<String, Value>,
    ) -> Result<Value> {
        let pdb_cls = pdb_attr(_interp, "Pdb")?;
        let p = call_pos(_interp, pdb_cls, &[])?;
        let runcall_m = _interp.get_attr(&p, "runcall")?;
        let mut expanded: Vec<ExpandedCallArg> = args
            .iter()
            .cloned()
            .map(|value| ExpandedCallArg { name: None, value })
            .collect();
        for (k, v) in kwds {
            expanded.push(ExpandedCallArg {
                name: Some(k),
                value: v,
            });
        }
        _interp.call_function_expanded(runcall_m, &expanded)
    }

    fn set_trace(
        #[varargs] _args: &[Value],
        #[default(OptionalArg::Omitted)] header: OptValueRef<'_>,
    ) -> Result<Value> {
        if !_args.is_empty() {
            return Err(PyError::named(
                "TypeError",
                format!("set_trace() takes 0 positional arguments but {} were given", _args.len()),
            ));
        }
        let pdb_cls = pdb_attr(_interp, "Pdb")?;
        let p = call_pos(_interp, pdb_cls, &[])?;
        if let Some(hdr) = header.as_value().filter(|v| !v.is_none()) {
            call_method(_interp, &p, "message", std::slice::from_ref(hdr))?;
        }
        // Native functions push no Python frame, so depth 0 is the caller's frame.
        let frame = _interp.build_frame_object(0, pyrust_core::get_current_vm_line() as i64);
        call_method(_interp, &p, "set_trace", &[frame])?;
        Ok(Value::none())
    }

    fn post_mortem(
        #[default(OptionalArg::Omitted)] t: OptValueRef<'_>,
    ) -> Result<Value> {
        let mut tb = t.as_value().cloned().unwrap_or_else(Value::none);
        if tb.is_none() {
            let sys_mod = _interp.load_module("sys")?;
            let exc_fn = _interp.get_attr(&sys_mod, "exception")?;
            let exc = call_pos(_interp, exc_fn, &[])?;
            if !exc.is_none() {
                tb = _interp.get_attr(&exc, "__traceback__")?;
            }
        }
        if tb.is_none() {
            return Err(PyError::named(
                "ValueError",
                "A valid traceback must be passed if no exception is being handled",
            ));
        }
        let pdb_cls = pdb_attr(_interp, "Pdb")?;
        let p = call_pos(_interp, pdb_cls, &[])?;
        call_method(_interp, &p, "reset", &[])?;
        call_method(_interp, &p, "interaction", &[Value::none(), tb])?;
        Ok(Value::none())
    }

    fn pm() -> Result<Value> {
        let sys_mod = _interp.load_module("sys")?;
        let tb = if let Ok(last_exc) = _interp.get_attr(&sys_mod, "last_exc") {
            _interp.get_attr(&last_exc, "__traceback__")?
        } else {
            _interp.get_attr(&sys_mod, "last_traceback")?
        };
        let pm_fn = pdb_attr(_interp, "post_mortem")?;
        call_pos(_interp, pm_fn, &[tb])
    }

    fn find_function(funcname: PyStr<'_>, filename: PyStr<'_>) -> Result<Value> {
        match find_function_impl(_interp, funcname.0.as_ref(), filename.0.as_ref())? {
            Some((n, f, l)) => Ok(Value::tuple(vec![
                Value::string(n),
                Value::string(f),
                Value::int(l),
            ])),
            None => Ok(Value::none()),
        }
    }

    fn lasti2lineno(code: PyValue, lasti: PyValue) -> Result<Value> {
        let idx = lasti.0.as_int().unwrap_or(0);
        Ok(Value::int(lasti2lineno_impl(_interp, &code.0, idx)?))
    }

    fn help() -> Result<Value> {
        let sys_mod = _interp.load_module("sys")?;
        let stdout = _interp.get_attr(&sys_mod, "stdout")?;
        let doc = "The Python Debugger (pdb) — use 'help <command>' inside (Pdb) for command details.\n";
        call_method(_interp, &stdout, "write", &[Value::string(doc)])?;
        Ok(Value::none())
    }

    fn test() -> Result<Value> {
        let cmd = pdb_attr(_interp, "TESTCMD")?;
        let run_fn = pdb_attr(_interp, "run")?;
        call_pos(_interp, run_fn, &[cmd])
    }

    fn main() -> Result<Value> {
        use crate::builtin_modules::cli_support::{print, str_of, sys_attr, sys_exit, text};

        let getopt_mod = _interp.load_module("getopt")?;
        let getopt_fn = _interp.get_attr(&getopt_mod, "getopt")?;
        let argv = sys_attr(_interp, "argv")?;
        let argv_items = _interp.collect_iterable(&argv)?;
        let tail = Value::list(argv_items.iter().skip(1).cloned().collect());
        let longopts = Value::list(vec![text("help"), text("command=")]);
        let parsed = call_pos(_interp, getopt_fn, &[tail, text("mhc:"), longopts])?;
        let parsed_items = _interp.collect_iterable(&parsed)?;
        let opts_val = parsed_items
            .first()
            .cloned()
            .unwrap_or_else(|| Value::list(Vec::new()));
        let args_val = parsed_items
            .get(1)
            .cloned()
            .unwrap_or_else(|| Value::list(Vec::new()));
        let opts = _interp.collect_iterable(&opts_val)?;
        let args = _interp.collect_iterable(&args_val)?;

        let usage = pdb_attr(_interp, "_usage")?;
        if args.is_empty() {
            print(_interp, &[usage])?;
            return sys_exit(_interp, Value::int(2));
        }

        let mut want_help = false;
        let mut module_indicated = false;
        let mut commands: Vec<Value> = Vec::new();
        for pair in opts {
            let kv = _interp.collect_iterable(&pair)?;
            if kv.len() < 2 {
                continue;
            }
            match kv[0].as_str() {
                Some("-h" | "--help") => want_help = true,
                Some("-c" | "--command") => commands.push(kv[1].clone()),
                Some("-m") => module_indicated = true,
                _ => {}
            }
        }

        if want_help {
            print(_interp, &[usage])?;
            return sys_exit(_interp, Value::none());
        }

        let target_cls = pdb_attr(
            _interp,
            if module_indicated {
                "_ModuleTarget"
            } else {
                "_ScriptTarget"
            },
        )?;
        let target = call_pos(_interp, target_cls, &[args[0].clone()])?;
        call_method(_interp, &target, "check", &[])?;

        // sys.argv[:] = args
        call_method(_interp, &argv, "clear", &[])?;
        call_method(_interp, &argv, "extend", std::slice::from_ref(&args_val))?;

        let pdb_cls = pdb_attr(_interp, "Pdb")?;
        let pdb_inst = call_pos(_interp, pdb_cls, &[])?;
        let rc_lines = _interp.get_attr(&pdb_inst, "rcLines")?;
        call_method(_interp, &rc_lines, "extend", &[Value::list(commands)])?;

        loop {
            match call_method(_interp, &pdb_inst, "_run", std::slice::from_ref(&target)) {
                Ok(_) => {
                    let quit = _interp.get_attr(&pdb_inst, "_user_requested_quit")?;
                    if _interp.truthy_value(&quit)? {
                        break;
                    }
                    print(_interp, &[text("The program finished and will be restarted")])?;
                }
                Err(err) => {
                    let exc = materialize_with_traceback(_interp, err)?;
                    if is_instance_of_pdb_restart(_interp, &exc) {
                        print(
                            _interp,
                            &[text("Restarting"), target.clone(), text("with arguments:")],
                        )?;
                        let cur_argv = sys_attr(_interp, "argv")?;
                        let cur_items = _interp.collect_iterable(&cur_argv)?;
                        let mut rest = Vec::new();
                        for item in cur_items.iter().skip(1) {
                            rest.push(str_of(_interp, item)?);
                        }
                        print(_interp, &[Value::string(format!("\t{}", rest.join(" ")))])?;
                    } else if is_instance_of_class_name(_interp, &exc, "SystemExit") {
                        call_kw(
                            _interp,
                            Value::builtin_function("print"),
                            &[text("The program exited via sys.exit(). Exit status:")],
                            &[("end", text(" "))],
                        )?;
                        print(_interp, &[exc])?;
                    } else if is_instance_of_class_name(_interp, &exc, "SyntaxError") {
                        print_exception_value(_interp, &exc);
                        return sys_exit(_interp, Value::int(1));
                    } else {
                        print_exception_value(_interp, &exc);
                        print(
                            _interp,
                            &[text("Uncaught exception. Entering post mortem debugging")],
                        )?;
                        print(
                            _interp,
                            &[text("Running 'cont' or 'step' will restart the program")],
                        )?;
                        let tb = _interp
                            .get_attr(&exc, "__traceback__")
                            .unwrap_or_else(|_| Value::none());
                        call_method(_interp, &pdb_inst, "interaction", &[Value::none(), tb])?;
                        let target_str = str_of(_interp, &target)?;
                        print(
                            _interp,
                            &[Value::string(format!(
                                "Post mortem debugger finished. The {target_str} will be restarted"
                            ))],
                        )?;
                    }
                }
            }
        }
        Ok(Value::none())
    }
}
