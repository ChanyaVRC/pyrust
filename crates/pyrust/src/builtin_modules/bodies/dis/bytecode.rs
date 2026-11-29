//! CPython 3.12 bytecode strings: `_unpack_opargs`, `findlabels`,
//! `_parse_exception_table` and `_get_instructions_bytes`, with the source's
//! errors for malformed input.  `bytes` / `bytearray` are read natively; any
//! other sized, indexable `code` (a list of ints, a `memoryview`, ...) is
//! indexed through Python as the source does.
//!
//! Opargs are 64-bit: more than six chained `EXTENDED_ARG` prefixes (which
//! no compiler emits) wrap instead of growing without bound.

use std::collections::{HashSet, VecDeque};

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::listing::{Fields, PositionSource, Stream, starts_line};
use super::support::{
    self, GenBody, PyIter, binop, call, getitem, len, repr_of, truthy, type_error, type_name,
    unpack,
};
use super::tables::{self, OPNAME_LEN};

/// `_INT_BITS`.
pub(super) const INT_BITS: i64 = 32;
/// `_INT_OVERFLOW`.
pub(super) const INT_OVERFLOW: i64 = 1 << (INT_BITS - 1);

fn index_error(msg: &str) -> PyError {
    PyError::named("IndexError", msg.to_string())
}

/// `_all_opname[op]` as an index, with the list's errors.
fn all_opname_index(op: i64) -> Result<usize> {
    tables::py_index(OPNAME_LEN, op).ok_or_else(|| index_error("list index out of range"))
}

/// `_deoptop(op)`.
pub(super) fn deoptop(op: i64) -> Result<i64> {
    let index = all_opname_index(op)?;
    let deopt = tables::TABLES.deopt[index];
    // Only a specialized name maps elsewhere; everything else is `op` itself.
    Ok(if deopt == index as i64 { op } else { deopt })
}

/// `_all_opname[op]`.
pub(super) fn all_opname(op: i64) -> Result<&'static str> {
    let index = all_opname_index(op)?;
    Ok(tables::TABLES.all_opname[index].as_str())
}

/// `_inline_cache_entries[deop]`.
pub(super) fn inline_cache_entries(deop: i64) -> Result<i64> {
    let index =
        tables::py_index(256, deop).ok_or_else(|| index_error("list index out of range"))?;
    Ok(tables::inline_cache_entries(index as i64))
}

/// An integer used as a list index (`_all_opname[op]`).
fn op_of(value: &Value) -> Result<i64> {
    match value.kind() {
        ValueKind::Int(n) => Ok(n),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        _ => Err(type_error(format!(
            "list indices must be integers or slices, not {}",
            type_name(value)
        ))),
    }
}

// ---------------------------------------------------------------------------
// The bytecode string
// ---------------------------------------------------------------------------

/// The `code` argument: native bytes, or a Python sequence.
pub(super) enum Code {
    Bytes(Vec<u8>),
    Seq { value: Value, len: usize },
}

impl Code {
    /// Read `code` (`len(code)` raises for an unsized object).
    pub(super) fn new(interp: &mut Interpreter, value: &Value) -> Result<Self> {
        if let ValueKind::Bytes(data) = value.kind() {
            return Ok(Code::Bytes(data.as_ref().clone()));
        }
        if let Some(data) = pyrust_builtins::bytearray::as_bytearray_snapshot(value) {
            return Ok(Code::Bytes(data));
        }
        let n = len(interp, value)?;
        Ok(Code::Seq {
            value: value.clone(),
            len: usize::try_from(n).unwrap_or(0),
        })
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Code::Bytes(data) => data.len(),
            Code::Seq { len, .. } => *len,
        }
    }

    /// `code[i]`.
    fn get(&self, interp: &mut Interpreter, i: usize) -> Result<Value> {
        match self {
            Code::Bytes(data) => data
                .get(i)
                .map(|&b| Value::int(i64::from(b)))
                .ok_or_else(|| index_error("index out of range")),
            Code::Seq { value, .. } => getitem(interp, value, Value::int(i as i64)),
        }
    }

    /// `code[start:stop]` as bytes (the cache entries' data).
    fn slice_bytes(&self, interp: &mut Interpreter, start: usize, stop: usize) -> Result<Vec<u8>> {
        let stop = stop.min(self.len());
        let mut out = Vec::new();
        for i in start..stop {
            let item = self.get(interp, i)?;
            match item.kind() {
                ValueKind::Int(n) if (0..256).contains(&n) => out.push(n as u8),
                _ => {
                    return Err(PyError::named(
                        "ValueError",
                        "bytes must be in range(0, 256)".to_string(),
                    ));
                }
            }
        }
        Ok(out)
    }
}

