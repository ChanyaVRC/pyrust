// `marshal` module — 100% native Rust implementation of Python 3.12's `marshal`
// module with CPython binary wire-format compatibility across versions 0–4
// (issue #3246).
//
// Supports: `version = 4`, `dumps`, `loads`, `dump`, `load` for `None`,
// `False`, `True`, `StopIteration`, `Ellipsis`, `int` (32-bit `TYPE_INT` &
// bigint `TYPE_LONG`), `float` (`TYPE_FLOAT` & `TYPE_BINARY_FLOAT`), `complex`
// (`TYPE_COMPLEX` & `TYPE_BINARY_COMPLEX`), `bytes` / `bytearray` /
// `memoryview`, `str` (ASCII / UTF-8 / interned / short), `tuple` (full &
// small), `list`, `dict`, `set`, `frozenset`, `FLAG_REF` / `TYPE_REF`
// reference interning (v3/v4), and `CodeType` objects (CPython 3.12 layout).
//
// `dumps` reproduces CPython's bytes for the objects whose sharing the object
// graph decides: `FLAG_REF` goes on constants (numbers, strings, bytes), on
// interned strings (`TYPE_INTERNED` / `TYPE_SHORT_ASCII_INTERNED` for
// identifier-like text) and on any container the graph reaches twice, and a
// later mention is a `TYPE_REF`. CPython also skips the flag of an object
// only its container holds (`Py_REFCNT(v) == 1`), which PyRust's temporaries
// make unobservable; there a container is flagged when it is the object
// `dumps()` was given or is reached twice, and not otherwise.
//
// Reference: <https://docs.python.org/3.12/library/marshal.html>

use std::collections::HashMap;
use std::rc::Rc;

use num_bigint::{BigInt, Sign};
use num_traits::ToPrimitive;
use pyrust_builtins::code::{
    CodeBuild, CodeState, PYRUST_CO_CODE_TOKEN_LEN, is_code, is_pyrust_co_code_token,
    with_code_state_ref,
};
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyBytesLike, PyIndex, PyValue};
use crate::interpreter::compile_origin::CompileOrigin;
use crate::interpreter::{
    ExpandedCallArg, Interpreter, key_to_value, lookup_exc_class, value_type_name_str,
};
use crate::value::{PyDict, PySet, Value, ValueKind};

const MARSHAL_VERSION: i64 = 4;
const MAX_MARSHAL_STACK_DEPTH: usize = 2000;

// ── CPython 3.12 marshal type tags ───────────────────────────────────────────

const FLAG_REF: u8 = 0x80;

const TYPE_NULL: u8 = b'0';
const TYPE_NONE: u8 = b'N';
const TYPE_FALSE: u8 = b'F';
const TYPE_TRUE: u8 = b'T';
const TYPE_STOPITER: u8 = b'S';
const TYPE_ELLIPSIS: u8 = b'.';
const TYPE_INT: u8 = b'i';
const TYPE_INT64: u8 = b'I';
const TYPE_FLOAT: u8 = b'f';
const TYPE_BINARY_FLOAT: u8 = b'g';
const TYPE_COMPLEX: u8 = b'x';
const TYPE_BINARY_COMPLEX: u8 = b'y';
const TYPE_LONG: u8 = b'l';
const TYPE_STRING: u8 = b's';
const TYPE_INTERNED: u8 = b't';
const TYPE_REF: u8 = b'r';
const TYPE_TUPLE: u8 = b'(';
const TYPE_LIST: u8 = b'[';
const TYPE_DICT: u8 = b'{';
const TYPE_CODE: u8 = b'c';
const TYPE_UNICODE: u8 = b'u';
const TYPE_SET: u8 = b'<';
const TYPE_FROZENSET: u8 = b'>';
const TYPE_ASCII: u8 = b'a';
const TYPE_ASCII_INTERNED: u8 = b'A';
const TYPE_SMALL_TUPLE: u8 = b')';
const TYPE_SHORT_ASCII: u8 = b'z';
const TYPE_SHORT_ASCII_INTERNED: u8 = b'Z';
const TYPE_STRINGREF: u8 = b'R';

// CPython 3.12 `co_localspluskinds` bit flags (`Include/internal/pycore_code.h`).
const CO_FAST_LOCAL: u8 = 0x20;
const CO_FAST_CELL: u8 = 0x40;
const CO_FAST_FREE: u8 = 0x80;

// ── Encoder ──────────────────────────────────────────────────────────────────

#[derive(Hash, PartialEq, Eq)]
enum RefKey {
    ObjId(i64),
    Int(i64),
    BigInt(BigInt),
    Float(u64),
    Complex(u64, u64),
    Str(String),
    /// The empty and the one-byte `bytes` objects are shared singletons.
    SmallBytes(Vec<u8>),
    /// The empty tuple is a single shared object.
    EmptyTuple,
}

/// How the sharing of the object being written is decided. CPython's `w_ref`
/// skips the `FLAG_REF` of an object nothing but its container refers to
/// (`Py_REFCNT(v) == 1`); PyRust's own temporaries inflate reference counts,
/// so a container is told shared by how often the graph reaches it instead.
#[derive(Clone, Copy)]
enum RefMode {
    /// The object `dumps()` / `dump()` was given: a caller holds it as well.
    Top,
    /// An item of a container: shared only when the graph reaches it twice.
    Nested,
    /// Kept alive elsewhere (the names of a code object).
    Shared,
}

