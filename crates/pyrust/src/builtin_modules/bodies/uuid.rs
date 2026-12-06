// `uuid` module — 100% native Rust port of CPython 3.12.3's `Lib/uuid.py`
// (issues #3185, #3508); no Python source is injected.
//
// `Lib/uuid.py` is `SafeUUID` (a plain `enum.Enum`), the immutable `UUID`
// class (`__slots__ = ('int', 'is_safe', '__weakref__')`) and the `uuid1` /
// `uuid3` / `uuid4` / `uuid5` generators over `os.urandom`, `time`,
// `random` and `hashlib`.  Here every `UUID` instance carries an invisible
// native payload (`UuidState`: the 128-bit value as a `u128` plus the
// `is_safe` enum member), and every method, property and constructor
// branch is a port of its CPython counterpart with the same `TypeError` /
// `ValueError` messages.  `SafeUUID` is built with the real `enum` module
// (`type(...)` + `_simple_enum(Enum)`, exactly what `Lib/uuid.py` does) in
// `post_load_init`, together with the four `NAMESPACE_*` instances.
//
// Per-interpreter state lives in `gil_local!` cells: the module's `UUID`
// class / `SafeUUID.unknown` (so generators can build instances), the cached
// `getnode()` result (`_node`) and the `uuid1` monotonic `_last_timestamp`.
//
// Deliberate differences from CPython on this platform:
//  - `getnode()` has no hardware-address probing (CPython shells out to
//    `ifconfig` / `ip` / `UuidCreateSequential`); it always returns the
//    random 48-bit multicast-bit fallback of `_random_getnode()`, which is
//    CPython's own fallback when no getter succeeds (RFC 4122 section 4.5).
//  - There is no `uuid_generate_time_safe` binding, so `uuid1()` always
//    takes the pure-Python timestamp path and `is_safe` stays `unknown`.
//
// Reference: <https://docs.python.org/3/library/uuid.html>

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use num_bigint::BigInt;
use num_traits::{Signed, ToPrimitive};
use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::hashlib::{extract_hash_input, md5_digest, sha1_digest};
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::native_state::{
    has_native_state, set_native_state, with_native_state,
};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, extract_str_value, is_str_or_str_subclass,
    render_value_repr, value_type_name_str,
};
use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, PyModule, Value, ValueKind};

#[path = "uuid/docs.rs"]
mod docs;

type ClassRc = Rc<RefCell<PyClass>>;

const TYPE_NAME: &str = "UUID";

/// `RESERVED_NCS, RFC_4122, RESERVED_MICROSOFT, RESERVED_FUTURE`.
const RESERVED_NCS: &str = "reserved for NCS compatibility";
const RFC_4122: &str = "specified in RFC 4122";
const RESERVED_MICROSOFT: &str = "reserved for Microsoft compatibility";
const RESERVED_FUTURE: &str = "reserved for future definition";

/// `0x01b21dd213814000`: the number of 100-ns intervals between the UUID
/// epoch 1582-10-15 00:00:00 and the Unix epoch 1970-01-01 00:00:00.
const UUID_EPOCH_OFFSET: i128 = 0x01b2_1dd2_1381_4000;

/// The 128-bit value and `is_safe` member of one `UUID` instance.
struct UuidState {
    int: u128,
    is_safe: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: native generators have no module reference, yet they must build
//     instances of the module's `UUID` class (with `SafeUUID.unknown`), and
//     `uuid1` / `getnode` keep the module-level `_last_timestamp` / `_node`.
// (b) Every class generation is kept (a re-import after `del sys.modules[...]`
//     creates a new class); results use the newest one, like CPython's
//     module-global `UUID` lookup after a reload.
pyrust_core::gil_local! {
    static UUID_CLASSES: RefCell<Vec<(ClassRc, Value)>> = const { RefCell::new(Vec::new()) };
    static NODE: Cell<Option<u64>> = const { Cell::new(None) };
    static LAST_TIMESTAMP: Cell<Option<i128>> = const { Cell::new(None) };
}

fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

fn call(interp: &mut Interpreter, func: Value, args: Vec<Value>) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(func, &expanded)
}

fn call_builtin(interp: &mut Interpreter, name: &str, args: Vec<Value>) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let func = interp.get_attr(&builtins, name)?;
    call(interp, func, args)
}

fn module_attr(interp: &mut Interpreter, module: &str, name: &str) -> Result<Value> {
    let module = interp.load_module(module)?;
    interp.get_attr(&module, name)
}

fn uuid_class() -> Result<(ClassRc, Value)> {
    UUID_CLASSES
        .with(|classes| classes.borrow().last().cloned())
        .ok_or_else(|| PyError::runtime("uuid is not initialised".to_string()))
}

fn int_value(n: u128) -> Value {
    pyrust_core::value_from_bigint(BigInt::from(n))
}

/// A new `cls` instance holding `int` and `is_safe` verbatim.
fn new_instance(cls: &ClassRc, int: u128, is_safe: Value) -> Result<Value> {
    let instance = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&instance, UuidState { int, is_safe })?;
    Ok(instance)
}