/// `_unpack_opargs(code)` as a resumable state machine.
pub(super) struct Unpacker {
    code: Code,
    i: usize,
    extended_arg: i64,
    caches: i64,
}

impl Unpacker {
    pub(super) fn new(code: Code) -> Self {
        Unpacker {
            code,
            i: 0,
            extended_arg: 0,
            caches: 0,
        }
    }

    pub(super) fn code(&self) -> &Code {
        &self.code
    }

    /// The next `(offset, op, arg)`.
    pub(super) fn next(
        &mut self,
        interp: &mut Interpreter,
    ) -> Result<Option<(i64, i64, Option<i64>)>> {
        while self.i < self.code.len() {
            let i = self.i;
            self.i += 2;
            // Skip inline CACHE entries:
            if self.caches != 0 {
                self.caches -= 1;
                continue;
            }
            let op = op_of(&self.code.get(interp, i)?)?;
            let deop = deoptop(op)?;
            self.caches = inline_cache_entries(deop)?;
            let arg = if tables::in_hasarg(deop) {
                let byte = self.code.get(interp, i + 1)?;
                let arg = binop(
                    interp,
                    &byte,
                    BinaryOp::BitOr,
                    &Value::int(self.extended_arg),
                )?;
                let ValueKind::Int(arg) = arg.kind() else {
                    return Err(PyError::named(
                        "OverflowError",
                        "dis: oparg does not fit in 64 bits".to_string(),
                    ));
                };
                self.extended_arg = if deop == tables::EXTENDED_ARG_OP {
                    arg.wrapping_shl(8)
                } else {
                    0
                };
                // The oparg is stored as a signed integer
                // If the value exceeds its upper limit, it will overflow and wrap
                // to a negative integer
                if self.extended_arg >= INT_OVERFLOW {
                    self.extended_arg -= 2 * INT_OVERFLOW;
                }
                Some(arg)
            } else {
                self.extended_arg = 0;
                None
            };
            return Ok(Some((i as i64, op, arg)));
        }
        Ok(None)
    }
}

/// `offset + 2 + arg*2 + 2*caches` (wrapping, see the module header).
fn jrel_target(offset: i64, arg: i64, caches: i64) -> i64 {
    offset
        .wrapping_add(2)
        .wrapping_add(arg.wrapping_mul(2))
        .wrapping_add(caches.wrapping_mul(2))
}

/// The jump target of `(offset, op, arg)`, as `findlabels` computes it.
fn label_of(offset: i64, op: i64, arg: i64) -> Result<Option<i64>> {
    let deop = deoptop(op)?;
    let caches = inline_cache_entries(deop)?;
    if tables::in_hasjrel(deop) {
        let arg = if tables::is_backward_jump(deop) {
            arg.wrapping_neg()
        } else {
            arg
        };
        Ok(Some(jrel_target(offset, arg, caches)))
    } else if tables::in_hasjabs(deop) {
        Ok(Some(arg.wrapping_mul(2)))
    } else {
        Ok(None)
    }
}

/// `findlabels(code)`.
pub(super) fn findlabels(interp: &mut Interpreter, code: &Value) -> Result<Vec<i64>> {
    let code = Code::new(interp, code)?;
    findlabels_of(interp, code)
}

fn findlabels_of(interp: &mut Interpreter, code: Code) -> Result<Vec<i64>> {
    let mut labels: Vec<i64> = Vec::new();
    let mut unpacker = Unpacker::new(code);
    while let Some((offset, op, arg)) = unpacker.next(interp)? {
        if let Some(arg) = arg
            && let Some(label) = label_of(offset, op, arg)?
            && !labels.contains(&label)
        {
            labels.push(label);
        }
    }
    Ok(labels)
}

