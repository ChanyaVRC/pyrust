//! Plumbing shared by the native `main()` command lines of stdlib modules
//! (`ast`, `compileall`, `py_compile`, `tabnanny`, `zipapp`, `code`,
//! `http.server`): a thin builder over the native `argparse.ArgumentParser`
//! and a few call helpers. The command lines themselves stay in each module.

use crate::builtin_modules::bz2::support::{call, call_kw, method};
use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

/// A native `argparse.ArgumentParser`.
pub(crate) struct Parser(Value);

impl Parser {
    /// `argparse.ArgumentParser(**kw)`.
    pub(crate) fn new(interp: &mut Interpreter, kw: &[(&str, Value)]) -> Result<Self> {
        let argparse = interp.load_module("argparse")?;
        let class = interp.get_attr(&argparse, "ArgumentParser")?;
        Ok(Self(call_kw(interp, class, &[], kw)?))
    }

    /// `parser.add_argument(*flags, **kw)`.
    pub(crate) fn add(
        &self,
        interp: &mut Interpreter,
        flags: &[&str],
        kw: &[(&str, Value)],
    ) -> Result<Value> {
        let flags: Vec<Value> = flags.iter().map(|flag| Value::string(*flag)).collect();
        let add = interp.get_attr(&self.0, "add_argument")?;
        call_kw(interp, add, &flags, kw)
    }

    /// `parser.parse_args(args)` (`sys.argv[1:]` when `args` is `None`).
    pub(crate) fn parse(&self, interp: &mut Interpreter, args: Option<Value>) -> Result<Value> {
        match args {
            Some(args) if !args.is_none() => method(interp, &self.0, "parse_args", &[args]),
            _ => method(interp, &self.0, "parse_args", &[]),
        }
    }

    /// `parser.exit(status, message)`; never returns normally.
    pub(crate) fn exit(
        &self,
        interp: &mut Interpreter,
        status: i64,
        message: Option<&str>,
    ) -> Result<Value> {
        let mut args = vec![Value::int(status)];
        if let Some(message) = message {
            args.push(Value::string(message));
        }
        method(interp, &self.0, "exit", &args)
    }

    /// `parser.error(message)`; never returns normally.
    pub(crate) fn error(&self, interp: &mut Interpreter, message: &str) -> Result<Value> {
        method(interp, &self.0, "error", &[Value::string(message)])
    }

    /// `parser.print_help()`.
    pub(crate) fn print_help(&self, interp: &mut Interpreter) -> Result<Value> {
        method(interp, &self.0, "print_help", &[])
    }
}

/// `string`, as the `str` value of a keyword/positional argument.
pub(crate) fn text(value: &str) -> Value {
    Value::string(value)
}

/// `namespace.<name>`.
pub(crate) fn field(interp: &mut Interpreter, namespace: &Value, name: &str) -> Result<Value> {
    interp.get_attr(namespace, name)
}

/// `bool(namespace.<name>)`.
pub(crate) fn flag(interp: &mut Interpreter, namespace: &Value, name: &str) -> Result<bool> {
    let value = interp.get_attr(namespace, name)?;
    interp.truthy_value(&value)
}

/// `sys.<name>`.
pub(crate) fn sys_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    interp.get_attr(&sys, name)
}

/// `print(*values)`.
pub(crate) fn print(interp: &mut Interpreter, values: &[Value]) -> Result<Value> {
    call(interp, Value::builtin_function("print"), values)
}

/// `print(*values, file=file)`.
pub(crate) fn print_file(interp: &mut Interpreter, values: &[Value], file: Value) -> Result<Value> {
    call_kw(
        interp,
        Value::builtin_function("print"),
        values,
        &[("file", file)],
    )
}

/// `isinstance(obj, cls)`.
pub(crate) fn is_instance(interp: &mut Interpreter, obj: &Value, class: &Value) -> Result<bool> {
    let result = call(
        interp,
        Value::builtin_function("isinstance"),
        &[obj.clone(), class.clone()],
    )?;
    interp.truthy_value(&result)
}

/// `str(value)`.
pub(crate) fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    interp.render_value_as_str(value)
}

/// `sys.exit(status)`; always returns the `SystemExit` error.
pub(crate) fn sys_exit(interp: &mut Interpreter, status: Value) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    method(interp, &sys, "exit", &[status])
}