/// `UUID(int=int)` of the module's `UUID` class.
fn make_uuid(int: u128) -> Result<Value> {
    let (cls, unknown) = uuid_class()?;
    new_instance(&cls, int, unknown)
}

fn unset_slot(value: &Value, name: &str) -> PyError {
    PyError::attribute_error(
        format!(
            "'{}' object has no attribute '{name}'",
            value_type_name_str(value)
        ),
        Some(name.to_string()),
        Some(value.clone()),
    )
}

/// The `(int, is_safe)` slots of a `UUID`; `AttributeError` when the slot
/// was never set (`UUID.__new__(UUID).int`).
fn state_of(value: &Value, slot: &str) -> Result<(u128, Value)> {
    if !has_native_state::<UuidState>(value) {
        return Err(unset_slot(value, slot));
    }
    with_native_state::<UuidState, _>(value, TYPE_NAME, |state| {
        Ok((state.int, state.is_safe.clone()))
    })
}

fn int_of(value: &Value, slot: &str) -> Result<u128> {
    state_of(value, slot).map(|(int, _)| int)
}

/// `isinstance(other, UUID)` followed by `other.int`.
fn other_int(value: &Value) -> Option<u128> {
    if !has_native_state::<UuidState>(value) {
        return None;
    }
    with_native_state::<UuidState, _>(value, TYPE_NAME, |state| Ok(state.int)).ok()
}

// ── Python-level helpers ─────────────────────────────────────────────────────

/// An `int` / `bool` / `int` subclass instance as a `BigInt`.
fn to_bigint(value: &Value) -> Option<BigInt> {
    match value.kind() {
        ValueKind::Bool(b) => Some(BigInt::from(u8::from(b))),
        ValueKind::Int(n) => Some(BigInt::from(n)),
        ValueKind::BigInt(b) => Some(b.clone()),
        ValueKind::PyInstance(_) => builtin_data_backing(value).and_then(|b| match b.kind() {
            ValueKind::Int(n) => Some(BigInt::from(n)),
            ValueKind::BigInt(b) => Some(b.clone()),
            _ => None,
        }),
        _ => None,
    }
}

fn is_none(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::None)
}

/// A bound optional argument, with Python `None` counted as not given.
fn given(value: Option<Value>) -> Option<Value> {
    value.filter(|v| !is_none(v))
}

/// `0 <= value < limit` on a value of unknown type.  A `float` that compares
/// in range raises CPython's later `TypeError` (the shift that packs the
/// field); the comparison of a non-number raises its comparison `TypeError`.
fn check_range(
    value: &Value,
    limit: &BigInt,
    out_of_range: impl FnOnce() -> PyError,
) -> Result<BigInt> {
    if let Some(n) = to_bigint(value) {
        if n.is_negative() || &n >= limit {
            return Err(out_of_range());
        }
        return Ok(n);
    }
    if let ValueKind::Float(f) = value.kind() {
        let high = limit.to_f64().unwrap_or(f64::INFINITY);
        if f.is_nan() || f < 0.0 || f >= high {
            return Err(out_of_range());
        }
        return Err(type_error(
            "unsupported operand type(s) for <<: 'float' and 'int'",
        ));
    }
    Err(type_error(format!(
        "'<=' not supported between instances of 'int' and '{}'",
        value_type_name_str(value)
    )))
}

fn bytes_of(value: &Value) -> Option<Vec<u8>> {
    match value.kind() {
        ValueKind::Bytes(rc) => Some(rc.as_ref().clone()),
        ValueKind::PyInstance(_) => builtin_data_backing(value).and_then(|b| match b.kind() {
            ValueKind::Bytes(rc) => Some(rc.as_ref().clone()),
            _ => None,
        }),
        _ => None,
    }
}

/// `len(value)`.
fn len_of(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    let n = call_builtin(interp, "len", vec![value.clone()])?;
    to_bigint(&n)
        .and_then(|n| n.to_i64())
        .ok_or_else(|| type_error("'len' returned a non-int"))
}

/// The big-endian value of 16 bytes.
fn int_from_16(bytes: &[u8]) -> u128 {
    let mut buf = [0u8; 16];
    buf.copy_from_slice(bytes);
    u128::from_be_bytes(buf)
}

/// `bytes[4-1::-1] + bytes[6-1:4-1:-1] + bytes[8-1:6-1:-1] + bytes[8:]`: the
/// first three fields byte-swapped (an involution).
fn swap_le(bytes: &[u8; 16]) -> [u8; 16] {
    let mut out = *bytes;
    out[0..4].reverse();
    out[4..6].reverse();
    out[6..8].reverse();
    out
}

/// `int.from_bytes(b)` after `isinstance(b, bytes)`'s `assert`.
fn bytes_arg(interp: &mut Interpreter, value: &Value, name: &str) -> Result<[u8; 16]> {
    if len_of(interp, value)? != 16 {
        return Err(value_error(format!("{name} is not a 16-char string")));
    }
    let Some(raw) = bytes_of(value) else {
        let repr = render_value_repr(interp, value)?;
        return Err(PyError::named("AssertionError", repr));
    };
    let mut out = [0u8; 16];
    out.copy_from_slice(&raw);
    Ok(out)
}