/// Whether CPython's compiler interns the string constant `s`
/// (`all_name_chars`: ASCII letters, digits and underscore only).
fn is_interned_const(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

struct MarshalWriter {
    buf: Vec<u8>,
    version: i64,
    depth: usize,
    refs: HashMap<RefKey, u32>,
    /// Keep every ref-tracked value alive until marshaling completes so that
    /// temporary allocations (e.g. inside `write_code_object`) cannot be freed
    /// and have their heap address / `ObjId` recycled by a later allocation.
    pinned: Vec<Value>,
    /// How often the object graph reaches each container (by identity).
    reach: HashMap<i64, u32>,
    scan_depth: usize,
}

impl MarshalWriter {
    fn new(version: i64) -> Self {
        Self {
            buf: Vec::with_capacity(64),
            version,
            depth: 0,
            refs: HashMap::new(),
            pinned: Vec::new(),
            reach: HashMap::new(),
            scan_depth: 0,
        }
    }

    fn write_u8(&mut self, b: u8) {
        self.buf.push(b);
    }

    fn write_u16_le(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn write_i32_le(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn write_u32_le(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn write_f64_le(&mut self, v: f64) {
        // PyRust's NaNs carry boxing payload bits; CPython's are the quiet NaN.
        let bits = if v.is_nan() {
            0x7ff8_0000_0000_0000 | (u64::from(v.is_sign_negative()) << 63)
        } else {
            v.to_bits()
        };
        self.buf.extend_from_slice(&bits.to_le_bytes());
    }

    fn write_short_ascii_float(&mut self, f: f64) {
        let s = format_float_v0(f);
        let bytes = s.as_bytes();
        self.write_u8(bytes.len() as u8);
        self.buf.extend_from_slice(bytes);
    }

    /// CPython's `w_ref` (versions >= 3). An object that is not `shared` gets
    /// neither a flag nor a table slot. If the object's `key` was already
    /// written, emits `TYPE_REF` and returns `(true, 0)`. Otherwise reserves a
    /// ref slot and returns `(false, FLAG_REF)` to OR onto the type byte.
    fn try_write_ref(&mut self, val: &Value, key: Option<RefKey>, shared: bool) -> (bool, u8) {
        if self.version < 3 {
            return (false, 0);
        }
        let Some(k) = key else {
            return (false, 0);
        };
        if !shared {
            return (false, 0);
        }
        if let Some(&idx) = self.refs.get(&k) {
            self.write_u8(TYPE_REF);
            self.write_u32_le(idx);
            return (true, 0);
        }
        let idx = self.refs.len() as u32;
        if matches!(k, RefKey::ObjId(_)) {
            self.pinned.push(val.clone());
        }
        self.refs.insert(k, idx);
        (false, FLAG_REF)
    }

    /// The table key of `val` and whether the object is shared whatever the
    /// graph looks like: constants (ints, floats, complex numbers, strings,
    /// bytes) and CPython's singletons sit in a code object's constants or an
    /// intern table, so a second mention is always a back-reference. Ints,
    /// floats and complex numbers are told apart by value, strings by content,
    /// the rest by identity (containers are shared by how often the graph
    /// reaches them, see [`MarshalWriter::scan`]).
    fn ref_key_for(val: &Value) -> Option<(RefKey, bool)> {
        match val.kind() {
            ValueKind::Int(n) => Some((RefKey::Int(n), true)),
            ValueKind::BigInt(bi) => Some((RefKey::BigInt(bi.clone()), true)),
            ValueKind::Float(f) => Some((RefKey::Float(f.to_bits()), true)),
            ValueKind::Complex(re, im) => Some((RefKey::Complex(re.to_bits(), im.to_bits()), true)),
            ValueKind::Str(s) => Some((RefKey::Str(s.to_owned()), true)),
            ValueKind::Bytes(b) if b.len() <= 1 => {
                Some((RefKey::SmallBytes(b.as_slice().to_vec()), true))
            }
            ValueKind::Tuple([]) => Some((RefKey::EmptyTuple, true)),
            ValueKind::Bytes(_) => val.object_id().as_int().map(|id| (RefKey::ObjId(id), true)),
            ValueKind::Tuple(_)
            | ValueKind::List(_)
            | ValueKind::Dict(_)
            | ValueKind::Set(_)
            | ValueKind::BuiltinObject { .. } => val
                .object_id()
                .as_int()
                .map(|id| (RefKey::ObjId(id), false)),
            _ => None,
        }
    }

    /// Count how often the graph below `val` reaches each container, so the
    /// writer knows which ones a second reference shares (`FLAG_REF`) before
    /// it writes the first. Children of an already counted container are
    /// not visited again, which also ends cycles.
    fn scan(&mut self, val: &Value) {
        stacker::maybe_grow(64 * 1024, 1024 * 1024, || self.scan_inner(val));
    }

    fn scan_inner(&mut self, val: &Value) {
        if self.scan_depth > MAX_MARSHAL_STACK_DEPTH {
            return;
        }
        let children: Vec<Value> = match val.kind() {
            ValueKind::Tuple(items) if !items.is_empty() => items.to_vec(),
            ValueKind::List(items) => items.clone(),
            ValueKind::Dict(dict) => dict
                .iter()
                .flat_map(|(k, v)| [key_to_value(k.clone()), v.clone()])
                .collect(),
            ValueKind::Set(set) => set.iter().map(|k| key_to_value(k.clone())).collect(),
            ValueKind::BuiltinObject { .. } => match pyrust_builtins::frozenset::as_items(val) {
                Some(items) => items.iter().map(|k| key_to_value(k.clone())).collect(),
                None => Vec::new(),
            },
            _ => return,
        };
        let Some(id) = val.object_id().as_int() else {
            return;
        };
        let seen = self.reach.entry(id).or_insert(0);
        *seen += 1;
        if *seen > 1 {
            return;
        }
        // Keep the temporaries below alive: the writer must see the same
        // identities, not recycled addresses.
        self.pinned.push(val.clone());
        self.scan_depth += 1;
        for child in &children {
            self.scan_inner(child);
        }
        self.scan_depth -= 1;
        self.pinned.extend(children);
    }

    fn write_bigint_body(&mut self, bi: &BigInt) {
        let (sign, digits_u32) = bi.to_u32_digits();
        if sign == Sign::NoSign {
            self.write_i32_le(0);
            return;
        }
        // Convert base-2^32 little-endian digits to base-2^15 little-endian digits.
        let mut digits_15: Vec<u16> = Vec::new();
        let mut bit_buf: u64 = 0;
        let mut bit_count: u32 = 0;
        for &word in &digits_u32 {
            bit_buf |= (word as u64) << bit_count;
            bit_count += 32;
            while bit_count >= 15 {
                digits_15.push((bit_buf & 0x7FFF) as u16);
                bit_buf >>= 15;
                bit_count -= 15;
            }
        }
        if bit_buf > 0 {
            digits_15.push(bit_buf as u16);
        }
        while digits_15.last() == Some(&0) {
            digits_15.pop();
        }
        let count = digits_15.len() as i32;
        let signed_count = if sign == Sign::Minus { -count } else { count };
        self.write_i32_le(signed_count);
        for d in digits_15 {
            self.write_u16_le(d);
        }
    }

    fn write_str_val(&mut self, s: &str, flag: u8) {
        let bytes = s.as_bytes();
        let interned = s.is_ascii() && is_interned_const(s);
        if self.version >= 4 && s.is_ascii() {
            if bytes.len() < 256 {
                let tag = if interned {
                    TYPE_SHORT_ASCII_INTERNED
                } else {
                    TYPE_SHORT_ASCII
                };
                self.write_u8(tag | flag);
                self.write_u8(bytes.len() as u8);
            } else {
                let tag = if interned {
                    TYPE_ASCII_INTERNED
                } else {
                    TYPE_ASCII
                };
                self.write_u8(tag | flag);
                self.write_u32_le(bytes.len() as u32);
            }
            self.buf.extend_from_slice(bytes);
        } else {
            let tag = if self.version >= 3 && interned {
                TYPE_INTERNED
            } else {
                TYPE_UNICODE
            };
            self.write_u8(tag | flag);
            self.write_u32_le(bytes.len() as u32);
            self.buf.extend_from_slice(bytes);
        }
    }

    fn write_code_object(&mut self, cs: &CodeState, flag: u8) -> Result<()> {
        self.write_u8(TYPE_CODE | flag);
        self.write_i32_le(cs.argcount as i32);
        self.write_i32_le(cs.posonlyargcount as i32);
        self.write_i32_le(cs.kwonlyargcount as i32);
        self.write_i32_le(cs.stacksize as i32);
        self.write_i32_le(cs.flags as i32);

        // co_code: a PyRust token resolves only inside this process, so a
        // `compile()` result also carries what it was compiled from (#4345).
        let mut co_code = cs.code_bytes.clone();
        if is_pyrust_co_code_token(&co_code)
            && let Some(payload) = cs
                .exec_meta
                .as_ref()
                .and_then(|meta| meta.downcast_ref::<crate::interpreter::CodeState>())
                .and_then(|state| state.origin.as_ref())
                .and_then(|origin| origin.encode())
        {
            co_code.extend_from_slice(&payload);
        }
        self.write_object(&Value::bytes(co_code))?;
        // co_consts
        self.write_object(&cs.consts)?;
        // co_names
        self.write_object(&cs.names)?;

        // co_localsplusnames + co_localspluskinds (CPython 3.11+ / 3.12 layout).
        let (lp_names, lp_kinds) = build_localsplus(cs);
        self.write_object(&Value::tuple(lp_names))?;
        self.write_object(&Value::bytes(lp_kinds))?;

        // co_filename, co_name, co_qualname
        self.write_object_as(&Value::string(&cs.filename), RefMode::Shared)?;
        self.write_object_as(&Value::string(&cs.name), RefMode::Shared)?;
        self.write_object_as(&Value::string(&cs.qualname), RefMode::Shared)?;

        // co_firstlineno
        self.write_i32_le(cs.firstlineno as i32);
        // co_linetable, co_exceptiontable
        self.write_object(&Value::bytes(cs.linetable.clone()))?;
        self.write_object(&Value::bytes(cs.exceptiontable.clone()))?;
        Ok(())
    }

    fn write_object(&mut self, val: &Value) -> Result<()> {
        self.write_object_as(val, RefMode::Nested)
    }

    fn write_object_as(&mut self, val: &Value, mode: RefMode) -> Result<()> {
        stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            self.write_object_inner(val, mode)
        })
    }

    fn write_object_inner(&mut self, val: &Value, mode: RefMode) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_MARSHAL_STACK_DEPTH {
            self.depth -= 1;
            return Err(PyError::named(
                "ValueError",
                "object too deeply nested to marshal",
            ));
        }
        let res = self.write_object_body(val, mode);
        self.depth -= 1;
        res
    }

    fn write_object_body(&mut self, val: &Value, mode: RefMode) -> Result<()> {
        // Singletons (never tracked in refs table).
        match val.kind() {
            ValueKind::None => {
                self.write_u8(TYPE_NONE);
                return Ok(());
            }
            ValueKind::Bool(false) => {
                self.write_u8(TYPE_FALSE);
                return Ok(());
            }
            ValueKind::Bool(true) => {
                self.write_u8(TYPE_TRUE);
                return Ok(());
            }
            ValueKind::Ellipsis => {
                self.write_u8(TYPE_ELLIPSIS);
                return Ok(());
            }
            ValueKind::PyClass(cls) => {
                if let Some(stop_cls) = lookup_exc_class("StopIteration")
                    && Rc::ptr_eq(cls, &stop_cls)
                {
                    self.write_u8(TYPE_STOPITER);
                    return Ok(());
                }
                return Err(PyError::named("ValueError", "unmarshallable object"));
            }
            _ => {}
        }

        // Check reference interning (versions >= 3).
        // Avoid interning empty tuple or unhashable types only when unmarshallable.
        let can_marshal = is_marshallable(val);
        if !can_marshal {
            return Err(PyError::named("ValueError", "unmarshallable object"));
        }

        let (key, singleton) = match Self::ref_key_for(val) {
            Some((key, singleton)) => (Some(key), singleton),
            None => (None, false),
        };
        let shared = singleton
            || match mode {
                RefMode::Top | RefMode::Shared => true,
                RefMode::Nested => match &key {
                    Some(RefKey::ObjId(id)) => self.reach.get(id).is_some_and(|&n| n > 1),
                    _ => false,
                },
            };
        let (already_ref, flag) = self.try_write_ref(val, key, shared);
        if already_ref {
            return Ok(());
        }

        match val.kind() {
            ValueKind::Int(n) => {
                if n >= i32::MIN as i64 && n <= i32::MAX as i64 {
                    self.write_u8(TYPE_INT | flag);
                    self.write_i32_le(n as i32);
                } else {
                    self.write_u8(TYPE_LONG | flag);
                    self.write_bigint_body(&BigInt::from(n));
                }
            }
            ValueKind::BigInt(bi) => {
                if let Some(n) = bi.to_i32() {
                    self.write_u8(TYPE_INT | flag);
                    self.write_i32_le(n);
                } else {
                    self.write_u8(TYPE_LONG | flag);
                    self.write_bigint_body(bi);
                }
            }
            ValueKind::Float(f) => {
                if self.version > 1 {
                    self.write_u8(TYPE_BINARY_FLOAT | flag);
                    self.write_f64_le(f);
                } else {
                    self.write_u8(TYPE_FLOAT | flag);
                    self.write_short_ascii_float(f);
                }
            }
            ValueKind::Complex(re, im) => {
                if self.version > 1 {
                    self.write_u8(TYPE_BINARY_COMPLEX | flag);
                    self.write_f64_le(re);
                    self.write_f64_le(im);
                } else {
                    self.write_u8(TYPE_COMPLEX | flag);
                    self.write_short_ascii_float(re);
                    self.write_short_ascii_float(im);
                }
            }
            ValueKind::Bytes(b) => {
                self.write_u8(TYPE_STRING | flag);
                self.write_u32_le(b.len() as u32);
                self.buf.extend_from_slice(b);
            }
            ValueKind::Str(s) => {
                self.write_str_val(s, flag);
            }
            ValueKind::Tuple(items) => {
                if self.version >= 4 && items.len() < 256 {
                    self.write_u8(TYPE_SMALL_TUPLE | flag);
                    self.write_u8(items.len() as u8);
                } else {
                    self.write_u8(TYPE_TUPLE | flag);
                    self.write_u32_le(items.len() as u32);
                }
                for item in items {
                    self.write_object(item)?;
                }
            }
            ValueKind::List(items) => {
                let snapshot: Vec<Value> = items.clone();
                drop(items);
                self.write_u8(TYPE_LIST | flag);
                self.write_u32_le(snapshot.len() as u32);
                for item in &snapshot {
                    self.write_object_as(item, RefMode::Nested)?;
                }
            }
            ValueKind::Dict(dict) => {
                let pairs: Vec<(Value, Value)> = dict
                    .iter()
                    .map(|(k, v)| (key_to_value(k.clone()), v.clone()))
                    .collect();
                drop(dict);
                self.write_u8(TYPE_DICT | flag);
                for (k, v) in &pairs {
                    self.write_object_as(k, RefMode::Nested)?;
                    self.write_object_as(v, RefMode::Nested)?;
                }
                self.write_u8(TYPE_NULL);
            }
            ValueKind::Set(set) => {
                let items: Vec<Value> = set.iter().map(|k| key_to_value(k.clone())).collect();
                drop(set);
                self.write_u8(TYPE_SET | flag);
                self.write_u32_le(items.len() as u32);
                for item in &items {
                    self.write_object_as(item, RefMode::Nested)?;
                }
            }
            ValueKind::BuiltinObject { .. } => {
                if let Some(items_rc) = pyrust_builtins::frozenset::as_items(val) {
                    self.write_u8(TYPE_FROZENSET | flag);
                    self.write_u32_le(items_rc.len() as u32);
                    for k in items_rc.iter() {
                        self.write_object_as(&key_to_value(k.clone()), RefMode::Nested)?;
                    }
                } else if let Some(raw) = pyrust_builtins::bytearray::as_bytearray_snapshot(val) {
                    self.write_u8(TYPE_STRING | flag);
                    self.write_u32_le(raw.len() as u32);
                    self.buf.extend_from_slice(&raw);
                } else if pyrust_builtins::memoryview::is_memoryview(val) {
                    let raw = pyrust_builtins::memoryview::to_bytes_checked(val)?;
                    self.write_u8(TYPE_STRING | flag);
                    self.write_u32_le(raw.len() as u32);
                    self.buf.extend_from_slice(&raw);
                } else if is_code(val) {
                    let res = with_code_state_ref(val, |cs| self.write_code_object(cs, flag));
                    match res {
                        Some(r) => r?,
                        None => {
                            return Err(PyError::named("ValueError", "unmarshallable object"));
                        }
                    }
                } else {
                    return Err(PyError::named("ValueError", "unmarshallable object"));
                }
            }
            _ => {
                return Err(PyError::named("ValueError", "unmarshallable object"));
            }
        }
        Ok(())
    }
}

fn is_marshallable(val: &Value) -> bool {
    match val.kind() {
        ValueKind::None
        | ValueKind::Bool(_)
        | ValueKind::Int(_)
        | ValueKind::BigInt(_)
        | ValueKind::Float(_)
        | ValueKind::Complex(_, _)
        | ValueKind::Bytes(_)
        | ValueKind::Str(_)
        | ValueKind::Tuple(_)
        | ValueKind::List(_)
        | ValueKind::Dict(_)
        | ValueKind::Set(_)
        | ValueKind::Ellipsis => true,
        ValueKind::PyClass(cls) => {
            lookup_exc_class("StopIteration").is_some_and(|stop_cls| Rc::ptr_eq(cls, &stop_cls))
        }
        ValueKind::BuiltinObject { .. } => {
            pyrust_builtins::frozenset::as_items(val).is_some()
                || pyrust_builtins::bytearray::as_bytearray_snapshot(val).is_some()
                || pyrust_builtins::memoryview::is_memoryview(val)
                || is_code(val)
        }
        _ => false,
    }
}

fn format_float_v0(f: f64) -> String {
    if f.is_nan() {
        "nan".to_string()
    } else if f.is_infinite() {
        if f.is_sign_negative() {
            "-inf".to_string()
        } else {
            "inf".to_string()
        }
    } else {
        format_g17(f)
    }
}

/// `PyOS_double_to_string(f, 'g', 17, 0, NULL)`: C's `%.17g` (what marshal
/// versions 0 and 1 write floats with): 17 significant digits, fixed notation
/// for decimal exponents -4..16 and exponent notation otherwise, trailing zeros
/// and a bare decimal point removed.
fn format_g17(f: f64) -> String {
    const PRECISION: i32 = 17;
    let sign = if f.is_sign_negative() { "-" } else { "" };
    if f == 0.0 {
        return format!("{sign}0");
    }
    // `{:e}` with 16 decimals is the correctly rounded 17-digit mantissa.
    let sci = format!("{:.16e}", f.abs());
    let (mantissa, exponent) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let body = if (-4..PRECISION).contains(&exponent) {
        if exponent >= 0 {
            let split = exponent as usize + 1;
            let (int_part, frac_part) = digits.split_at(split);
            let frac_part = frac_part.trim_end_matches('0');
            if frac_part.is_empty() {
                int_part.to_string()
            } else {
                format!("{int_part}.{frac_part}")
            }
        } else {
            let zeros = "0".repeat((-exponent - 1) as usize);
            let frac_part = format!("{zeros}{digits}");
            format!("0.{}", frac_part.trim_end_matches('0'))
        }
    } else {
        let digits = digits.trim_end_matches('0');
        let (first, rest) = digits.split_at(1);
        let mantissa = if rest.is_empty() {
            first.to_string()
        } else {
            format!("{first}.{rest}")
        };
        let exp_sign = if exponent < 0 { '-' } else { '+' };
        format!("{mantissa}e{exp_sign}{:02}", exponent.abs())
    };
    format!("{sign}{body}")
}

fn build_localsplus(cs: &CodeState) -> (Vec<Value>, Vec<u8>) {
    let mut names: Vec<Value> = Vec::new();
    let mut kinds: Vec<u8> = Vec::new();
    let mut index_by_name: HashMap<String, usize> = HashMap::new();

    if let ValueKind::Tuple(vars) = cs.varnames.kind() {
        for v in vars {
            if let Some(s) = v.as_str() {
                index_by_name.insert(s.to_owned(), names.len());
                names.push(v.clone());
                kinds.push(CO_FAST_LOCAL);
            }
        }
    }
    if let ValueKind::Tuple(cells) = cs.cellvars.kind() {
        for v in cells {
            if let Some(s) = v.as_str() {
                if let Some(&idx) = index_by_name.get(s) {
                    kinds[idx] |= CO_FAST_CELL;
                } else {
                    index_by_name.insert(s.to_owned(), names.len());
                    names.push(v.clone());
                    kinds.push(CO_FAST_CELL);
                }
            }
        }
    }
    if let ValueKind::Tuple(frees) = cs.freevars.kind() {
        for v in frees {
            if let Some(s) = v.as_str() {
                if let Some(&idx) = index_by_name.get(s) {
                    kinds[idx] |= CO_FAST_FREE;
                } else {
                    index_by_name.insert(s.to_owned(), names.len());
                    names.push(v.clone());
                    kinds.push(CO_FAST_FREE);
                }
            }
        }
    }
    (names, kinds)
}

// ── Decoder ──────────────────────────────────────────────────────────────────

trait ByteSource {
    /// Whether the in-memory source is exhausted (file sources report EOF
    /// from `read_byte` itself).
    fn at_end(&self) -> bool {
        false
    }
    fn read_byte(&mut self, interp: &mut Interpreter) -> Result<u8>;
    fn read_exact(&mut self, interp: &mut Interpreter, n: usize) -> Result<Vec<u8>>;
}

struct SliceSource<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteSource for SliceSource<'a> {
    fn at_end(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn read_byte(&mut self, _interp: &mut Interpreter) -> Result<u8> {
        if self.pos >= self.data.len() {
            return Err(PyError::named("EOFError", "marshal data too short"));
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn read_exact(&mut self, _interp: &mut Interpreter, n: usize) -> Result<Vec<u8>> {
        if self.data.len().saturating_sub(self.pos) < n {
            return Err(PyError::named("EOFError", "marshal data too short"));
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice.to_vec())
    }
}

struct FileSource {
    read_fn: Value,
}

impl ByteSource for FileSource {
    fn read_byte(&mut self, interp: &mut Interpreter) -> Result<u8> {
        let bytes = self.read_exact(interp, 1)?;
        Ok(bytes[0])
    }

    fn read_exact(&mut self, interp: &mut Interpreter, n: usize) -> Result<Vec<u8>> {
        if n == 0 {
            return Ok(Vec::new());
        }
        let chunk = interp.call_function_expanded(
            self.read_fn.clone(),
            &[ExpandedCallArg {
                name: None,
                value: Value::int(n as i64),
            }],
        )?;
        let raw = match chunk.kind() {
            ValueKind::Bytes(b) => b.as_slice().to_vec(),
            ValueKind::BuiltinObject { .. } => {
                if let Some(ba) = pyrust_builtins::bytearray::as_bytearray_snapshot(&chunk) {
                    ba
                } else {
                    return Err(PyError::named(
                        "TypeError",
                        format!("read() returned {}, not bytes", value_type_name_str(&chunk)),
                    ));
                }
            }
            _ => {
                return Err(PyError::named(
                    "TypeError",
                    format!("read() returned {}, not bytes", value_type_name_str(&chunk)),
                ));
            }
        };
        if raw.len() > n {
            return Err(PyError::named(
                "ValueError",
                format!(
                    "read() returned too much data: {n} bytes requested, {} returned",
                    raw.len()
                ),
            ));
        }
        if raw.len() < n {
            return Err(PyError::named("EOFError", "EOF read where object expected"));
        }
        Ok(raw)
    }
}

struct MarshalReader<S: ByteSource> {
    src: S,
    depth: usize,
    refs: Vec<Value>,
    interned: Vec<Value>,
}

impl<S: ByteSource> MarshalReader<S> {
    fn new(src: S) -> Self {
        Self {
            src,
            depth: 0,
            refs: Vec::new(),
            interned: Vec::new(),
        }
    }

    fn read_u8(&mut self, interp: &mut Interpreter) -> Result<u8> {
        self.src.read_byte(interp)
    }

    fn read_u16_le(&mut self, interp: &mut Interpreter) -> Result<u16> {
        let b = self.src.read_exact(interp, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_i32_le(&mut self, interp: &mut Interpreter) -> Result<i32> {
        let b = self.src.read_exact(interp, 4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u32_le(&mut self, interp: &mut Interpreter) -> Result<u32> {
        let b = self.src.read_exact(interp, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i64_le(&mut self, interp: &mut Interpreter) -> Result<i64> {
        let b = self.src.read_exact(interp, 8)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_f64_le(&mut self, interp: &mut Interpreter) -> Result<f64> {
        let b = self.src.read_exact(interp, 8)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_ascii_float(&mut self, interp: &mut Interpreter) -> Result<f64> {
        let len = self.read_u8(interp)? as usize;
        let bytes = self.src.read_exact(interp, len)?;
        let s = std::str::from_utf8(&bytes)
            .map_err(|_| PyError::named("ValueError", "bad marshal data (invalid float)"))?;
        s.trim()
            .parse::<f64>()
            .map_err(|_| PyError::named("ValueError", "bad marshal data (invalid float)"))
    }

    fn reserve_ref(&mut self, is_ref: bool) -> Option<usize> {
        if is_ref {
            let idx = self.refs.len();
            self.refs.push(Value::none());
            Some(idx)
        } else {
            None
        }
    }

    fn finish_ref(&mut self, slot: Option<usize>, val: Value) -> Value {
        if let Some(idx) = slot {
            self.refs[idx] = val.clone();
        }
        val
    }

    fn read_object(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        stacker::maybe_grow(64 * 1024, 1024 * 1024, || self.read_object_inner(interp))
    }

    fn read_object_inner(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        self.depth += 1;
        if self.depth > MAX_MARSHAL_STACK_DEPTH {
            self.depth -= 1;
            return Err(PyError::named("ValueError", "recursion limit exceeded"));
        }
        let res = self.read_object_body(interp);
        self.depth -= 1;
        res
    }

    fn read_object_required(&mut self, interp: &mut Interpreter) -> Result<Value> {
        self.read_object(interp)?
            .ok_or_else(|| PyError::named("ValueError", "bad marshal data (NULL object)"))
    }

    fn read_object_body(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        let code = if self.src.at_end() {
            return Err(PyError::named("EOFError", "EOF read where object expected"));
        } else {
            self.read_u8(interp)?
        };
        let is_ref = (code & FLAG_REF) != 0;
        let tag = code & !FLAG_REF;

        match tag {
            TYPE_NULL => Ok(None),
            TYPE_NONE => Ok(Some(Value::none())),
            TYPE_FALSE => Ok(Some(Value::bool_(false))),
            TYPE_TRUE => Ok(Some(Value::bool_(true))),
            TYPE_ELLIPSIS => Ok(Some(Value::ellipsis())),
            TYPE_STOPITER => {
                let cls = lookup_exc_class("StopIteration").ok_or_else(|| {
                    PyError::runtime("built-in exception 'StopIteration' is not defined".into())
                })?;
                Ok(Some(Value::py_class(cls)))
            }
            TYPE_INT => {
                let n = self.read_i32_le(interp)? as i64;
                let slot = self.reserve_ref(is_ref);
                Ok(Some(self.finish_ref(slot, Value::int(n))))
            }
            TYPE_INT64 => {
                let n = self.read_i64_le(interp)?;
                let slot = self.reserve_ref(is_ref);
                Ok(Some(self.finish_ref(slot, Value::int(n))))
            }
            TYPE_LONG => {
                let slot = self.reserve_ref(is_ref);
                let n = self.read_i32_le(interp)?;
                let size = n.unsigned_abs() as usize;
                let mut digits = Vec::with_capacity(size);
                for _ in 0..size {
                    let d = self.read_u16_le(interp)?;
                    if d > 0x7FFF {
                        return Err(PyError::named(
                            "ValueError",
                            "bad marshal data (digit out of range in long)",
                        ));
                    }
                    digits.push(d);
                }
                let mut acc = BigInt::from(0);
                for &d in digits.iter().rev() {
                    acc = (acc << 15) | BigInt::from(d);
                }
                if n < 0 {
                    acc = -acc;
                }
                let val = match acc.to_i64() {
                    Some(i) => Value::int(i),
                    None => Value::bigint(acc),
                };
                Ok(Some(self.finish_ref(slot, val)))
            }
            TYPE_FLOAT => {
                let slot = self.reserve_ref(is_ref);
                let f = self.read_ascii_float(interp)?;
                Ok(Some(self.finish_ref(slot, Value::float(f))))
            }
            TYPE_BINARY_FLOAT => {
                let slot = self.reserve_ref(is_ref);
                let f = self.read_f64_le(interp)?;
                Ok(Some(self.finish_ref(slot, Value::float(f))))
            }
            TYPE_COMPLEX => {
                let slot = self.reserve_ref(is_ref);
                let re = self.read_ascii_float(interp)?;
                let im = self.read_ascii_float(interp)?;
                Ok(Some(self.finish_ref(slot, Value::complex(re, im))))
            }
            TYPE_BINARY_COMPLEX => {
                let slot = self.reserve_ref(is_ref);
                let re = self.read_f64_le(interp)?;
                let im = self.read_f64_le(interp)?;
                Ok(Some(self.finish_ref(slot, Value::complex(re, im))))
            }
            TYPE_STRING => {
                let slot = self.reserve_ref(is_ref);
                let len = self.read_u32_le(interp)? as usize;
                let bytes = self.src.read_exact(interp, len)?;
                Ok(Some(self.finish_ref(slot, Value::bytes(bytes))))
            }
            TYPE_UNICODE | TYPE_INTERNED | TYPE_ASCII | TYPE_ASCII_INTERNED => {
                let slot = self.reserve_ref(is_ref);
                let len = self.read_u32_le(interp)? as usize;
                let bytes = self.src.read_exact(interp, len)?;
                let s = String::from_utf8(bytes).map_err(|_| {
                    PyError::named("ValueError", "bad marshal data (invalid utf-8)")
                })?;
                let val = Value::string(s);
                if tag == TYPE_INTERNED {
                    self.interned.push(val.clone());
                }
                Ok(Some(self.finish_ref(slot, val)))
            }
            TYPE_SHORT_ASCII | TYPE_SHORT_ASCII_INTERNED => {
                let slot = self.reserve_ref(is_ref);
                let len = self.read_u8(interp)? as usize;
                let bytes = self.src.read_exact(interp, len)?;
                let s = String::from_utf8(bytes).map_err(|_| {
                    PyError::named("ValueError", "bad marshal data (invalid ascii)")
                })?;
                Ok(Some(self.finish_ref(slot, Value::string(s))))
            }
            TYPE_STRINGREF => {
                let idx = self.read_u32_le(interp)? as usize;
                let val = self.interned.get(idx).cloned().ok_or_else(|| {
                    PyError::named("ValueError", "bad marshal data (string ref out of range)")
                })?;
                Ok(Some(val))
            }
            TYPE_REF => {
                let idx = self.read_u32_le(interp)? as usize;
                let val = self.refs.get(idx).cloned().ok_or_else(|| {
                    PyError::named("ValueError", "bad marshal data (invalid reference)")
                })?;
                Ok(Some(val))
            }
            TYPE_TUPLE | TYPE_SMALL_TUPLE => {
                let slot = self.reserve_ref(is_ref);
                let len = if tag == TYPE_SMALL_TUPLE {
                    self.read_u8(interp)? as usize
                } else {
                    self.read_u32_le(interp)? as usize
                };
                let mut items = Vec::with_capacity(len.min(1024));
                for _ in 0..len {
                    items.push(self.read_object_required(interp)?);
                }
                Ok(Some(self.finish_ref(slot, Value::tuple(items))))
            }
            TYPE_LIST => {
                let list_val = Value::list(Vec::new());
                let slot = self.reserve_ref(is_ref);
                if let Some(idx) = slot {
                    self.refs[idx] = list_val.clone();
                }
                let len = self.read_u32_le(interp)? as usize;
                let mut items = Vec::with_capacity(len.min(1024));
                for _ in 0..len {
                    items.push(self.read_object_required(interp)?);
                }
                for item in items {
                    list_val.list_push(item)?;
                }
                Ok(Some(list_val))
            }
            TYPE_DICT => {
                let dict_val = Value::dict(PyDict::default());
                let slot = self.reserve_ref(is_ref);
                if let Some(idx) = slot {
                    self.refs[idx] = dict_val.clone();
                }
                loop {
                    let Some(key_val) = self.read_object(interp)? else {
                        break;
                    };
                    let val = self.read_object_required(interp)?;
                    let py_key = interp.value_to_pykey(&key_val)?;
                    dict_val.dict_insert(py_key, val)?;
                }
                Ok(Some(dict_val))
            }
            TYPE_SET | TYPE_FROZENSET => {
                let slot = self.reserve_ref(is_ref);
                let len = self.read_u32_le(interp)? as usize;
                let mut set = PySet::default();
                for _ in 0..len {
                    let item = self.read_object_required(interp)?;
                    let py_key = interp.value_to_pykey(&item)?;
                    set.insert(py_key);
                }
                let val = if tag == TYPE_SET {
                    Value::set(set)
                } else {
                    pyrust_builtins::frozenset::frozenset(set)
                };
                Ok(Some(self.finish_ref(slot, val)))
            }
            TYPE_CODE => {
                let slot = self.reserve_ref(is_ref);
                let argcount = self.read_i32_le(interp)? as i64;
                let posonlyargcount = self.read_i32_le(interp)? as i64;
                let kwonlyargcount = self.read_i32_le(interp)? as i64;
                let stacksize = self.read_i32_le(interp)? as i64;
                let flags = self.read_i32_le(interp)? as i64;

                let code_val = self.read_object_required(interp)?;
                let code_bytes = match code_val.kind() {
                    ValueKind::Bytes(b) => b.as_slice().to_vec(),
                    _ => {
                        return Err(PyError::named(
                            "ValueError",
                            "bad marshal data (code object co_code not bytes)",
                        ));
                    }
                };
                let consts_val = self.read_object_required(interp)?;
                let consts = match consts_val.kind() {
                    ValueKind::Tuple(t) => t.to_vec(),
                    _ => {
                        return Err(PyError::named(
                            "ValueError",
                            "bad marshal data (code object co_consts not tuple)",
                        ));
                    }
                };
                let names_val = self.read_object_required(interp)?;
                let names = match names_val.kind() {
                    ValueKind::Tuple(t) => t.to_vec(),
                    _ => {
                        return Err(PyError::named(
                            "ValueError",
                            "bad marshal data (code object co_names not tuple)",
                        ));
                    }
                };
                let lp_names_val = self.read_object_required(interp)?;
                let lp_names = match lp_names_val.kind() {
                    ValueKind::Tuple(t) => t.to_vec(),
                    _ => {
                        return Err(PyError::named(
                            "ValueError",
                            "bad marshal data (code object localsplusnames not tuple)",
                        ));
                    }
                };
                let lp_kinds_val = self.read_object_required(interp)?;
                let lp_kinds = match lp_kinds_val.kind() {
                    ValueKind::Bytes(b) => b.as_slice().to_vec(),
                    _ => {
                        return Err(PyError::named(
                            "ValueError",
                            "bad marshal data (code object localspluskinds not bytes)",
                        ));
                    }
                };

                let mut varnames = Vec::new();
                let mut cellvars = Vec::new();
                let mut freevars = Vec::new();
                for (name_v, &kind) in lp_names.iter().zip(lp_kinds.iter()) {
                    if kind & CO_FAST_LOCAL != 0 {
                        varnames.push(name_v.clone());
                    }
                    if kind & CO_FAST_CELL != 0 {
                        cellvars.push(name_v.clone());
                    }
                    if kind & CO_FAST_FREE != 0 {
                        freevars.push(name_v.clone());
                    }
                }
                let nlocals = varnames.len() as i64;

                let filename_val = self.read_object_required(interp)?;
                let filename = filename_val
                    .as_str()
                    .ok_or_else(|| {
                        PyError::named(
                            "ValueError",
                            "bad marshal data (code object co_filename not str)",
                        )
                    })?
                    .to_owned();
                let name_val = self.read_object_required(interp)?;
                let name = name_val
                    .as_str()
                    .ok_or_else(|| {
                        PyError::named(
                            "ValueError",
                            "bad marshal data (code object co_name not str)",
                        )
                    })?
                    .to_owned();
                let qualname_val = self.read_object_required(interp)?;
                let qualname = qualname_val
                    .as_str()
                    .ok_or_else(|| {
                        PyError::named(
                            "ValueError",
                            "bad marshal data (code object co_qualname not str)",
                        )
                    })?
                    .to_owned();

                let firstlineno = self.read_i32_le(interp)? as i64;
                let linetable_val = self.read_object_required(interp)?;
                let linetable = match linetable_val.kind() {
                    ValueKind::Bytes(b) => b.as_slice().to_vec(),
                    _ => {
                        return Err(PyError::named(
                            "ValueError",
                            "bad marshal data (code object co_linetable not bytes)",
                        ));
                    }
                };
                let exctable_val = self.read_object_required(interp)?;
                let exceptiontable = match exctable_val.kind() {
                    ValueKind::Bytes(b) => b.as_slice().to_vec(),
                    _ => {
                        return Err(PyError::named(
                            "ValueError",
                            "bad marshal data (code object co_exceptiontable not bytes)",
                        ));
                    }
                };

                // A PyRust token followed by a payload (see `write_code_object`).
                let (code_bytes, origin) =
                    match code_bytes.split_at_checked(PYRUST_CO_CODE_TOKEN_LEN) {
                        Some((token, payload))
                            if !payload.is_empty() && is_pyrust_co_code_token(token) =>
                        {
                            let origin = CompileOrigin::decode(payload, filename.clone())
                                .ok_or_else(|| {
                                    PyError::named(
                                        "ValueError",
                                        "bad marshal data (invalid PyRust code payload)",
                                    )
                                })?;
                            (token.to_vec(), Some(Rc::new(origin)))
                        }
                        _ => (code_bytes, None),
                    };
                let ln_opt = (firstlineno > 0).then_some(firstlineno);
                let resolved = crate::interpreter::lookup_pyrust_co_code(
                    &code_bytes,
                    flags,
                    argcount,
                    &varnames,
                )
                // The token ignores constants, so `x = 'A'` and `x = 'B'`
                // share one: reuse a body only if it was built from this source.
                .filter(|res| {
                    origin.as_ref().is_none_or(|want| {
                        res.exec_meta
                            .as_deref()
                            .and_then(|meta| meta.downcast_ref::<crate::interpreter::CodeState>())
                            .is_some_and(|cs| cs.origin.as_ref() == Some(want))
                    })
                });
                // Another process wrote this, or the token matched other
                // code: compile the source again.
                if resolved.is_none()
                    && let Some(origin) = origin
                {
                    // `compile()` already warned; CPython's loads never does.
                    let _quiet = crate::interpreter::MuteSyntaxWarnings::new();
                    let co = crate::builtin_modules::builtins::compile_from_origin(interp, &origin)
                        .map_err(|_| {
                            PyError::named(
                                "ValueError",
                                "bad marshal data (PyRust code payload does not compile)",
                            )
                        })?;
                    return Ok(Some(self.finish_ref(slot, co)));
                }
                let (raw_code, exec_meta, template) = match resolved {
                    Some(res) => (
                        Some(res.fncode as Rc<dyn std::any::Any>),
                        res.exec_meta,
                        res.template,
                    ),
                    None => (None, None, None),
                };
                let co = CodeBuild {
                    name,
                    qualname,
                    argcount,
                    posonlyargcount,
                    kwonlyargcount,
                    nlocals,
                    stacksize,
                    varnames,
                    flags,
                    filename,
                    firstlineno,
                    consts,
                    names,
                    freevars,
                    cellvars,
                    code_bytes,
                    linetable,
                    exceptiontable,
                    lines: vec![(0, 2, ln_opt)],
                    positions: vec![(ln_opt, ln_opt, None, None)],
                    raw_code,
                    exec_meta,
                }
                .build();
                if let Some(tmpl) = template {
                    pyrust_builtins::code::set_function_template(&co, tmpl);
                }
                Ok(Some(self.finish_ref(slot, co)))
            }
            _ => Err(PyError::named(
                "ValueError",
                "bad marshal data (unknown type code)",
            )),
        }
    }
}

pub(crate) fn marshal_dumps_impl(val: &Value, version: i64) -> Result<Vec<u8>> {
    let mut writer = MarshalWriter::new(version);
    writer.scan(val);
    writer.write_object_as(val, RefMode::Top)?;
    Ok(writer.buf)
}

pub(crate) fn marshal_loads_impl(interp: &mut Interpreter, data: &[u8]) -> Result<Value> {
    let mut reader = MarshalReader::new(SliceSource { data, pos: 0 });
    let obj = reader.read_object_required(interp)?;
    if is_code(&obj)
        && pyrust_builtins::code::with_raw_code(&obj, |_| ()).is_none()
        && crate::interpreter::with_code_state(&obj, |_| ()).is_none()
    {
        let rest = &data[reader.src.pos..];
        let magic = super::py_compile::PYRUST_PYC_TRAILER_MAGIC;
        if rest.len() >= magic.len() + 5 && &rest[..magic.len()] == magic {
            let optimize = rest[magic.len()] as i8 as i64;
            let len_off = magic.len() + 1;
            let source_len = u32::from_le_bytes([
                rest[len_off],
                rest[len_off + 1],
                rest[len_off + 2],
                rest[len_off + 3],
            ]) as usize;
            let src_off = len_off + 4;
            if rest.len() >= src_off + source_len {
                let source_bytes = rest[src_off..src_off + source_len].to_vec();
                let filename = with_code_state_ref(&obj, |cs| cs.filename.clone())
                    .unwrap_or_else(|| "<pyc>".to_string());
                let compile_fn = Value::builtin_function("compile");
                return interp.call_function_expanded(
                    compile_fn,
                    &[
                        ExpandedCallArg {
                            name: None,
                            value: Value::bytes(source_bytes),
                        },
                        ExpandedCallArg {
                            name: None,
                            value: Value::string(filename),
                        },
                        ExpandedCallArg {
                            name: None,
                            value: Value::string("exec"),
                        },
                        ExpandedCallArg {
                            name: Some("dont_inherit".to_string()),
                            value: Value::bool_(true),
                        },
                        ExpandedCallArg {
                            name: Some("optimize".to_string()),
                            value: Value::int(optimize),
                        },
                    ],
                );
            }
        }
    }
    Ok(obj)
}

pyrust_module! {
    constants {
        "version" => Value::int(MARSHAL_VERSION),
    }

    fn dumps(
        #[positional_only] value: PyValue,
        #[positional_only] #[default(None)] version: Option<PyIndex>,
    ) -> Result<Value> {
        let ver = match version {
            Some(v) => v.expect_i64("dumps", "version")?,
            None => MARSHAL_VERSION,
        };
        _interp.emit_audit_event_with("marshal.dumps", |_| {
            Ok([value.0.clone(), Value::int(ver)])
        })?;
        let bytes = marshal_dumps_impl(&value.0, ver)?;
        Ok(Value::bytes(bytes))
    }

    fn loads(#[positional_only] bytes: PyBytesLike<'_>) -> Result<Value> {
        _interp.emit_audit_event_with("marshal.loads", |_| {
            Ok([Value::bytes(bytes.as_bytes().to_vec())])
        })?;
        marshal_loads_impl(_interp, bytes.as_bytes())
    }

    fn dump(
        #[positional_only] value: PyValue,
        #[positional_only] file: PyValue,
        #[positional_only] #[default(None)] version: Option<PyIndex>,
    ) -> Result<Value> {
        let ver = match version {
            Some(v) => v.expect_i64("dump", "version")?,
            None => MARSHAL_VERSION,
        };
        let write_fn = _interp.get_attr(&file.0, "write").map_err(|_| {
            PyError::named(
                "TypeError",
                "file.write() must be a callable accepting bytes",
            )
        })?;
        _interp.emit_audit_event_with("marshal.dumps", |_| {
            Ok([value.0.clone(), Value::int(ver)])
        })?;
        let bytes = marshal_dumps_impl(&value.0, ver)?;
        _interp.call_function_expanded(
            write_fn,
            &[ExpandedCallArg {
                name: None,
                value: Value::bytes(bytes),
            }],
        )?;
        Ok(Value::none())
    }

    fn load(#[positional_only] file: PyValue) -> Result<Value> {
        let read_fn = _interp.get_attr(&file.0, "read").map_err(|_| {
            PyError::named(
                "TypeError",
                "file must have a 'read' method",
            )
        })?;
        _interp.emit_audit_event("marshal.load", &[])?;
        let mut reader = MarshalReader::new(FileSource { read_fn });
        reader.read_object_required(_interp)
    }
}
