// `sqlite3.__main__` submodule — 100% native Rust port of CPython 3.12.3's
// `Lib/sqlite3/__main__.py` (issue #3902).
//
// Provides `python -m sqlite3 [options] [filename] [sql]`:
//   - One-shot SQL execution on `:memory:` or a database file (`isolation_level=None`)
//   - Interactive / piped SQLite shell (`SqliteInteractiveConsole`) with
//     `sqlite3.complete_statement` multi-line accumulation and `.version`,
//     `.help`, `.quit` commands
//   - `-v` / `--version` and `-h` / `--help` via `argparse.ArgumentParser`
//
// Reference: <https://docs.python.org/3.12/library/sqlite3.html#command-line-interface>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::{call, call_kw, method};
use crate::builtin_modules::cli_support::{
    Parser, field, flag, is_instance, print, print_file, str_of, sys_attr, sys_exit, text,
};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr};
use crate::value::{PyKey, PyModule, Value, ValueKind};

const MODULE_DOC: &str = "A simple SQLite CLI for the sqlite3 module.\n\n\
Apart from using 'argparse' for the command-line interface,\n\
this module implements the REPL as a thin wrapper around\n\
the InteractiveConsole class from the 'code' stdlib module.";

const EXECUTE_DOC: &str = "Helper that wraps execution of SQL code.\n\n\
This is used both by the REPL and by direct execution from the CLI.\n\n\
'c' may be a cursor or a connection.\n\
'sql' is the SQL string to execute.";

const CONSOLE_DOC: &str = "A simple SQLite REPL.";

const RUNSOURCE_DOC: &str = "Override runsource, the core of the InteractiveConsole REPL.\n\n\
Return True if more input is needed; buffering is done automatically.\n\
Return False is input is a complete statement ready for execution.";