/// `_unpack_opargs(code)`: a generator of `(offset, op, arg)` tuples.
pub(super) struct UnpackGen {
    code: Option<Value>,
    unpacker: Option<Unpacker>,
}

impl UnpackGen {
    pub(super) fn new(code: Value) -> Self {
        UnpackGen {
            code: Some(code),
            unpacker: None,
        }
    }
}

impl GenBody for UnpackGen {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Some(code) = self.code.take() {
            self.unpacker = Some(Unpacker::new(Code::new(interp, &code)?));
        }
        let Some(unpacker) = self.unpacker.as_mut() else {
            return Ok(None);
        };
        Ok(unpacker.next(interp)?.map(|(offset, op, arg)| {
            Value::tuple(vec![
                Value::int(offset),
                Value::int(op),
                arg.map_or_else(Value::none, Value::int),
            ])
        }))
    }
}

// ---------------------------------------------------------------------------
// Exception table
// ---------------------------------------------------------------------------

/// One parsed `_ExceptionTableEntry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ExcEntry {
    pub(super) start: i64,
    pub(super) end: i64,
    pub(super) target: i64,
    pub(super) depth: i64,
    pub(super) lasti: bool,
}

/// `_parse_varint` over a byte cursor; `None` once the bytes run out.
fn varint(bytes: &mut impl Iterator<Item = i64>) -> Option<i64> {
    let mut b = bytes.next()?;
    let mut val = b & 63;
    while b & 64 != 0 {
        val = val.wrapping_shl(6);
        b = bytes.next()?;
        val |= b & 63;
    }
    Some(val)
}

/// The entries of an encoded exception table (an incomplete trailing entry
/// is dropped, as the source's `StopIteration` does).
pub(super) fn parse_exception_bytes(bytes: impl IntoIterator<Item = i64>) -> Vec<ExcEntry> {
    let mut bytes = bytes.into_iter();
    let mut entries = Vec::new();
    while let Some(start) = varint(&mut bytes).map(|v| v.wrapping_mul(2)) {
        let Some(length) = varint(&mut bytes).map(|v| v.wrapping_mul(2)) else {
            break;
        };
        let Some(target) = varint(&mut bytes).map(|v| v.wrapping_mul(2)) else {
            break;
        };
        let Some(dl) = varint(&mut bytes) else {
            break;
        };
        entries.push(ExcEntry {
            start,
            end: start.wrapping_add(length),
            target,
            depth: dl >> 1,
            lasti: dl & 1 != 0,
        });
    }
    entries
}

/// `_parse_exception_table(code)`: a list of `_ExceptionTableEntry`s.
pub(super) fn parse_exception_table(interp: &mut Interpreter, code: &Value) -> Result<Value> {
    let table = interp.get_attr(code, "co_exceptiontable")?;
    let items: Vec<i64> = match table.kind() {
        ValueKind::Bytes(data) => data.iter().map(|&b| i64::from(b)).collect(),
        _ => {
            let mut out = Vec::new();
            let iter = PyIter::new(interp, &table)?;
            while let Some(item) = iter.next(interp)? {
                match item.kind() {
                    ValueKind::Int(n) => out.push(n),
                    ValueKind::Bool(b) => out.push(i64::from(b)),
                    _ => {
                        return Err(type_error(format!(
                            "unsupported operand type(s) for &: '{}' and 'int'",
                            type_name(&item)
                        )));
                    }
                }
            }
            out
        }
    };
    let generation = support::generation()?;
    let mut entries = Vec::new();
    for entry in parse_exception_bytes(items) {
        entries.push(support::construct(
            interp,
            "_ExceptionTableEntry",
            &generation.exception_entry,
            vec![
                Value::int(entry.start),
                Value::int(entry.end),
                Value::int(entry.target),
                Value::int(entry.depth),
                Value::bool_(entry.lasti),
            ],
        )?);
    }
    Ok(Value::list(entries))
}

