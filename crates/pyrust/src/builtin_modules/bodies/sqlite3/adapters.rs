//! Adapter / converter registries (`Modules/_sqlite/microprotocols.c`,
//! `module.c`) and the deprecated default `date` / `datetime` adapters and
//! converters of `Lib/sqlite3/dbapi2.py`.

use super::args::{Clinic, c_int, str_text, type_error};
use super::engine::{self, Exc, call, set_base_type_adapted, sqlite_exc, state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

/// The type object of `value`.
fn type_of(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    interp.get_attr(value, "__class__")
}

/// Look up an optional attribute (`_PyObject_LookupAttr`).
fn lookup_attr(interp: &mut Interpreter, value: &Value, name: &str) -> Result<Option<Value>> {
    match interp.get_attr(value, name) {
        Ok(attr) => Ok(Some(attr)),
        Err(err) if err.class_name_is("AttributeError") => {
            pyrust_core::reset_captured_error_frames();
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

/// Call an `__adapt__` / `__conform__` hook: `None` and `TypeError` mean
/// "not adapted".
fn try_hook(interp: &mut Interpreter, hook: Value, arg: &Value) -> Result<Option<Value>> {
    match call(interp, hook, std::slice::from_ref(arg)) {
        Ok(result) if result.is_none() => Ok(None),
        Ok(result) => Ok(Some(result)),
        Err(err) if err.class_name_is("TypeError") => {
            pyrust_core::reset_captured_error_frames();
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

/// `pysqlite_microprotocols_adapt`.
pub(super) fn adapt(
    interp: &mut Interpreter,
    obj: &Value,
    proto: &Value,
    alt: Option<Value>,
) -> Result<Value> {
    let st = state()?;
    let key = Value::tuple(vec![type_of(interp, obj)?, proto.clone()]);
    if let Some((_, adapter)) = interp.dict_lookup_value(&st.adapters, &key)? {
        return call(interp, adapter, std::slice::from_ref(obj));
    }
    // The stock `PrepareProtocol` has no `__adapt__` unless a user adds one,
    // and built-in scalars / containers can never grow a `__conform__`:
    // skip lookups that could only fail.
    let check_adapt = match proto.kind() {
        ValueKind::PyClass(class) if std::rc::Rc::ptr_eq(class, &st.prepare_protocol) => {
            class.borrow().attrs.contains_key("__adapt__")
        }
        _ => true,
    };
    if check_adapt
        && let Some(hook) = lookup_attr(interp, proto, "__adapt__")?
        && let Some(adapted) = try_hook(interp, hook, obj)?
    {
        return Ok(adapted);
    }
    let check_conform = matches!(
        obj.kind(),
        ValueKind::PyInstance(_)
            | ValueKind::PyClass(_)
            | ValueKind::PyModule(_)
            | ValueKind::BuiltinObject { .. }
    );
    if check_conform
        && let Some(hook) = lookup_attr(interp, obj, "__conform__")?
        && let Some(adapted) = try_hook(interp, hook, proto)?
    {
        return Ok(adapted);
    }
    match alt {
        Some(alt) => Ok(alt),
        None => Err(sqlite_exc(Exc::ProgrammingError, "can't adapt")),
    }
}

/// `sqlite3.adapt(obj, proto=PrepareProtocol, alt=<unrepresentable>, /)`.
pub(super) fn adapt_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Clinic = Clinic {
        fname: "adapt",
        params: &["obj", "proto", "alt"],
        posonly: 3,
        required: 1,
        maxpos: 3,
    };
    let mut b = SIG.bind(args)?;
    let obj = b.req(0);
    let proto = match b.opt(1) {
        Some(proto) => proto,
        None => Value::py_class(state()?.prepare_protocol),
    };
    let alt = b.opt(2);
    adapt(interp, &obj, &proto, alt)
}

/// `sqlite3.register_adapter(type, adapter, /)`.
pub(super) fn register_adapter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "register_adapter",
        params: &["type", "adapter"],
        posonly: 2,
        required: 2,
        maxpos: 2,
    };
    let mut b = SIG.bind(args)?;
    let tp = b.req(0);
    let caster = b.req(1);
    let builtins = interp.load_module("builtins")?;
    for name in ["int", "float", "str", "bytearray"] {
        let base = interp.get_attr(&builtins, name)?;
        if base.is_identical_to(&tp) {
            set_base_type_adapted();
        }
    }
    let st = state()?;
    let key = Value::tuple(vec![tp, Value::py_class(st.prepare_protocol)]);
    interp.dict_set_value(&st.adapters, key, caster)?;
    Ok(())
}

/// `sqlite3.register_converter(typename, converter, /)`.
pub(super) fn register_converter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "register_converter",
        params: &["typename", "converter"],
        posonly: 2,
        required: 2,
        maxpos: 2,
    };
    let mut b = SIG.bind(args)?;
    let name = b.req(0);
    let Some(text) = str_text(&name) else {
        return Err(type_error(format!(
            "register_converter() argument 1 must be str, not {}",
            value_type_name_str(&name)
        )));
    };
    let callable = b.req(1);
    let st = state()?;
    interp.dict_set_value(&st.converters, Value::string(text.to_uppercase()), callable)?;
    Ok(())
}

/// `sqlite3.enable_callback_tracebacks(enable, /)`.
pub(super) fn enable_callback_tracebacks(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<()> {
    const SIG: Clinic = Clinic {
        fname: "enable_callback_tracebacks",
        params: &["enable"],
        posonly: 1,
        required: 1,
        maxpos: 1,
    };
    let mut b = SIG.bind(args)?;
    let enable = c_int(interp, &b.req(0))?;
    engine::set_callback_tracebacks(enable != 0);
    Ok(())
}

// ── Default adapters and converters (deprecated in 3.12) ─────────────────────

fn deprecation(interp: &mut Interpreter, what: &str) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn = interp.get_attr(&warnings, "warn")?;
    let category = crate::interpreter::lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".to_string()))?;
    let message = format!(
        "The default {what} is deprecated as of Python 3.12; see the sqlite3 documentation for \
         suggested replacement recipes"
    );
    // A native function has no frame of its own: level 1 is its caller,
    // which is what `stacklevel=2` names from the Python `def`.
    call(
        interp,
        warn,
        &[Value::string(message), category, Value::int(1)],
    )?;
    Ok(())
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let method = interp.get_attr(target, name)?;
    call(interp, method, args)
}

/// `adapt_date(val)`: `val.isoformat()`.
pub(super) fn adapt_date(interp: &mut Interpreter, val: &Value) -> Result<Value> {
    deprecation(interp, "date adapter")?;
    call_method(interp, val, "isoformat", &[])
}

/// `adapt_datetime(val)`: `val.isoformat(" ")`.
pub(super) fn adapt_datetime(interp: &mut Interpreter, val: &Value) -> Result<Value> {
    deprecation(interp, "datetime adapter")?;
    call_method(interp, val, "isoformat", &[Value::string(" ")])
}

fn bytes_of(val: &Value) -> Result<Vec<u8>> {
    match val.kind() {
        ValueKind::Bytes(b) => Ok(b.as_ref().clone()),
        _ => Err(type_error(format!(
            "a bytes-like object is required, not '{}'",
            value_type_name_str(val)
        ))),
    }
}

/// `int(b"...")`.
fn parse_int(part: &[u8]) -> Result<i64> {
    let text = String::from_utf8_lossy(part);
    text.trim().parse::<i64>().map_err(|_| {
        PyError::named(
            "ValueError",
            format!(
                "invalid literal for int() with base 10: {}",
                bytes_repr(part)
            ),
        )
    })
}

fn bytes_repr(part: &[u8]) -> String {
    let mut out = String::from("b'");
    for &byte in part {
        match byte {
            b'\'' => out.push_str("\\'"),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(byte as char),
            _ => out.push_str(&format!("\\x{byte:02x}")),
        }
    }
    out.push('\'');
    out
}

/// Unpack exactly `n` parts (Python's tuple-unpacking errors).
fn unpack(parts: Vec<&[u8]>, n: usize) -> Result<Vec<&[u8]>> {
    if parts.len() < n {
        return Err(PyError::named(
            "ValueError",
            format!(
                "not enough values to unpack (expected {n}, got {})",
                parts.len()
            ),
        ));
    }
    if parts.len() > n {
        return Err(PyError::named(
            "ValueError",
            format!("too many values to unpack (expected {n})"),
        ));
    }
    Ok(parts)
}

fn split<'a>(data: &'a [u8], sep: &[u8]) -> Vec<&'a [u8]> {
    let mut parts = Vec::new();
    let mut rest = data;
    while let Some(pos) = rest.windows(sep.len()).position(|w| w == sep) {
        parts.push(&rest[..pos]);
        rest = &rest[pos + sep.len()..];
    }
    parts.push(rest);
    parts
}