const SIG_EXECUTE: Sig = Sig {
    qualname: "execute",
    params: &["c", "sql", "suppress_errors"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_CONSOLE_INIT: Sig = Sig {
    qualname: "SqliteInteractiveConsole.__init__",
    params: &["self", "connection"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_RUNSOURCE: Sig = Sig {
    qualname: "SqliteInteractiveConsole.runsource",
    params: &["self", "source", "filename", "symbol"],
    defaults: 2,
    kwonly: &[],
    var_kw: false,
};

/// Execute `sql` on cursor or connection `c`, printing each returned row.
/// On `sqlite3.Error`, prints `<TypeName> (<sqlite_errorname>): <msg>` (or
/// `<TypeName>: <msg>` when `sqlite_errorname` is absent) to `sys.stderr`,
/// and exits with status 1 unless `suppress_errors` is truthy.
fn execute_impl(
    interp: &mut Interpreter,
    c: &Value,
    sql: &Value,
    suppress_errors: bool,
) -> Result<()> {
    let outcome: Result<()> = (|| {
        let cursor = method(interp, c, "execute", std::slice::from_ref(sql))?;
        let iter = call(interp, Value::builtin_function("iter"), &[cursor])?;
        loop {
            match interp.try_call_next(&iter) {
                Ok(Some(row)) => {
                    print(interp, &[row])?;
                }
                Ok(None) => break,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    })();

    let Err(err) = outcome else {
        return Ok(());
    };

    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return Err(err);
    };
    let sqlite3_mod = interp.load_module("sqlite3")?;
    let error_cls = interp.get_attr(&sqlite3_mod, "Error")?;
    if !is_instance(interp, &exc, &error_cls)? {
        return Err(err);
    }

    // Exception is handled here: clear captured unwind frames.
    pyrust_core::reset_captured_error_frames();

    let exc_type = call(
        interp,
        Value::builtin_function("type"),
        std::slice::from_ref(&exc),
    )?;
    let tp_name_val = interp.get_attr(&exc_type, "__name__")?;
    let tp_name = str_of(interp, &tp_name_val)?;
    let exc_msg = str_of(interp, &exc)?;
    let line = match interp.get_attr(&exc, "sqlite_errorname") {
        Ok(err_name) => {
            let err_name_str = str_of(interp, &err_name)?;
            format!("{tp_name} ({err_name_str}): {exc_msg}")
        }
        Err(_) => format!("{tp_name}: {exc_msg}"),
    };
    let stderr = sys_attr(interp, "stderr")?;
    print_file(interp, &[Value::string(line)], stderr)?;
    if !suppress_errors {
        sys_exit(interp, Value::int(1))?;
    }
    Ok(())
}

/// `SqliteInteractiveConsole.__init__(self, connection)`.
fn console_init_impl(interp: &mut Interpreter, this: &Value, connection: Value) -> Result<()> {
    let code_mod = interp.load_module("code")?;
    let ic_cls = interp.get_attr(&code_mod, "InteractiveConsole")?;
    method(interp, &ic_cls, "__init__", std::slice::from_ref(this))?;
    let cur = method(interp, &connection, "cursor", &[])?;
    interp.assign_attr(this.clone(), "_con", connection)?;
    interp.assign_attr(this.clone(), "_cur", cur)?;
    Ok(())
}

/// `SqliteInteractiveConsole.runsource(self, source, filename="<input>", symbol="single")`.
fn console_runsource_impl(interp: &mut Interpreter, this: &Value, source: Value) -> Result<Value> {
    if let Some(src_str) = source.as_str() {
        match src_str {
            ".version" => {
                let sqlite3_mod = interp.load_module("sqlite3")?;
                let ver = interp.get_attr(&sqlite3_mod, "sqlite_version")?;
                let ver_str = str_of(interp, &ver)?;
                print(interp, &[Value::string(ver_str)])?;
                return Ok(Value::bool_(false));
            }
            ".help" => {
                print(interp, &[Value::string("Enter SQL code and press enter.")])?;
                return Ok(Value::bool_(false));
            }
            ".quit" => {
                sys_exit(interp, Value::int(0))?;
                return Ok(Value::bool_(false));
            }
            _ => {}
        }
    }

    let sqlite3_mod = interp.load_module("sqlite3")?;
    let complete = method(
        interp,
        &sqlite3_mod,
        "complete_statement",
        std::slice::from_ref(&source),
    )?;
    if !interp.truthy_value(&complete)? {
        return Ok(Value::bool_(true));
    }

    let cur = interp.get_attr(this, "_cur")?;
    let this_mod = interp.load_module("sqlite3.__main__")?;
    let exec_fn = interp.get_attr(&this_mod, "execute")?;
    call(interp, exec_fn, &[cur, source])?;
    Ok(Value::bool_(false))
}

/// `sqlite3.__main__.main(*args)` — CPython 3.12.3 SQLite CLI entrypoint.
pub(crate) fn main_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if let Some(kw) = args.iter().find(|a| a.name.is_some()) {
        return Err(PyError::named(
            "TypeError",
            format!(
                "main() got an unexpected keyword argument '{}'",
                kw.name.as_deref().unwrap_or_default()
            ),
        ));
    }
    let pos_args: Vec<Value> = args.iter().map(|a| a.value.clone()).collect();

    let sqlite3_mod = interp.load_module("sqlite3")?;
    let sqlite_version_val = interp.get_attr(&sqlite3_mod, "sqlite_version")?;
    let sqlite_version = str_of(interp, &sqlite_version_val)?;
    let builtins = interp.load_module("builtins")?;
    let str_cls = interp.get_attr(&builtins, "str")?;

    let parser = Parser::new(
        interp,
        &[
            ("description", text("Python sqlite3 CLI")),
            ("prog", text("python -m sqlite3")),
        ],
    )?;
    parser.add(
        interp,
        &["filename"],
        &[
            ("type", str_cls.clone()),
            ("default", text(":memory:")),
            ("nargs", text("?")),
            (
                "help",
                text(
                    "SQLite database to open (defaults to ':memory:'). \
                     A new database is created if the file does not previously exist.",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["sql"],
        &[
            ("type", str_cls),
            ("nargs", text("?")),
            (
                "help",
                text(
                    "An SQL query to execute. \
                     Any returned rows are printed to stdout.",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-v", "--version"],
        &[
            ("action", text("version")),
            (
                "version",
                Value::string(format!("SQLite version {sqlite_version}")),
            ),
            ("help", text("Print underlying SQLite library version")),
        ],
    )?;

    let parsed_args = if pos_args.is_empty() {
        parser.parse(interp, None)?
    } else if pos_args.len() == 1 {
        parser.parse(interp, Some(pos_args[0].clone()))?
    } else {
        return Err(PyError::named(
            "TypeError",
            format!(
                "ArgumentParser.parse_args() takes from 1 to 3 positional arguments but {} were given",
                pos_args.len() + 1
            ),
        ));
    };

    let filename_val = field(interp, &parsed_args, "filename")?;
    let filename_str = str_of(interp, &filename_val)?;
    let db_name = if filename_str == ":memory:" {
        "a transient in-memory database".to_string()
    } else {
        render_value_repr(interp, &filename_val)?
    };

    let sys = interp.load_module("sys")?;
    let platform_val = interp.get_attr(&sys, "platform")?;
    let platform = str_of(interp, &platform_val)?;
    let modules = interp.get_attr(&sys, "modules")?;
    let has_idlelib = modules
        .dict_with(|d| d.contains_key(&PyKey::str_from("idlelib.run")))
        .unwrap_or(false);
    let eofkey = if platform == "win32" && !has_idlelib {
        "CTRL-Z"
    } else {
        "CTRL-D"
    };

    let banner = format!(
        "sqlite3 shell, running on SQLite version {sqlite_version}\n\
         Connected to {db_name}\n\
         \n\
         Each command will be run using execute() on the cursor.\n\
         Type \".help\" for more information; type \".quit\" or {eofkey} to quit."
    );
    interp.assign_attr(sys.clone(), "ps1", text("sqlite> "))?;
    interp.assign_attr(sys, "ps2", text("    ... "))?;

    let connect_fn = interp.get_attr(&sqlite3_mod, "connect")?;
    let con = call_kw(
        interp,
        connect_fn,
        &[filename_val],
        &[("isolation_level", Value::none())],
    )?;

    let body_result: Result<()> = (|| {
        if flag(interp, &parsed_args, "sql")? {
            let sql_val = field(interp, &parsed_args, "sql")?;
            let this_mod = interp.load_module("sqlite3.__main__")?;
            let exec_fn = interp.get_attr(&this_mod, "execute")?;
            call_kw(
                interp,
                exec_fn,
                &[con.clone(), sql_val],
                &[("suppress_errors", Value::bool_(false))],
            )?;
        } else {
            let this_mod = interp.load_module("sqlite3.__main__")?;
            let console_cls = interp.get_attr(&this_mod, "SqliteInteractiveConsole")?;
            let console = call(interp, console_cls, std::slice::from_ref(&con))?;
            let interact_fn = interp.get_attr(&console, "interact")?;
            call_kw(
                interp,
                interact_fn,
                &[Value::string(banner)],
                &[("exitmsg", text(""))],
            )?;
        }
        Ok(())
    })();

    let close_result = method(interp, &con, "close", &[]);
    body_result?;
    close_result?;

    sys_exit(interp, Value::int(0))
}

/// Post-load initialization: link `SqliteInteractiveConsole(code.InteractiveConsole)`
/// and bind the CPython `Lib/sqlite3/__main__.py` module imports.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let sqlite3_mod = interp.load_module("sqlite3")?;
    let sys_mod = interp.load_module("sys")?;
    let argparse_mod = interp.load_module("argparse")?;
    let arg_parser = interp.get_attr(&argparse_mod, "ArgumentParser")?;
    let code_mod = interp.load_module("code")?;
    let interactive_console = interp.get_attr(&code_mod, "InteractiveConsole")?;
    let textwrap_mod = interp.load_module("textwrap")?;
    let dedent = interp.get_attr(&textwrap_mod, "dedent")?;

    if let Some(cls_val) = module.borrow().get_attr_value("SqliteInteractiveConsole")
        && let ValueKind::PyClass(cls_rc) = cls_val.kind()
        && let ValueKind::PyClass(base_rc) = interactive_console.kind()
    {
        link_class_bases(cls_rc, vec![Rc::clone(base_rc)]);
    }

    let mut m = module.borrow_mut();
    m.insert_attr("sqlite3".to_string(), sqlite3_mod);
    m.insert_attr("sys".to_string(), sys_mod);
    m.insert_attr("ArgumentParser".to_string(), arg_parser);
    m.insert_attr("InteractiveConsole".to_string(), interactive_console);
    m.insert_attr("dedent".to_string(), dedent);
    Ok(())
}

/// Native callable docstrings for `sqlite3.__main__`.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    match registry_key {
        "sqlite3.__main__.execute" => Some(Some(EXECUTE_DOC)),
        "sqlite3.__main__.SqliteInteractiveConsole.runsource" => Some(Some(RUNSOURCE_DOC)),
        _ => None,
    }
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(MODULE_DOC),
        "__package__" => Value::string("sqlite3"),
    }

    fn execute(args) -> Result<Value> {
        let mut b = bind(&SIG_EXECUTE, args)?;
        let c = b.take_or_none(0);
        let sql = b.take_or_none(1);
        let suppress_errors = b.take_or(2, || Value::bool_(true));
        let suppress = _interp.truthy_value(&suppress_errors)?;
        execute_impl(_interp, &c, &sql, suppress)?;
        Ok(Value::none())
    }

    class SqliteInteractiveConsole {
        constants {
            "__doc__" => Value::string(CONSOLE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            let mut b = bind(&SIG_CONSOLE_INIT, args)?;
            let this = b.take_or_none(0);
            let connection = b.take_or_none(1);
            console_init_impl(_interp, &this, connection)?;
            Ok(Value::none())
        }

        fn runsource(args) -> Result<Value> {
            let mut b = bind(&SIG_RUNSOURCE, args)?;
            let this = b.take_or_none(0);
            let source = b.take_or_none(1);
            let _filename = b.take_or(2, || Value::string("<input>"));
            let _symbol = b.take_or(3, || Value::string("single"));
            console_runsource_impl(_interp, &this, source)
        }
    }

    fn main(args) -> Result<Value> {
        main_impl(_interp, args)
    }
}