/// `_parse_varint(iterator)`.
pub(super) fn parse_varint(interp: &mut Interpreter, iterator: &Value) -> Result<Value> {
    let mut b = interp.call_next(iterator, None)?;
    let mut val = binop(interp, &b, BinaryOp::BitAnd, &Value::int(63))?;
    loop {
        let more = binop(interp, &b, BinaryOp::BitAnd, &Value::int(64))?;
        if !truthy(interp, &more)? {
            break;
        }
        val = interp.eval_binary(val, BinaryOp::LShift, Value::int(6))?;
        b = interp.call_next(iterator, None)?;
        let low = binop(interp, &b, BinaryOp::BitAnd, &Value::int(63))?;
        val = binop(interp, &val, BinaryOp::BitOr, &low)?;
    }
    Ok(val)
}

// ---------------------------------------------------------------------------
// _get_instructions_bytes
// ---------------------------------------------------------------------------

/// The arguments of `_get_instructions_bytes`.
pub(super) struct BytesArgs {
    pub(super) code: Value,
    pub(super) varname_from_oparg: Value,
    pub(super) names: Value,
    pub(super) co_consts: Value,
    pub(super) linestarts: Value,
    pub(super) line_offset: Value,
    pub(super) exception_entries: Value,
    pub(super) co_positions: Value,
    pub(super) show_caches: Value,
}

/// The state of a running `_get_instructions_bytes` generator.
struct Running {
    unpacker: Unpacker,
    positions: PositionSource,
    get_name: Option<Value>,
    labels: HashSet<i64>,
    show_caches: bool,
    pending: VecDeque<Fields>,
}

/// `_get_instructions_bytes(...)` as an instruction stream; the body runs
/// from the first `next()`, as the generator's does.
pub(super) struct BytesStream {
    args: Option<BytesArgs>,
    running: Option<Running>,
    varname_from_oparg: Value,
    co_consts: Value,
    linestarts: Value,
    line_offset: Value,
}

impl BytesStream {
    pub(super) fn new(args: BytesArgs) -> Self {
        BytesStream {
            varname_from_oparg: args.varname_from_oparg.clone(),
            co_consts: args.co_consts.clone(),
            linestarts: args.linestarts.clone(),
            line_offset: args.line_offset.clone(),
            args: Some(args),
            running: None,
        }
    }

    fn start(interp: &mut Interpreter, args: BytesArgs) -> Result<Running> {
        let positions = PositionSource::from_value(interp, &args.co_positions)?;
        let get_name = if args.names.is_none() {
            None
        } else {
            Some(interp.get_attr(&args.names, "__getitem__")?)
        };
        let code = Code::new(interp, &args.code)?;
        let mut labels: HashSet<i64> = findlabels(interp, &args.code)?.into_iter().collect();
        let entries = PyIter::new(interp, &args.exception_entries)?;
        while let Some(entry) = entries.next(interp)? {
            let fields = unpack(interp, &entry, 5)?;
            if range_is_nonempty(interp, &fields[0], &fields[1])?
                && let Some(target) = int_key(&fields[2])
            {
                labels.insert(target);
            }
        }
        let show_caches = truthy(interp, &args.show_caches)?;
        Ok(Running {
            unpacker: Unpacker::new(code),
            positions,
            get_name,
            labels,
            show_caches,
            pending: VecDeque::new(),
        })
    }
}

/// `bool(range(start, end))`.
fn range_is_nonempty(interp: &mut Interpreter, start: &Value, end: &Value) -> Result<bool> {
    if let (ValueKind::Int(a), ValueKind::Int(b)) = (start.kind(), end.kind()) {
        return Ok(b > a);
    }
    let range = support::builtin(interp, "range")?;
    let range = call(interp, range, &[start.clone(), end.clone()])?;
    Ok(len(interp, &range)? > 0)
}