const FIELD_LIMITS: [(u32, &str); 6] = [
    (32, "a 32-bit"),
    (16, "a 16-bit"),
    (16, "a 16-bit"),
    (8, "an 8-bit"),
    (8, "an 8-bit"),
    (48, "a 48-bit"),
];

/// `UUID(fields=...)`'s six range checks and packing, over six Python values.
fn fields_to_int(values: &[Value]) -> Result<u128> {
    let mut parts = [0u128; 6];
    for (i, value) in values.iter().enumerate() {
        let (bits, need) = FIELD_LIMITS[i];
        let limit = BigInt::from(1u8) << bits;
        let n = check_range(value, &limit, || {
            value_error(format!("field {} out of range (need {need} value)", i + 1))
        })?;
        parts[i] = n.to_u128().unwrap_or(0);
    }
    let [
        time_low,
        time_mid,
        time_hi_version,
        clock_seq_hi_variant,
        clock_seq_low,
        node,
    ] = parts;
    let clock_seq = (clock_seq_hi_variant << 8) | clock_seq_low;
    Ok((time_low << 96) | (time_mid << 80) | (time_hi_version << 64) | (clock_seq << 48) | node)
}

/// `int &= ~(0xc000 << 48); int |= 0x8000 << 48; int &= ~(0xf000 << 64);
/// int |= version << 76`.
fn apply_version(int: u128, version: u8) -> u128 {
    let mut int = int;
    int &= !(0xc000u128 << 48);
    int |= 0x8000u128 << 48;
    int &= !(0xf000u128 << 64);
    int |= u128::from(version) << 76;
    int
}

/// `UUID.__init__`'s argument handling: the 128-bit value it would store.
fn construct(
    interp: &mut Interpreter,
    hex: Option<Value>,
    bytes: Option<Value>,
    bytes_le: Option<Value>,
    fields: Option<Value>,
    int: Option<Value>,
    version: Option<Value>,
) -> Result<u128> {
    let supplied = [&hex, &bytes, &bytes_le, &fields, &int]
        .iter()
        .filter(|v| v.is_some())
        .count();
    if supplied != 1 {
        return Err(type_error(
            "one of the hex, bytes, bytes_le, fields, or int arguments must be given",
        ));
    }
    let out_of_range = || value_error("int is out of range (need a 128-bit value)");
    let limit = BigInt::from(1u8) << 128u32;
    let mut value: u128 = 0;

    if let Some(hex) = &hex {
        if !is_str_or_str_subclass(hex) {
            // `bytes` / `bytearray` do have `replace`, which rejects the `str` pattern.
            if bytes_of(hex).is_some()
                || pyrust_builtins::bytearray::as_bytearray_snapshot(hex).is_some()
            {
                return Err(type_error("a bytes-like object is required, not 'str'"));
            }
            return Err(PyError::attribute_error(
                format!(
                    "'{}' object has no attribute 'replace'",
                    value_type_name_str(hex)
                ),
                Some("replace".to_string()),
                Some(hex.clone()),
            ));
        }
        let text = extract_str_value(hex)
            .replace("urn:", "")
            .replace("uuid:", "");
        let text = text.trim_matches(['{', '}']).replace('-', "");
        if text.chars().count() != 32 {
            return Err(value_error("badly formed hexadecimal UUID string"));
        }
        let parsed = call_builtin(interp, "int", vec![Value::string(text), Value::int(16)])?;
        let n = to_bigint(&parsed).ok_or_else(out_of_range)?;
        value = check_range(&pyrust_core::value_from_bigint(n), &limit, out_of_range)?
            .to_u128()
            .unwrap_or(0);
    }
    if let Some(bytes_le) = &bytes_le {
        let raw = bytes_arg(interp, bytes_le, "bytes_le")?;
        value = u128::from_be_bytes(swap_le(&raw));
    }
    if let Some(bytes) = &bytes {
        value = u128::from_be_bytes(bytes_arg(interp, bytes, "bytes")?);
    }
    if let Some(fields) = &fields {
        if len_of(interp, fields)? != 6 {
            return Err(value_error("fields is not a 6-tuple"));
        }
        let items = interp.collect_iterable(fields)?;
        if items.len() != 6 {
            return Err(value_error("fields is not a 6-tuple"));
        }
        value = fields_to_int(&items)?;
    }
    if let Some(int) = &int {
        value = check_range(int, &limit, out_of_range)?
            .to_u128()
            .unwrap_or(0);
    }
    if let Some(version) = &version {
        let n = match (to_bigint(version), version.kind()) {
            (Some(n), _) => n,
            // A float in range passes the check and then fails on `version << 76`.
            (None, ValueKind::Float(f)) if (1.0..=5.0).contains(&f) => {
                return Err(type_error(
                    "unsupported operand type(s) for <<: 'float' and 'int'",
                ));
            }
            (None, ValueKind::Float(_)) => BigInt::from(0),
            (None, _) => {
                return Err(type_error(format!(
                    "'<=' not supported between instances of 'int' and '{}'",
                    value_type_name_str(version)
                )));
            }
        };
        let Some(v) = n.to_u8().filter(|v| (1..=5).contains(v)) else {
            return Err(value_error("illegal version number"));
        };
        value = apply_version(value, v);
    }
    Ok(value)
}

