// `tomllib` package — 100% native Rust port of CPython 3.12.3's
// `Lib/tomllib/` (`__init__.py`, `_parser.py`, `_re.py`, `_types.py`;
// issues #3184, #3531, PEP 680).
//
// `loads` / `load` / `TOMLDecodeError` behave like the pure-Python package:
// the same TOML 1.0.0 grammar, `TOMLDecodeError` messages and
// `(at line L, column C)` coordinates, `parse_float` contract, `datetime`
// objects (with the `cached_tz` timezone cache) and exception chaining.
// `post_load_init` binds the `datetime` classes the way `_re.py`'s import
// does and names `TOMLDecodeError`.  No Python-source injection.
//
// The parser lives in `bodies/tomllib/`: `parser` (the grammar of
// `_parser.py`), `nest` (`Flags` / `NestedDict`), `datetime` and `number`
// (the `_re.py` regexes and conversions), `args` (CPython argument binding),
// `support` (module state and errors) and `docs` (CPython's docstrings).
//
// Reference: <https://docs.python.org/3/library/tomllib.html>

#[path = "tomllib/args.rs"]
mod args;
#[path = "tomllib/datetime.rs"]
mod datetime;
#[path = "tomllib/docs.rs"]
mod docs;
#[path = "tomllib/nest.rs"]
mod nest;
#[path = "tomllib/number.rs"]
mod number;
#[path = "tomllib/parser.rs"]
mod parser;
#[path = "tomllib/support.rs"]
mod support;

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use self::parser::ParseFloat;
use self::support::{
    Chain, Context, State, builtin_exception, chain_exception, method, str_text, try_except,
    type_error,
};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, primitive_class_by_name};
use crate::value::{PyModule, Value, ValueKind};

/// `tomllib.__all__`.
const ALL: [&str; 3] = ["loads", "load", "TOMLDecodeError"];

/// The public names after the module dunders, in CPython's namespace order
/// (`__init__.py` binds `__all__` before importing `._parser`).
const NAMESPACE_ORDER: [&str; 4] = ["__all__", "TOMLDecodeError", "load", "loads"];

/// The docstring of a native `tomllib` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// `parse_float is float`.
fn is_builtin_float(value: &Value) -> bool {
    match value.kind() {
        ValueKind::PyClass(class) => {
            primitive_class_by_name("float").is_some_and(|float| Rc::ptr_eq(class, &float))
        }
        ValueKind::BuiltinFunction(name) => name == "float",
        _ => false,
    }
}

/// `type(value).__qualname__`.
fn type_qualname(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let class = crate::interpreter::value_class(value);
    let qualname = interp.get_attr(&class, "__qualname__")?;
    Ok(str_text(&qualname).unwrap_or_default())
}

/// The body of `loads(s, /, *, parse_float=float)` once its arguments are
/// bound.
fn loads_bound(interp: &mut Interpreter, s: &Value, parse_float: Option<Value>) -> Result<Value> {
    let _frame = interp.enter_native_frame()?;

    // The spec allows converting "\r\n" to "\n", even in string literals.
    // `s.replace(...)` is a method call: a non-`str` fails with that type's
    // own error (`bytes` / `bytearray` want bytes-like arguments, other
    // objects have no `replace`), exactly as in CPython 3.12.3.
    let src: Cow<'_, str> = match s.as_str() {
        Some(text) if text.contains("\r\n") => Cow::Owned(text.replace("\r\n", "\n")),
        Some(text) => Cow::Borrowed(text),
        None => {
            let replaced = method(
                interp,
                s,
                "replace",
                &[Value::string("\r\n"), Value::string("\n")],
            )?;
            match str_text(&replaced) {
                Some(text) => Cow::Owned(text),
                None => {
                    let qualname = type_qualname(interp, s)?;
                    return Err(type_error(format!("Expected str object, not '{qualname}'")));
                }
            }
        }
    };

    let parse_float = match parse_float {
        Some(callable) if !is_builtin_float(&callable) => ParseFloat::Custom(callable),
        _ => ParseFloat::Float,
    };
    parser::parse(interp, support::state()?, &src, parse_float)
}

/// `tomllib.loads(s, /, *, parse_float=float)`.
fn loads_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let bound = args::bind("loads", "s", args)?;
    loads_bound(interp, &bound.first, bound.parse_float)
}

/// `tomllib.load(fp, /, *, parse_float=float)`.
fn load_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let bound = args::bind("load", "fp", args)?;
    let _frame = interp.enter_native_frame()?;
    let b = method(interp, &bound.first, "read", &[])?;
    // `b.decode()`; valid UTF-8 `bytes` skip the method call.
    let utf8 = match b.kind() {
        ValueKind::Bytes(data) => std::str::from_utf8(&data[..]).ok().map(Value::string),
        _ => None,
    };
    let s = match utf8 {
        Some(s) => s,
        None => match try_except(interp, "AttributeError", |interp| {
            method(interp, &b, "decode", &[])
        })? {
            Ok(s) => s,
            Err(attribute_error) => {
                let exc = builtin_exception(
                    interp,
                    "TypeError",
                    &[Value::string(
                        "File must be opened in binary mode, e.g. use `open('foo.toml', 'rb')`",
                    )],
                )?;
                let chain = Chain::FromNone(Context::Raised(attribute_error));
                chain_exception(interp, &exc, chain)?;
                return Err(PyError::raised(exc));
            }
        },
    };
    loads_bound(interp, &s, bound.parse_float)
}

fn module_value(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| PyError::runtime(format!("tomllib: missing {name}")))
}

/// Wire the module the way `Lib/tomllib/` does on import: bind the
/// `datetime` classes `_re.py` imports, give `TOMLDecodeError` its
/// docstring, and order the namespace like `__init__.py`.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let datetime = interp.load_module("datetime")?;
    let mut classes = Vec::new();
    for name in ["date", "datetime", "time", "timedelta", "timezone"] {
        classes.push(interp.get_attr(&datetime, name)?);
    }
    let [date, datetime, time, timedelta, timezone]: [Value; 5] = classes
        .try_into()
        .map_err(|_| PyError::runtime("tomllib: datetime classes".into()))?;

    let decode_error = module_value(module, "TOMLDecodeError")?;
    if let ValueKind::PyClass(class) = decode_error.kind() {
        let mut class = class.borrow_mut();
        class.error_name = Some("tomllib.TOMLDecodeError");
        class.attrs.insert(
            "__doc__".to_string(),
            Value::string(docs::TOMLDECODEERROR_DOC),
        );
    }

    {
        let mut m = module.borrow_mut();
        m.insert_attr(
            "__all__".to_string(),
            Value::tuple(ALL.into_iter().map(Value::string).collect()),
        );
        for name in NAMESPACE_ORDER {
            if let Some(value) = m.attrs.shift_remove(name) {
                m.attrs.insert(name.to_string(), value);
            }
        }
    }

    support::install_state(State {
        decode_error,
        date,
        datetime,
        time,
        timedelta,
        timezone,
    });
    Ok(())
}

pyrust_module! {
    /// An error raised if a document is not valid TOML.
    exception TOMLDecodeError(ValueError);

    fn load(args) -> Result<Value> {
        load_impl(_interp, args)
    }

    fn loads(args) -> Result<Value> {
        loads_impl(_interp, args)
    }
}