/// The `int` an exception-table target equals, if any.
fn int_key(value: &Value) -> Option<i64> {
    match value.kind() {
        ValueKind::Int(n) => Some(n),
        ValueKind::Bool(b) => Some(i64::from(b)),
        ValueKind::Float(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Some(f as i64),
        _ => None,
    }
}

/// `_get_name_info(index, get_name)`.
fn name_info(
    interp: &mut Interpreter,
    get_name: Option<&Value>,
    index: i64,
) -> Result<(Value, Value)> {
    match get_name {
        Some(get_name) if !get_name.is_none() => {
            let argval = call(interp, get_name.clone(), &[Value::int(index)])?;
            Ok((argval.clone(), argval))
        }
        _ => Ok((support::unknown()?, Value::string(""))),
    }
}

/// `prefix + argrepr`.
fn prefixed(interp: &mut Interpreter, prefix: &str, argrepr: &Value) -> Result<Value> {
    binop(interp, &Value::string(prefix), BinaryOp::Add, argrepr)
}

/// `seq[index]` for one of the source's table lookups, as a `str`.
fn table_entry(entry: Option<&'static str>, kind: &str) -> Result<Value> {
    entry
        .map(Value::string)
        .ok_or_else(|| index_error(&format!("{kind} index out of range")))
}

impl BytesStream {
    /// The `argval` / `argrepr` of one instruction with an argument.
    fn describe(
        &self,
        interp: &mut Interpreter,
        get_name: Option<&Value>,
        offset: i64,
        deop: i64,
        arg: i64,
    ) -> Result<(Value, Value)> {
        let caches = inline_cache_entries(deop)?;
        let mut argval = Value::int(arg);
        let mut argrepr = Value::string("");
        if tables::in_hasconst(deop) {
            if self.co_consts.is_none() {
                argval = support::unknown()?;
            } else {
                argval = getitem(interp, &self.co_consts, Value::int(arg))?;
            }
            if !support::is_unknown(&argval) {
                argrepr = Value::string(repr_of(interp, &argval)?);
            }
        } else if tables::in_hasname(deop) {
            if deop == tables::LOAD_GLOBAL {
                (argval, argrepr) = name_info(interp, get_name, arg.div_euclid(2))?;
                if arg & 1 != 0 && truthy(interp, &argrepr)? {
                    argrepr = prefixed(interp, "NULL + ", &argrepr)?;
                }
            } else if deop == tables::LOAD_ATTR {
                (argval, argrepr) = name_info(interp, get_name, arg.div_euclid(2))?;
                if arg & 1 != 0 && truthy(interp, &argrepr)? {
                    argrepr = prefixed(interp, "NULL|self + ", &argrepr)?;
                }
            } else if deop == tables::LOAD_SUPER_ATTR {
                (argval, argrepr) = name_info(interp, get_name, arg.div_euclid(4))?;
                if arg & 1 != 0 && truthy(interp, &argrepr)? {
                    argrepr = prefixed(interp, "NULL|self + ", &argrepr)?;
                }
            } else {
                (argval, argrepr) = name_info(interp, get_name, arg)?;
            }
        } else if tables::in_hasjabs(deop) {
            argval = Value::int(arg.wrapping_mul(2));
            argrepr = Value::string(format!("to {}", arg.wrapping_mul(2)));
        } else if tables::in_hasjrel(deop) {
            let signed_arg = if tables::is_backward_jump(deop) {
                arg.wrapping_neg()
            } else {
                arg
            };
            let target = jrel_target(offset, signed_arg, caches);
            argval = Value::int(target);
            argrepr = Value::string(format!("to {target}"));
        } else if tables::in_haslocal(deop) || tables::in_hasfree(deop) {
            (argval, argrepr) = name_info(interp, Some(&self.varname_from_oparg), arg)?;
        } else if tables::in_hascompare(deop) {
            argval = table_entry(tables::cmp_op(arg >> 4), "tuple")?;
            argrepr = argval.clone();
        } else if deop == tables::FORMAT_VALUE {
            let converters = support::global("FORMAT_VALUE_CONVERTERS")?;
            let pair = getitem(interp, &converters, Value::int(arg & 0x3))?;
            let pair = unpack(interp, &pair, 2)?;
            let with_format = arg & 0x4 != 0;
            argval = Value::tuple(vec![pair[0].clone(), Value::bool_(with_format)]);
            argrepr = pair[1].clone();
            if with_format {
                if truthy(interp, &argrepr)? {
                    argrepr = binop(interp, &argrepr, BinaryOp::Add, &Value::string(", "))?;
                }
                argrepr = binop(
                    interp,
                    &argrepr,
                    BinaryOp::Add,
                    &Value::string("with format"),
                )?;
            }
        } else if deop == tables::MAKE_FUNCTION {
            let flags: Vec<&str> = tables::MAKE_FUNCTION_FLAGS
                .iter()
                .enumerate()
                .filter(|&(i, _)| arg & (1 << i) != 0)
                .map(|(_, &s)| s)
                .collect();
            argrepr = Value::string(flags.join(", "));
        } else if deop == tables::BINARY_OP {
            argrepr = table_entry(tables::nb_op(arg), "list")?;
        } else if deop == tables::CALL_INTRINSIC_1 {
            argrepr = table_entry(tables::intrinsic_1(arg), "list")?;
        } else if deop == tables::CALL_INTRINSIC_2 {
            argrepr = table_entry(tables::intrinsic_2(arg), "list")?;
        }
        Ok((argval, argrepr))
    }
}

impl Stream for BytesStream {
    fn next_fields(&mut self, interp: &mut Interpreter) -> Result<Option<Fields>> {
        if let Some(args) = self.args.take() {
            self.running = Some(Self::start(interp, args)?);
        }
        let Some(mut running) = self.running.take() else {
            return Ok(None);
        };
        let result = self.advance(interp, &mut running);
        if matches!(result, Ok(Some(_))) {
            self.running = Some(running);
        }
        result
    }
}

impl BytesStream {
    fn advance(&self, interp: &mut Interpreter, running: &mut Running) -> Result<Option<Fields>> {
        if let Some(fields) = running.pending.pop_front() {
            return Ok(Some(fields));
        }
        let Some((offset, op, arg)) = running.unpacker.next(interp)? else {
            return Ok(None);
        };
        let starts_line = starts_line(interp, &self.linestarts, offset, &self.line_offset)?;
        let is_jump_target = running.labels.contains(&offset);
        let positions = running.positions.next_positions(interp)?;
        let deop = deoptop(op)?;
        let (argval, argrepr) = match arg {
            Some(arg) => self.describe(interp, running.get_name.as_ref(), offset, deop, arg)?,
            None => (Value::none(), Value::string("")),
        };
        let fields = Fields {
            opname: Value::string(all_opname(op)?),
            opcode: Value::int(op),
            arg: arg.map_or_else(Value::none, Value::int),
            argval,
            argrepr,
            offset: Value::int(offset),
            starts_line,
            is_jump_target: Value::bool_(is_jump_target),
            positions,
        };
        let caches = inline_cache_entries(deop)?;
        if caches != 0 {
            if !running.show_caches {
                // We still need to advance the co_positions iterator:
                for _ in 0..caches {
                    running.positions.next_item(interp)?;
                }
            } else {
                let name = tables::opname(deop);
                let mut cache_offset = offset;
                for &(cache_name, size) in tables::cache_format(name) {
                    for i in 0..size {
                        cache_offset += 2;
                        // Only show the fancy argrepr for a CACHE instruction when it's
                        // the first entry for a particular cache value:
                        let argrepr = if i == 0 {
                            let start = cache_offset as usize;
                            let data = running.unpacker.code().slice_bytes(
                                interp,
                                start,
                                start + 2 * size as usize,
                            )?;
                            format!("{cache_name}: {}", int_from_bytes(&data))
                        } else {
                            String::new()
                        };
                        let positions = running.positions.next_positions(interp)?;
                        running.pending.push_back(Fields {
                            opname: Value::string("CACHE"),
                            opcode: Value::int(tables::CACHE),
                            arg: Value::int(0),
                            argval: Value::none(),
                            argrepr: Value::string(argrepr),
                            offset: Value::int(cache_offset),
                            starts_line: Value::none(),
                            is_jump_target: Value::bool_(false),
                            positions,
                        });
                    }
                }
            }
        }
        Ok(Some(fields))
    }
}

/// `int.from_bytes(data, sys.byteorder)`.
fn int_from_bytes(data: &[u8]) -> u128 {
    let mut value = 0u128;
    if cfg!(target_endian = "little") {
        for &b in data.iter().rev() {
            value = (value << 8) | u128::from(b);
        }
    } else {
        for &b in data {
            value = (value << 8) | u128::from(b);
        }
    }
    value
}

// ---------------------------------------------------------------------------
// _find_imports / _find_store_names
// ---------------------------------------------------------------------------

/// `[(op, arg) for _, op, arg in _unpack_opargs(code) if op != EXTENDED_ARG]`
/// (or every `(op, arg)` with `keep_extended`).
fn opargs(
    interp: &mut Interpreter,
    code: &Value,
    keep_extended: bool,
) -> Result<Vec<(i64, Option<i64>)>> {
    let mut unpacker = Unpacker::new(Code::new(interp, code)?);
    let mut out = Vec::new();
    while let Some((_, op, arg)) = unpacker.next(interp)? {
        if keep_extended || op != tables::EXTENDED_ARG_OP {
            out.push((op, arg));
        }
    }
    Ok(out)
}

/// `_get_const_value(op, arg, co_consts)`.
pub(super) fn get_const_value(
    interp: &mut Interpreter,
    op: &Value,
    arg: &Value,
    co_consts: &Value,
) -> Result<Value> {
    let in_hasconst = matches!(op.kind(), ValueKind::Int(n) if tables::in_hasconst(n));
    if !in_hasconst {
        return Err(PyError::named("AssertionError", String::new()));
    }
    if co_consts.is_none() {
        return support::unknown();
    }
    getitem(interp, co_consts, arg.clone())
}

/// `_find_imports(co)`: a generator of `(name, level, fromlist)`.
pub(super) struct FindImports {
    co: Option<Value>,
    found: VecDeque<Value>,
}

impl FindImports {
    pub(super) fn new(co: Value) -> Self {
        FindImports {
            co: Some(co),
            found: VecDeque::new(),
        }
    }
}

impl GenBody for FindImports {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Some(co) = self.co.take() {
            let consts = interp.get_attr(&co, "co_consts")?;
            let names = interp.get_attr(&co, "co_names")?;
            let code = interp.get_attr(&co, "co_code")?;
            let opargs = opargs(interp, &code, false)?;
            for (i, &(op, oparg)) in opargs.iter().enumerate() {
                if op == tables::IMPORT_NAME && i >= 2 {
                    let (from_op, from_arg) = opargs[i - 1];
                    let (level_op, level_arg) = opargs[i - 2];
                    if tables::in_hasconst(from_op) && tables::in_hasconst(level_op) {
                        let arg_value = |arg: Option<i64>| arg.map_or_else(Value::none, Value::int);
                        let level = get_const_value(
                            interp,
                            &Value::int(level_op),
                            &arg_value(level_arg),
                            &consts,
                        )?;
                        let fromlist = get_const_value(
                            interp,
                            &Value::int(from_op),
                            &arg_value(from_arg),
                            &consts,
                        )?;
                        let name = getitem(interp, &names, arg_value(oparg))?;
                        self.found
                            .push_back(Value::tuple(vec![name, level, fromlist]));
                    }
                }
            }
        }
        Ok(self.found.pop_front())
    }
}