// ── Formatting ───────────────────────────────────────────────────────────────

/// `'%032x' % int` grouped as `8-4-4-4-12`.
fn format_uuid(int: u128) -> String {
    let hex = format!("{int:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

fn variant_of(int: u128) -> &'static str {
    if int & (0x8000u128 << 48) == 0 {
        RESERVED_NCS
    } else if int & (0x4000u128 << 48) == 0 {
        RFC_4122
    } else if int & (0x2000u128 << 48) == 0 {
        RESERVED_MICROSOFT
    } else {
        RESERVED_FUTURE
    }
}

/// `str(self)` through the interpreter (a subclass may override `__str__`).
fn str_of(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let text = call_builtin(interp, "str", vec![value.clone()])?;
    Ok(extract_str_value(&text))
}

// ── Argument plumbing ────────────────────────────────────────────────────────

const INIT: Sig = Sig {
    qualname: "UUID.__init__",
    params: &[
        "self", "hex", "bytes", "bytes_le", "fields", "int", "version",
    ],
    defaults: 6,
    kwonly: &["is_safe"],
    var_kw: false,
};
const SETATTR: Sig = Sig {
    qualname: "UUID.__setattr__",
    params: &["self", "name", "value"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const SETSTATE: Sig = Sig {
    qualname: "UUID.__setstate__",
    params: &["self", "state"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const UUID1: Sig = Sig {
    qualname: "uuid1",
    params: &["node", "clock_seq"],
    defaults: 2,
    kwonly: &[],
    var_kw: false,
};
const UUID3: Sig = Sig {
    qualname: "uuid3",
    params: &["namespace", "name"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const UUID4: Sig = Sig {
    qualname: "uuid4",
    params: &[],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const UUID5: Sig = Sig {
    qualname: "uuid5",
    params: &["namespace", "name"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const MAIN: Sig = Sig {
    qualname: "main",
    params: &[],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const GETNODE: Sig = Sig {
    qualname: "getnode",
    params: &[],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};
const RANDOM_GETNODE: Sig = Sig {
    qualname: "_random_getnode",
    params: &[],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

/// Bind `def m(self)` and return `self`.
fn this(qualname: &'static str, args: &[ExpandedCallArg]) -> Result<Value> {
    if let [only] = args
        && only.name.is_none()
    {
        return Ok(only.value.clone());
    }
    let sig = Sig {
        qualname,
        params: &["self"],
        defaults: 0,
        kwonly: &[],
        var_kw: false,
    };
    let mut bound = bind(&sig, args)?;
    Ok(bound.take_or_none(0))
}

/// Bind `def m(self, other)`.
fn this_and_other(qualname: &'static str, args: &[ExpandedCallArg]) -> Result<(Value, Value)> {
    if let [a, b] = args
        && a.name.is_none()
        && b.name.is_none()
    {
        return Ok((a.value.clone(), b.value.clone()));
    }
    let sig = Sig {
        qualname,
        params: &["self", "other"],
        defaults: 0,
        kwonly: &[],
        var_kw: false,
    };
    let mut bound = bind(&sig, args)?;
    Ok((bound.take_or_none(0), bound.take_or_none(1)))
}

/// A property getter: `self.<slot>` mapped through `f`.
fn getter(
    qualname: &'static str,
    slot: &str,
    args: &[ExpandedCallArg],
    f: impl FnOnce(u128) -> Value,
) -> Result<Value> {
    let this = this(qualname, args)?;
    Ok(f(int_of(&this, slot)?))
}

fn compare(
    qualname: &'static str,
    args: &[ExpandedCallArg],
    op: impl FnOnce(u128, u128) -> bool,
) -> Result<Value> {
    let (this, other) = this_and_other(qualname, args)?;
    let a = int_of(&this, "int")?;
    match other_int(&other) {
        Some(b) => Ok(Value::bool_(op(a, b))),
        None => Ok(Value::not_implemented()),
    }
}

// ── Generators ───────────────────────────────────────────────────────────────

/// `_random_getnode()`: a random 48-bit node with the multicast bit set.
fn random_node() -> Result<u64> {
    let raw = crate::builtin_modules::_random::urandom(6)?;
    let mut buf = [0u8; 8];
    buf[2..].copy_from_slice(&raw);
    Ok(u64::from_be_bytes(buf) | (1 << 40))
}

fn node_value() -> Result<u64> {
    if let Some(node) = NODE.with(Cell::get) {
        return Ok(node);
    }
    let node = random_node()?;
    NODE.with(|cell| cell.set(Some(node)));
    Ok(node)
}

/// `bytes(name, 'utf-8')` for `str` names.
fn name_bytes(interp: &mut Interpreter, name: Value) -> Result<Value> {
    if is_str_or_str_subclass(&name) {
        return call_builtin(interp, "bytes", vec![name, Value::string("utf-8")]);
    }
    Ok(name)
}

/// `hash(namespace.bytes + name)` input of `uuid3` / `uuid5`.
fn namespaced_input(interp: &mut Interpreter, namespace: &Value, name: Value) -> Result<Vec<u8>> {
    let name = name_bytes(interp, name)?;
    let ns_bytes = interp.get_attr(namespace, "bytes")?;
    let joined = interp.eval_binary(ns_bytes, BinaryOp::Add, name)?;
    extract_hash_input(&joined)
}

fn from_digest(digest: &[u8], version: u8) -> Result<Value> {
    make_uuid(apply_version(int_from_16(&digest[..16]), version))
}

fn uuid1_impl(
    interp: &mut Interpreter,
    node: Option<Value>,
    clock_seq: Option<Value>,
) -> Result<Value> {
    let time_ns = module_attr(interp, "time", "time_ns")?;
    let nanoseconds = call(interp, time_ns, Vec::new())?;
    let nanoseconds = to_bigint(&nanoseconds)
        .and_then(|n| n.to_i128())
        .ok_or_else(|| type_error("time.time_ns() returned a non-int"))?;
    let mut timestamp = nanoseconds.div_euclid(100) + UUID_EPOCH_OFFSET;
    if let Some(last) = LAST_TIMESTAMP.with(Cell::get)
        && timestamp <= last
    {
        timestamp = last + 1;
    }
    LAST_TIMESTAMP.with(|cell| cell.set(Some(timestamp)));
    let clock_seq = match clock_seq {
        Some(value) => value,
        None => {
            let getrandbits = module_attr(interp, "random", "getrandbits")?;
            call(interp, getrandbits, vec![Value::int(14)])?
        }
    };
    let clock_seq = to_bigint(&clock_seq).ok_or_else(|| {
        type_error(format!(
            "unsupported operand type(s) for &: '{}' and 'int'",
            value_type_name_str(&clock_seq)
        ))
    })?;
    let low_mask = BigInt::from(0xffu32);
    let hi_mask = BigInt::from(0x3fu32);
    let clock_seq_low = &clock_seq & &low_mask;
    let clock_seq_hi_variant = (&clock_seq >> 8u32) & &hi_mask;
    let node = match node {
        Some(node) => node,
        None => Value::int(node_value()? as i64),
    };
    let fields = [
        Value::int((timestamp & 0xffff_ffff) as i64),
        Value::int(((timestamp >> 32) & 0xffff) as i64),
        Value::int(((timestamp >> 48) & 0x0fff) as i64),
        pyrust_core::value_from_bigint(clock_seq_hi_variant),
        pyrust_core::value_from_bigint(clock_seq_low),
        node,
    ];
    make_uuid(apply_version(fields_to_int(&fields)?, 1))
}

fn main_impl(interp: &mut Interpreter) -> Result<Value> {
    use crate::builtin_modules::cli_support::{Parser, field, print, text};

    let uuid_mod = interp.load_module("uuid")?;
    let choices = Value::list(vec![
        text("uuid1"),
        text("uuid3"),
        text("uuid4"),
        text("uuid5"),
    ]);

    let parser = Parser::new(
        interp,
        &[(
            "description",
            text("Generates a uuid using the selected uuid function."),
        )],
    )?;
    parser.add(
        interp,
        &["-u", "--uuid"],
        &[
            ("choices", choices),
            ("default", text("uuid4")),
            (
                "help",
                text(
                    "The function to use to generate the uuid. \
                     By default uuid4 function is used.",
                ),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-n", "--namespace"],
        &[(
            "help",
            text(
                "The namespace is a UUID, or '@ns' where 'ns' is a \
                 well-known predefined UUID addressed by namespace name. \
                 Such as @dns, @url, @oid, and @x500. \
                 Only required for uuid3/uuid5 functions.",
            ),
        )],
    )?;
    parser.add(
        interp,
        &["-N", "--name"],
        &[(
            "help",
            text(
                "The name used as part of generating the uuid. \
                 Only required for uuid3/uuid5 functions.",
            ),
        )],
    )?;

    let args = parser.parse(interp, None)?;
    let uuid_name_val = field(interp, &args, "uuid")?;
    let uuid_name = str_of(interp, &uuid_name_val)?;
    let uuid_func = interp.get_attr(&uuid_mod, &uuid_name)?;
    let namespace = field(interp, &args, "namespace")?;
    let name = field(interp, &args, "name")?;

    if matches!(uuid_name.as_str(), "uuid3" | "uuid5") {
        if !interp.truthy_value(&namespace)? || !interp.truthy_value(&name)? {
            return parser.error(
                interp,
                &format!(
                    "Incorrect number of arguments. \
                     {uuid_name} requires a namespace and a name. \
                     Run 'python -m uuid -h' for more information."
                ),
            );
        }
        let ns_val = match namespace.as_str() {
            Some("@dns") => interp.get_attr(&uuid_mod, "NAMESPACE_DNS")?,
            Some("@url") => interp.get_attr(&uuid_mod, "NAMESPACE_URL")?,
            Some("@oid") => interp.get_attr(&uuid_mod, "NAMESPACE_OID")?,
            Some("@x500") => interp.get_attr(&uuid_mod, "NAMESPACE_X500")?,
            _ => {
                let uuid_cls = interp.get_attr(&uuid_mod, "UUID")?;
                call(interp, uuid_cls, vec![namespace])?
            }
        };
        let result = call(interp, uuid_func, vec![ns_val, name])?;
        print(interp, &[result])?;
    } else {
        let result = call(interp, uuid_func, Vec::new())?;
        print(interp, &[result])?;
    }
    Ok(Value::none())
}

/// Post-import hook: build `SafeUUID`, link the `UUID` class and create the
/// `NAMESPACE_*` constants.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // `from enum import Enum, _simple_enum`
    let enum_mod = interp.load_module("enum")?;
    let enum_cls = interp.get_attr(&enum_mod, "Enum")?;
    let simple_enum = interp.get_attr(&enum_mod, "_simple_enum")?;

    // `@_simple_enum(Enum) class SafeUUID: safe = 0; unsafe = -1; unknown = None`
    let namespace = Value::dict(PyDict::default());
    for (key, value) in [
        ("__module__", Value::string("uuid")),
        ("__qualname__", Value::string("SafeUUID")),
        ("safe", Value::int(0)),
        ("unsafe", Value::int(-1)),
        ("unknown", Value::none()),
    ] {
        interp.dict_set_value(&namespace, Value::string(key), value)?;
    }
    let plain = call_builtin(
        interp,
        "type",
        vec![
            Value::string("SafeUUID"),
            Value::tuple(Vec::new()),
            namespace,
        ],
    )?;
    let decorator = call(interp, simple_enum, vec![enum_cls.clone()])?;
    let safe_uuid = call(interp, decorator, vec![plain])?;
    let unknown = interp.get_attr(&safe_uuid, "unknown")?;

    let uuid_cls = match module.borrow().attrs.get("UUID").map(Value::kind) {
        Some(ValueKind::PyClass(class)) => Rc::clone(class),
        _ => return Err(PyError::runtime("uuid: missing UUID".to_string())),
    };
    {
        let mut class = uuid_cls.borrow_mut();
        class.slots = Some(
            ["int", "is_safe", "__weakref__"]
                .into_iter()
                .map(str::to_string)
                .collect(),
        );
        class.bump_mutation_version();
    }
    UUID_CLASSES.with(|classes| {
        classes
            .borrow_mut()
            .push((Rc::clone(&uuid_cls), unknown.clone()))
    });

    let os = interp.load_module("os")?;
    let sys = interp.load_module("sys")?;
    let builtins = interp.load_module("builtins")?;
    let int_type = interp.get_attr(&builtins, "int")?;
    let bytes_type = interp.get_attr(&builtins, "bytes")?;

    let mut namespaces = Vec::new();
    for (name, int) in [
        (
            "NAMESPACE_DNS",
            0x6ba7_b810_9dad_11d1_80b4_00c0_4fd4_30c8u128,
        ),
        ("NAMESPACE_URL", 0x6ba7_b811_9dad_11d1_80b4_00c0_4fd4_30c8),
        ("NAMESPACE_OID", 0x6ba7_b812_9dad_11d1_80b4_00c0_4fd4_30c8),
        ("NAMESPACE_X500", 0x6ba7_b814_9dad_11d1_80b4_00c0_4fd4_30c8),
    ] {
        namespaces.push((name, new_instance(&uuid_cls, int, unknown.clone())?));
    }

    let mut module = module.borrow_mut();
    for (name, value) in [
        ("os", os),
        ("sys", sys),
        ("Enum", enum_cls),
        ("int_", int_type),
        ("bytes_", bytes_type),
        ("SafeUUID", safe_uuid),
    ] {
        module.attrs.insert(name.to_string(), value);
    }
    for (name, value) in namespaces {
        module.attrs.insert(name.to_string(), value);
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__author__" => Value::string("Ka-Ping Yee <ping@zesty.ca>"),
        "RESERVED_NCS" => Value::string(RESERVED_NCS),
        "RFC_4122" => Value::string(RFC_4122),
        "RESERVED_MICROSOFT" => Value::string(RESERVED_MICROSOFT),
        "RESERVED_FUTURE" => Value::string(RESERVED_FUTURE),
    }

    /// Get the hardware address as a 48-bit positive integer.
    fn getnode(args) -> Result<Value> {
        bind(&GETNODE, args)?;
        let _ = _interp;
        Ok(Value::int(node_value()? as i64))
    }

    /// Get a random 48-bit node ID with the RFC 4122 multicast bit set.
    fn _random_getnode(args) -> Result<Value> {
        bind(&RANDOM_GETNODE, args)?;
        let _ = _interp;
        Ok(Value::int(random_node()? as i64))
    }

    /// Generate a UUID from a host ID, sequence number, and the current time.
    fn uuid1(args) -> Result<Value> {
        let mut bound = bind(&UUID1, args)?;
        let node = given(bound.take(0));
        let clock_seq = given(bound.take(1));
        uuid1_impl(_interp, node, clock_seq)
    }

    /// Generate a UUID from the MD5 hash of a namespace UUID and a name.
    fn uuid3(args) -> Result<Value> {
        let mut bound = bind(&UUID3, args)?;
        let namespace = bound.take_or_none(0);
        let name = bound.take_or_none(1);
        let input = namespaced_input(_interp, &namespace, name)?;
        from_digest(&md5_digest(&input), 3)
    }

    /// Generate a random UUID.
    fn uuid4(args) -> Result<Value> {
        bind(&UUID4, args)?;
        let _ = _interp;
        let raw = crate::builtin_modules::_random::urandom(16)?;
        make_uuid(apply_version(int_from_16(&raw), 4))
    }

    /// Generate a UUID from the SHA-1 hash of a namespace UUID and a name.
    fn uuid5(args) -> Result<Value> {
        let mut bound = bind(&UUID5, args)?;
        let namespace = bound.take_or_none(0);
        let name = bound.take_or_none(1);
        let input = namespaced_input(_interp, &namespace, name)?;
        from_digest(&sha1_digest(&input), 5)
    }

    /// Run the uuid command line interface.
    fn main(args) -> Result<Value> {
        bind(&MAIN, args)?;
        main_impl(_interp)
    }

    class UUID {
        constants {
            "__doc__" => Value::string(docs::UUID_DOC),
            "__slots__" => Value::tuple(vec![
                Value::string("int"),
                Value::string("is_safe"),
                Value::string("__weakref__"),
            ]),
        }

        fn __init__(args) -> Result<Value> {
            let mut bound = bind(&INIT, args)?;
            let this = bound.take_or_none(0);
            let hex = given(bound.take(1));
            let bytes = given(bound.take(2));
            let bytes_le = given(bound.take(3));
            let fields = given(bound.take(4));
            let int = given(bound.take(5));
            let version = given(bound.take(6));
            let is_safe = match bound.take(7) {
                Some(is_safe) => is_safe,
                None => uuid_class()?.1,
            };
            let int = construct(_interp, hex, bytes, bytes_le, fields, int, version)?;
            set_native_state(&this, UuidState { int, is_safe })?;
            Ok(Value::none())
        }

        fn __getstate__(args) -> Result<Value> {
            let this = this("UUID.__getstate__", args)?;
            let (int, is_safe) = state_of(&this, "int")?;
            let state = Value::dict(PyDict::default());
            _interp.dict_set_value(&state, Value::string("int"), int_value(int))?;
            let unknown = uuid_class()?.1;
            if !is_safe.is_identical_to(&unknown) {
                let value = _interp.get_attr(&is_safe, "value")?;
                _interp.dict_set_value(&state, Value::string("is_safe"), value)?;
            }
            Ok(state)
        }

        fn __setstate__(args) -> Result<Value> {
            let mut bound = bind(&SETSTATE, args)?;
            let this = bound.take_or_none(0);
            let state = bound.take_or_none(1);
            let int = crate::builtin_modules::operator::getitem_value(
                _interp,
                state.clone(),
                Value::string("int"),
            )?;
            let int = to_bigint(&int)
                .and_then(|n| n.to_u128())
                .ok_or_else(|| value_error("int is out of range (need a 128-bit value)"))?;
            let is_safe = match crate::builtin_modules::operator::getitem_value(
                _interp,
                state,
                Value::string("is_safe"),
            ) {
                Ok(raw) => {
                    let safe_uuid = module_attr(_interp, "uuid", "SafeUUID")?;
                    call(_interp, safe_uuid, vec![raw])?
                }
                Err(err) if err.class_name_is("KeyError") => uuid_class()?.1,
                Err(err) => return Err(err),
            };
            set_native_state(&this, UuidState { int, is_safe })?;
            Ok(Value::none())
        }

        fn __eq__(args) -> Result<Value> {
            compare("UUID.__eq__", args, |a, b| a == b)
        }

        fn __lt__(args) -> Result<Value> {
            compare("UUID.__lt__", args, |a, b| a < b)
        }

        fn __gt__(args) -> Result<Value> {
            compare("UUID.__gt__", args, |a, b| a > b)
        }

        fn __le__(args) -> Result<Value> {
            compare("UUID.__le__", args, |a, b| a <= b)
        }

        fn __ge__(args) -> Result<Value> {
            compare("UUID.__ge__", args, |a, b| a >= b)
        }

        fn __hash__(args) -> Result<Value> {
            getter("UUID.__hash__", "int", args, |int| {
                // `hash(int)`: reduction modulo the 2**61 - 1 Mersenne prime.
                Value::int((int % ((1u128 << 61) - 1)) as i64)
            })
        }

        fn __int__(args) -> Result<Value> {
            getter("UUID.__int__", "int", args, int_value)
        }

        fn __repr__(args) -> Result<Value> {
            let this = this("UUID.__repr__", args)?;
            let name = match this.kind() {
                ValueKind::PyInstance(instance) => instance.borrow().class.borrow().name.clone(),
                _ => TYPE_NAME.to_string(),
            };
            let text = str_of(_interp, &this)?;
            let quoted = render_value_repr(_interp, &Value::string(text))?;
            Ok(Value::string(format!("{name}({quoted})")))
        }

        fn __setattr__(args) -> Result<Value> {
            bind(&SETATTR, args)?;
            let _ = _interp;
            Err(type_error("UUID objects are immutable"))
        }

        fn __str__(args) -> Result<Value> {
            getter("UUID.__str__", "int", args, |int| {
                Value::string(format_uuid(int))
            })
        }

        #[getter]
        fn int(args) -> Result<Value> {
            getter("UUID.int", "int", args, int_value)
        }

        #[getter]
        fn is_safe(args) -> Result<Value> {
            let this = this("UUID.is_safe", args)?;
            Ok(state_of(&this, "is_safe")?.1)
        }

        #[getter]
        fn bytes(args) -> Result<Value> {
            getter("UUID.bytes", "int", args, |int| {
                Value::bytes(int.to_be_bytes().to_vec())
            })
        }

        #[getter]
        fn bytes_le(args) -> Result<Value> {
            getter("UUID.bytes_le", "int", args, |int| {
                Value::bytes(swap_le(&int.to_be_bytes()).to_vec())
            })
        }

        #[getter]
        fn fields(args) -> Result<Value> {
            getter("UUID.fields", "int", args, |int| {
                Value::tuple(vec![
                    Value::int((int >> 96) as i64),
                    Value::int(((int >> 80) & 0xffff) as i64),
                    Value::int(((int >> 64) & 0xffff) as i64),
                    Value::int(((int >> 56) & 0xff) as i64),
                    Value::int(((int >> 48) & 0xff) as i64),
                    Value::int((int & 0xffff_ffff_ffff) as i64),
                ])
            })
        }

        #[getter]
        fn time_low(args) -> Result<Value> {
            getter("UUID.time_low", "int", args, |int| Value::int((int >> 96) as i64))
        }

        #[getter]
        fn time_mid(args) -> Result<Value> {
            getter("UUID.time_mid", "int", args, |int| {
                Value::int(((int >> 80) & 0xffff) as i64)
            })
        }

        #[getter]
        fn time_hi_version(args) -> Result<Value> {
            getter("UUID.time_hi_version", "int", args, |int| {
                Value::int(((int >> 64) & 0xffff) as i64)
            })
        }

        #[getter]
        fn clock_seq_hi_variant(args) -> Result<Value> {
            getter("UUID.clock_seq_hi_variant", "int", args, |int| {
                Value::int(((int >> 56) & 0xff) as i64)
            })
        }

        #[getter]
        fn clock_seq_low(args) -> Result<Value> {
            getter("UUID.clock_seq_low", "int", args, |int| {
                Value::int(((int >> 48) & 0xff) as i64)
            })
        }

        #[getter]
        fn time(args) -> Result<Value> {
            getter("UUID.time", "int", args, |int| {
                let time_low = int >> 96;
                let time_mid = (int >> 80) & 0xffff;
                let time_hi_version = (int >> 64) & 0xffff;
                Value::int((((time_hi_version & 0x0fff) << 48) | (time_mid << 32) | time_low) as i64)
            })
        }

        #[getter]
        fn clock_seq(args) -> Result<Value> {
            getter("UUID.clock_seq", "int", args, |int| {
                let hi_variant = (int >> 56) & 0xff;
                let low = (int >> 48) & 0xff;
                Value::int((((hi_variant & 0x3f) << 8) | low) as i64)
            })
        }

        #[getter]
        fn node(args) -> Result<Value> {
            getter("UUID.node", "int", args, |int| {
                Value::int((int & 0xffff_ffff_ffff) as i64)
            })
        }

        #[getter]
        fn hex(args) -> Result<Value> {
            getter("UUID.hex", "int", args, |int| {
                Value::string(format!("{int:032x}"))
            })
        }

        #[getter]
        fn urn(args) -> Result<Value> {
            let this = this("UUID.urn", args)?;
            int_of(&this, "int")?;
            let text = str_of(_interp, &this)?;
            Ok(Value::string(format!("urn:uuid:{text}")))
        }

        #[getter]
        fn variant(args) -> Result<Value> {
            getter("UUID.variant", "int", args, |int| {
                Value::string(variant_of(int))
            })
        }

        #[getter]
        fn version(args) -> Result<Value> {
            getter("UUID.version", "int", args, |int| {
                // The version bits are only meaningful for RFC 4122 UUIDs.
                if variant_of(int) == RFC_4122 {
                    Value::int(((int >> 76) & 0xf) as i64)
                } else {
                    Value::none()
                }
            })
        }
    }
}