fn datetime_class(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let module = interp.load_module("datetime")?;
    interp.get_attr(&module, name)
}

/// `convert_date(val)`: `datetime.date(*map(int, val.split(b"-")))`.
pub(super) fn convert_date(interp: &mut Interpreter, val: &Value) -> Result<Value> {
    deprecation(interp, "date converter")?;
    let data = bytes_of(val)?;
    let parts: Vec<Value> = split(&data, b"-")
        .into_iter()
        .map(|p| parse_int(p).map(Value::int))
        .collect::<Result<_>>()?;
    let date = datetime_class(interp, "date")?;
    call(interp, date, &parts)
}

/// `convert_timestamp(val)`.
pub(super) fn convert_timestamp(interp: &mut Interpreter, val: &Value) -> Result<Value> {
    deprecation(interp, "timestamp converter")?;
    let data = bytes_of(val)?;
    let halves = unpack(split(&data, b" "), 2)?;
    let date_parts = unpack(split(halves[0], b"-"), 3)?;
    let mut fields: Vec<Value> = Vec::with_capacity(7);
    for part in date_parts {
        fields.push(Value::int(parse_int(part)?));
    }
    let timepart_full = split(halves[1], b".");
    let time_parts = unpack(split(timepart_full[0], b":"), 3)?;
    for part in time_parts {
        fields.push(Value::int(parse_int(part)?));
    }
    let microseconds = if timepart_full.len() == 2 {
        // int('{:0<6.6}'.format(timepart_full[1].decode()))
        let text = engine::decode_text(timepart_full[1])?;
        let text: String = text.as_str().unwrap_or_default().chars().take(6).collect();
        let padded = format!("{text:0<6}");
        padded.trim().parse::<i64>().map_err(|_| {
            PyError::named(
                "ValueError",
                format!("invalid literal for int() with base 10: '{padded}'"),
            )
        })?
    } else {
        0
    };
    fields.push(Value::int(microseconds));
    let datetime = datetime_class(interp, "datetime")?;
    call(interp, datetime, &fields)
}