/// `_find_store_names(co)`: a generator of the stored names.
pub(super) struct FindStoreNames {
    co: Option<Value>,
    names: Value,
    unpacker: Option<Unpacker>,
}

impl FindStoreNames {
    pub(super) fn new(co: Value) -> Self {
        FindStoreNames {
            co: Some(co),
            names: Value::none(),
            unpacker: None,
        }
    }
}

impl GenBody for FindStoreNames {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Some(co) = self.co.take() {
            self.names = interp.get_attr(&co, "co_names")?;
            let code = interp.get_attr(&co, "co_code")?;
            self.unpacker = Some(Unpacker::new(Code::new(interp, &code)?));
        }
        let Some(unpacker) = self.unpacker.as_mut() else {
            return Ok(None);
        };
        while let Some((_, op, arg)) = unpacker.next(interp)? {
            if op == tables::STORE_NAME || op == tables::STORE_GLOBAL {
                let arg = arg.map_or_else(Value::none, Value::int);
                return Ok(Some(getitem(interp, &self.names, arg)?));
            }
        }
        Ok(None)
    }
}

/// Every `(op, arg)` of `code`, for the Rust unit tests.
#[cfg(test)]
pub(super) fn all_opargs(
    interp: &mut Interpreter,
    code: &Value,
) -> Result<Vec<(i64, Option<i64>)>> {
    opargs(interp, code, true)
}
